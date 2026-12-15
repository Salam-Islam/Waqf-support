//! Bibliothèque de réponses (P1-T12b, BOT §5, contrat de PLAN P1-T12) : une réponse a un identifiant stable et des
//! révisions immuables par langue ; une traduction note la révision du français qu'elle traduit. Une réponse publique
//! ne se crée et ne se modifie qu'avec `CanEditKb` ; une réponse réservée aux agents, aussi par son responsable.
//! Chaque écriture est auditée dans la même transaction. Avant P5, la dernière révision sert tout de suite. T12b1 :
//! créer et relire ; réviser, archiver et transférer viennent avec T12b2.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget};
use domain::authz::{CanEditKb, CanReply};
use domain::response::{LinkParts, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::{AgentId, IdError, Locale, ResponseId, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::audit::{self, AuditStoreError};

/// Qui écrit : un rédacteur (`kb_editor`, `admin`) ou un agent, pour ses réponses réservées aux agents.
#[derive(Clone, Copy)]
pub enum Editor<'a> {
    Kb(&'a CanEditKb),
    Agent(&'a CanReply),
}

impl Editor<'_> {
    fn agent(self) -> AgentId {
        match self {
            Self::Kb(cap) => cap.agent(),
            Self::Agent(cap) => cap.agent(),
        }
    }
    /// Une réponse publique ou une procédure officielle demande un rédacteur ; une réponse réservée aux agents, un
    /// rédacteur ou son responsable.
    fn may_edit(self, scope: ResponseScope, official: bool, owner: AgentId) -> bool {
        match self {
            Self::Kb(_) => true,
            Self::Agent(cap) => scope == ResponseScope::Agents && !official && cap.agent() == owner,
        }
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResponsesError {
    #[error("droit insuffisant")]
    Denied,
    #[error("réponse inconnue")]
    UnknownResponse,
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error("journal d'audit indisponible")]
    Audit,
    /// Une valeur lue en base ne passe pas les constructeurs du domaine.
    #[error("réponse illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for ResponsesError {
    fn from(error: sqlx::Error) -> Self {
        if matches!(error, sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) {
            return Self::Corrupt;
        }
        let code = error.as_database_error().and_then(|e| e.code()).map(|code| code.into_owned());
        Self::Database { code }
    }
}

impl From<AuditStoreError> for ResponsesError {
    fn from(_: AuditStoreError) -> Self {
        Self::Audit
    }
}

impl From<IdError> for ResponsesError {
    fn from(_: IdError) -> Self {
        Self::Corrupt
    }
}

/// Dernière révision de chaque langue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    pub lang: Locale,
    pub revision: u32,
    pub translation: Translation,
    pub source_fr_revision: Option<u32>,
    pub author: AgentId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub id: ResponseId,
    pub title: ResponseTitle,
    pub scope: ResponseScope,
    pub official: bool,
    pub owner: AgentId,
    pub archived: bool,
    /// Dernière révision de chaque langue, triées par code de langue.
    pub revisions: Vec<Revision>,
}

fn entry(editor: Editor<'_>, action: &'static str, id: ResponseId) -> Result<AuditEntry, AuditError> {
    Ok(AuditEntry {
        actor: AuditActor::Agent(editor.agent()),
        action: AuditCode::from_static(action)?,
        target: Some(AuditTarget::new("response", id.as_uuid())?),
        ip_hash: None,
        details: AuditDetails::new(),
    })
}

/// Liens en jsonb `[{"host", "path"}]`, dans l'ordre des repères.
fn links_json(links: &[LinkParts]) -> String {
    let link = |l: &LinkParts| serde_json::json!({ "host": l.host(), "path": l.path() });
    serde_json::Value::Array(links.iter().map(link).collect()).to_string()
}

/// Crée une réponse avec sa première révision en français (`response.created`). L'auteur en est le responsable.
pub async fn create(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    title: &ResponseTitle,
    scope: ResponseScope,
    official: bool,
    fr: &Translation,
    now: Timestamp,
) -> Result<ResponseId, ResponsesError> {
    if !editor.may_edit(scope, official, editor.agent()) {
        return Err(ResponsesError::Denied);
    }
    let mut tx = conn.begin().await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO responses (title, scope, official, owner_id, verified_at, created_at)
         VALUES ($2, $3, $4, $5::uuid,
                 to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond',
                 to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(now.as_unix_micros())
    .bind(title.as_str())
    .bind(scope.as_str())
    .bind(official)
    .bind(editor.agent().as_uuid().to_string())
    .fetch_one(&mut *tx)
    .await?;
    let id = ResponseId::parse(&id)?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, email_body, email_links, author_id,
                                         created_at)
         SELECT id, 'fr', 1, $2, $3::jsonb, $4, $5::jsonb, owner_id, created_at FROM responses WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(fr.common().template())
    .bind(links_json(fr.common().links()))
    .bind(fr.email().map(ResponseText::template))
    .bind(fr.email().map(|email| links_json(email.links())))
    .execute(&mut *tx)
    .await?;
    audit::append(&mut tx, &entry(editor, "response.created", id)?).await?;
    tx.commit().await?;
    Ok(id)
}

type RevisionRow =
    (String, i64, String, Vec<String>, Vec<String>, Option<String>, Vec<String>, Vec<String>, Option<i64>, String);

fn text(
    template: &str,
    hosts: Vec<String>,
    paths: Vec<String>,
    kind: TextKind,
) -> Result<ResponseText, ResponsesError> {
    let links: Vec<(String, String)> = hosts.into_iter().zip(paths).collect();
    ResponseText::from_stored(template, &links, kind).map_err(|_| ResponsesError::Corrupt)
}

fn revision(row: RevisionRow) -> Result<Revision, ResponsesError> {
    let (lang, number, body, body_hosts, body_paths, email, email_hosts, email_paths, source, author) = row;
    let common = text(&body, body_hosts, body_paths, TextKind::Common)?;
    let email = email.map(|email| text(&email, email_hosts, email_paths, TextKind::Email)).transpose()?;
    let to_u32 = |n: i64| u32::try_from(n).map_err(|_| ResponsesError::Corrupt);
    Ok(Revision {
        lang: Locale::parse(&lang).map_err(|_| ResponsesError::Corrupt)?,
        revision: to_u32(number)?,
        translation: Translation::new(common, email).map_err(|_| ResponsesError::Corrupt)?,
        source_fr_revision: source.map(to_u32).transpose()?,
        author: AgentId::parse(&author)?,
    })
}

/// Une réponse et la dernière révision de chaque langue (au plus `RESPONSE_LANGUAGES_MAX`), lues dans un même état de
/// la base ; chaque texte est revérifié (`ResponseText::from_stored`), un titre qui n'est pas déjà dans sa forme admise
/// est illisible.
pub async fn get(conn: &mut PgConnection, id: ResponseId) -> Result<Response, ResponsesError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let meta: Option<(String, String, bool, String, bool)> = sqlx::query_as(
        "SELECT title, scope, official, owner_id::text, archived_at IS NOT NULL FROM responses WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let (title, scope, official, owner, archived) = meta.ok_or(ResponsesError::UnknownResponse)?;
    const SQL: &str = "SELECT DISTINCT ON (lang) lang, revision::bigint, body,
            ARRAY(SELECT l->>'host' FROM jsonb_array_elements(coalesce(body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            ARRAY(SELECT l->>'path' FROM jsonb_array_elements(coalesce(body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            email_body,
            ARRAY(SELECT l->>'host' FROM jsonb_array_elements(coalesce(email_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            ARRAY(SELECT l->>'path' FROM jsonb_array_elements(coalesce(email_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            source_fr_revision::bigint, author_id::text
         FROM response_revisions WHERE response_id = $1::uuid ORDER BY lang, revision DESC LIMIT $2";
    let max = i64::try_from(limits::RESPONSE_LANGUAGES_MAX).unwrap_or(i64::MAX);
    let rows: Vec<RevisionRow> =
        sqlx::query_as(SQL).bind(id.as_uuid().to_string()).bind(max + 1).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    if rows.len() > limits::RESPONSE_LANGUAGES_MAX {
        return Err(ResponsesError::Corrupt);
    }
    Ok(Response {
        id,
        title: ResponseTitle::parse(&title).ok().filter(|t| t.as_str() == title).ok_or(ResponsesError::Corrupt)?,
        scope: ResponseScope::parse(&scope).map_err(|_| ResponsesError::Corrupt)?,
        official,
        owner: AgentId::parse(&owner)?,
        archived,
        revisions: rows.into_iter().map(revision).collect::<Result<_, _>>()?,
    })
}
