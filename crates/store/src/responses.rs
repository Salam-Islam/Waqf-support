//! Bibliothèque de réponses (P1-T12b, BOT §5, contrat de PLAN P1-T12) : une réponse a un identifiant stable et des
//! révisions immuables par langue ; une traduction note la révision du français qu'elle traduit. Une réponse publique
//! ne se crée et ne se modifie qu'avec `CanEditSharedResponses` ; une réponse réservée aux agents (non officielle), par son
//! responsable ou un administrateur seulement.
//! Chaque écriture est auditée dans la même transaction. La dernière révision sert tout de suite aux macros, sauf ce que cite la
//! version en ligne du bot ([`macro_of`], [`macros`]). Une réponse archivée ne change plus, sauf pour être restaurée.

use std::collections::BTreeMap;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::{CanAdministerBot, CanEditSharedResponses, CanReply};
use domain::import_key::ImportKey;
use domain::response::{AllowedLinks, LinkParts, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::response_actions::{MacroActions, MacroAssign};
use domain::response_passage::{self, PassageRow, Rewritten};
use domain::source::Source;
use domain::{AgentId, ConversationNumber, IdError, Locale, ResponseId, Timestamp, limits};
use kb::bot_format::CitedResponse;
use kb::response_import::{SavedReply, SavedText};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::audit::{self, AuditStoreError};
use crate::bot::BotStoreError;
use crate::bot_live;

/// Qui écrit : un rédacteur (`CanEditSharedResponses` : D5 ou D10, P5-T14c2a) ou un agent, pour ses réponses réservées
/// aux agents.
#[derive(Clone, Copy)]
pub enum Editor<'a> {
    Kb(&'a CanEditSharedResponses),
    Agent(&'a CanReply),
    /// Import du bot (P5-T3d) : réponses publiques seulement.
    BotImport(&'a CanAdministerBot),
}

impl Editor<'_> {
    pub(crate) fn agent(self) -> AgentId {
        match self {
            Self::Kb(cap) => cap.agent(),
            Self::Agent(cap) => cap.agent(),
            Self::BotImport(cap) => cap.agent(),
        }
    }
    /// Une réponse publique ou une procédure officielle demande un rédacteur ; une réponse réservée aux agents, son
    /// responsable ou un administrateur : D5 et D10 ne suffisent pas pour celle d'un collègue.
    pub fn may_edit(self, scope: ResponseScope, official: bool, owner: AgentId) -> bool {
        match self {
            Self::Kb(cap) => cap.administers() || official || scope == ResponseScope::Public || cap.agent() == owner,
            Self::Agent(cap) => scope == ResponseScope::Agents && !official && cap.agent() == owner,
            Self::BotImport(_) => scope == ResponseScope::Public,
        }
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResponsesError {
    #[error("trop de langues pour une réponse")]
    TooManyLanguages,
    #[error("droit insuffisant")]
    Denied,
    #[error("réponse inconnue")]
    UnknownResponse,
    /// La révision lue n'est plus la dernière dans cette langue : rien n'est écrasé.
    #[error("révision périmée")]
    Conflict,
    #[error("agent inconnu")]
    UnknownAgent,
    /// Étiquette d'une action de macro inconnue ou archivée.
    #[error("étiquette inconnue")]
    UnknownTag,
    /// La réponse est verrouillée par une autre écriture au-delà du délai d'attente.
    #[error("réponse occupée")]
    Busy,
    #[error("réponse archivée")]
    Archived,
    /// Révision du français absente pour une traduction, inconnue, ou donnée pour le français lui-même.
    #[error("révision du français traduite invalide")]
    Source,
    /// Changer l'original : la langue choisie n'est pas une traduction entièrement à jour.
    #[error("traduction pas à jour")]
    NotUpToDate,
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
        crate::tally::note_error(&error);
        if matches!(error, sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) {
            return Self::Corrupt;
        }
        let code = error.as_database_error().and_then(|e| e.code()).map(|code| code.into_owned());
        if code.as_deref() == Some("55P03") {
            return Self::Busy;
        }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseState {
    Active,
    /// Reprise d'un ancien outil et pas encore relue (P4-T3c) : se modifie, mais ne sert ni aux agents ni au bot.
    ToReview,
    Archived,
}

impl ResponseState {
    /// Code rendu par les requêtes de ce module.
    fn parse(code: &str) -> Result<Self, ResponsesError> {
        match code {
            "active" => Ok(Self::Active),
            "to_review" => Ok(Self::ToReview),
            "archived" => Ok(Self::Archived),
            _ => Err(ResponsesError::Corrupt),
        }
    }
}

/// Résultat d'un archivage ou d'une restauration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Changed,
    /// Déjà dans l'état demandé : rien n'est écrit ni audité.
    Unchanged,
}

/// Dernière révision de chaque langue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    pub lang: Locale,
    pub revision: u32,
    pub translation: Translation,
    /// Pour une traduction : la langue et la révision de l'original qu'elle traduit ; `None` pour l'original.
    pub source: Option<(Locale, u32)>,
    /// Pour une traduction : le texte de la révision de l'original qu'elle traduit (ADR 0022) ; `None` s'il n'y en a pas.
    pub source_text: Option<Translation>,
    /// Source de chaque passage, écrite par un geste sur un passage (P1-T21f4) ; `None` : chaque passage traduit celui
    /// de même place dans `source_text`.
    pub passage_sources: Option<PassageSources>,
    /// Titre dans cette langue (P1-T21f5) ; `None` : celui de l'original.
    pub title: Option<ResponseTitle>,
    pub author: AgentId,
}

/// Texte du passage de l'original que traduit chaque passage d'une traduction, texte commun puis texte d'email, dans
/// la forme où on les écrit ; une chaîne vide : source inconnue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassageSources {
    pub common: Vec<String>,
    pub email: Vec<String>,
}

/// Passages d'un texte commun et d'un texte d'email.
fn split_both(translation: &Translation) -> (Vec<String>, Vec<String>) {
    let email = translation.email().map(ResponseText::authored).unwrap_or_default();
    (response_passage::split(&translation.common().authored()), response_passage::split(&email))
}

/// Sources des passages d'une révision : celles écrites par un geste, sinon les passages du texte cité.
fn sources_of(revision: &Revision) -> Option<(Vec<String>, Vec<String>)> {
    match &revision.passage_sources {
        Some(sources) => Some((sources.common.clone(), sources.email.clone())),
        None => revision.source_text.as_ref().map(split_both),
    }
}

/// Traduction validée passage par passage (ADR 0022 point 5) : chacun de ses passages, texte d'email compris, traduit
/// celui de même place de l'original en vigueur, et il n'en manque ni n'en reste aucun.
fn validated_against(original: &Revision, revision: &Revision) -> bool {
    let (original, original_email) = split_both(&original.translation);
    let (common, email) = split_both(&revision.translation);
    let (sources, sources_email) = sources_of(revision).unwrap_or_default();
    response_passage::validated(&response_passage::compare(&original, &common, &sources))
        && response_passage::validated(&response_passage::compare(&original_email, &email, &sources_email))
}

/// Traduction à revoir (ADR 0022) : ses passages ne traduisent pas, un à un, ceux de l'original en vigueur, ou il en manque
/// ou en reste. Un texte d'email que la traduction n'a pas du tout ne manque pas : son texte commun le remplace à l'envoi.
/// Sans original lisible ni source, rien n'est à jour. L'original ne l'est jamais.
fn late_against(origin: Locale, original: Option<&Revision>, revision: &Revision) -> bool {
    let wanted = original.map(|original| split_both(&original.translation));
    let (common, email) = split_both(&revision.translation);
    revision.lang != origin
        && sources_of(revision).zip(wanted).is_none_or(|(sources, wanted)| {
            sources != wanted || common.len() != wanted.0.len() || (!email.is_empty() && email.len() != wanted.1.len())
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub id: ResponseId,
    pub title: ResponseTitle,
    pub scope: ResponseScope,
    pub official: bool,
    /// Écrite pour après une action de l'équipe : jamais donnée à l'IA (P6-T2b3).
    pub after_action: bool,
    pub owner: AgentId,
    /// Langue de l'original (ADR 0022) : les autres langues le traduisent.
    pub source_lang: Locale,
    pub verified_at: Timestamp,
    pub state: ResponseState,
    /// Dernière révision de chaque langue, triées par code de langue.
    pub revisions: Vec<Revision>,
    /// Actions de la macro, appliquées à l'envoi (P1-T12e).
    pub actions: MacroActions,
}

impl Response {
    /// Dernière révision de l'original.
    pub fn original(&self) -> Option<&Revision> {
        self.revisions.iter().find(|r| r.lang == self.source_lang)
    }

    /// Traduction à revoir (ADR 0022) : elle ne traduit pas le texte en vigueur de l'original. Un retour de l'original à
    /// un texte déjà traduit la remet à jour. L'original ne l'est jamais. Même règle que `Summary::late`.
    pub fn late(&self, revision: &Revision) -> bool {
        late_against(self.source_lang, self.original(), revision)
    }

    /// Source de chaque passage d'une traduction, une par passage de chacun de ses textes (vide : inconnue), à garder
    /// telle quelle par un geste sur un autre passage.
    pub fn passage_sources(&self, revision: &Revision) -> PassageSources {
        let (common, email) = split_both(&revision.translation);
        let (sources, sources_email) = sources_of(revision).unwrap_or_default();
        let align = |passages: &[String], sources: &[String]| {
            (0..passages.len()).map(|i| sources.get(i).cloned().unwrap_or_default()).collect()
        };
        PassageSources { common: align(&common, &sources), email: align(&email, &sources_email) }
    }

    /// Sources à enregistrer quand la traduction `lang` est réécrite d'un bloc (ADR 0022 point 5) : tant qu'elle est à
    /// revoir et qu'un passage reste tel quel, ce passage garde la sienne et reste à revoir. `None` : le texte entier
    /// traduit l'original en vigueur (langue nouvelle, déjà à jour ou réécrite en entier ; original).
    pub fn carried_sources(&self, lang: Locale, written: &Translation) -> Option<PassageSources> {
        let current = self.revisions.iter().find(|r| r.lang == lang).filter(|r| self.late(r))?;
        let (original, original_email) = self.original().map(|r| split_both(&r.translation))?;
        let (old, old_email) = split_both(&current.translation);
        let sources = self.passage_sources(current);
        let (new, new_email) = split_both(written);
        let carry = |original: &[String], passages, sources, new: &[String]| {
            response_passage::carried(original, &Rewritten { passages, sources }, new)
        };
        let (common, kept) = carry(&original, old, sources.common, &new);
        let (email, kept_email) = carry(&original_email, old_email, sources.email, &new_email);
        (kept || kept_email).then_some(PassageSources { common, email })
    }

    /// Passages d'une traduction face à l'original en vigueur, texte commun puis texte d'email ; `None` pour
    /// l'original. Chaque passage traduit celui de même place dans le texte de l'original qu'elle cite.
    pub fn passages(&self, revision: &Revision) -> Option<(Vec<PassageRow>, Vec<PassageRow>)> {
        if revision.lang == self.source_lang {
            return None;
        }
        let (original, original_email) = self.original().map(|r| split_both(&r.translation)).unwrap_or_default();
        let (common, email) = split_both(&revision.translation);
        let (sources, sources_email) = sources_of(revision).unwrap_or_default();
        Some((
            response_passage::compare(&original, &common, &sources),
            response_passage::compare(&original_email, &email, &sources_email),
        ))
    }
}

fn entry(editor: Editor<'_>, action: &'static str, id: ResponseId) -> Result<AuditEntry, AuditError> {
    entry_with(editor, action, id, &[])
}

/// Entrée d'audit avec ce qui a changé (identifiants, codes, nombres : jamais de texte libre).
pub(crate) fn entry_with(
    editor: Editor<'_>,
    action: &'static str,
    id: ResponseId,
    changes: &[(&'static str, AuditValue)],
) -> Result<AuditEntry, AuditError> {
    let mut details = AuditDetails::new();
    for (key, value) in changes {
        details.insert(AuditCode::from_static(key)?, value.clone())?;
    }
    Ok(AuditEntry {
        actor: AuditActor::Agent(editor.agent()),
        action: AuditCode::from_static(action)?,
        target: Some(AuditTarget::new("response", id.as_uuid())?),
        ip_hash: None,
        details,
    })
}

/// Liens en jsonb `[{"host", "path"}]`, dans l'ordre des repères.
fn links_json(links: &[LinkParts]) -> String {
    let link = |l: &LinkParts| serde_json::json!({ "host": l.host(), "path": l.path() });
    serde_json::Value::Array(links.iter().map(link).collect()).to_string()
}

/// Une réponse à créer : son original est écrit dans la langue `origin` (ADR 0022).
pub struct NewResponse {
    pub title: ResponseTitle,
    pub scope: ResponseScope,
    pub official: bool,
    pub origin: Locale,
    pub original: Translation,
}

/// Crée une réponse avec la première révision de son original (`response.created`). L'auteur en est le responsable.
pub async fn create(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    new: &NewResponse,
    now: Timestamp,
) -> Result<ResponseId, ResponsesError> {
    let NewResponse { title, scope, official, origin, original } = new;
    let (scope, official) = (*scope, *official);
    if !editor.may_edit(scope, official, editor.agent()) {
        return Err(ResponsesError::Denied);
    }
    let mut tx = conn.begin().await?;
    let id = insert(&mut tx, editor.agent(), (None, None), (title, scope, official, *origin), now).await?;
    first_revisions(&mut tx, id, &[(*origin, None, original.common(), original.email())]).await?;
    audit::append(&mut tx, &entry(editor, "response.created", id)?).await?;
    tx.commit().await?;
    Ok(id)
}

/// Écrit la ligne d'une réponse neuve (titre, portée, officielle, langue de l'original), sans texte. `id` : celui d'un
/// fichier importé ; sinon la base en donne un. `import_key` : celui d'une réponse reprise d'un ancien outil, à relire.
async fn insert(
    tx: &mut PgConnection,
    owner: AgentId,
    (id, import_key): (Option<ResponseId>, Option<&ImportKey>),
    (title, scope, official, origin): (&ResponseTitle, ResponseScope, bool, Locale),
    now: Timestamp,
) -> Result<ResponseId, ResponsesError> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO responses (id, title, scope, official, owner_id, source_lang, import_key, to_review, archived_at,
                                verified_at, created_at)
         VALUES (coalesce($7::uuid, uuidv7()), $2, $3, $4, $5::uuid, $6, $8, $8 IS NOT NULL,
                 CASE WHEN $8 IS NOT NULL THEN 'epoch'::timestamptz + $1 * interval '1 microsecond' END,
                 to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond',
                 to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(now.as_unix_micros())
    .bind(title.as_str())
    .bind(scope.as_str())
    .bind(official)
    .bind(owner.as_uuid().to_string())
    .bind(origin.as_str())
    .bind(id.map(|id| id.as_uuid().to_string()))
    .bind(import_key.map(ImportKey::as_str))
    .fetch_one(&mut *tx)
    .await?;
    Ok(ResponseId::parse(&id)?)
}

/// Crée la réponse publique `cited` d'un fichier du bot, sous son identifiant (`response.created`) : l'original dans la
/// langue `origin`, qui doit être une de ses langues, et les autres langues, chacune sa première révision, qui le traduit.
pub(crate) async fn create_cited(
    tx: &mut PgConnection,
    editor: Editor<'_>,
    cited: &CitedResponse,
    origin: Locale,
    now: Timestamp,
) -> Result<(), ResponsesError> {
    let meta = (&cited.title, ResponseScope::Public, cited.official, origin);
    insert(tx, editor.agent(), (Some(cited.id), None), meta, now).await?;
    let texts: Vec<_> = cited.texts.iter().map(|(lang, text)| (*lang, None, text, None)).collect();
    first_revisions(tx, cited.id, &texts).await?;
    audit::append(tx, &entry(editor, "response.created", cited.id)?).await?;
    Ok(())
}

/// Écrit une réponse reprise d'un ancien outil (P4-T3c), à relire, avec toutes ses langues (`response.imported`).
pub(crate) async fn create_to_review(
    tx: &mut PgConnection,
    editor: Editor<'_>,
    reply: &SavedReply,
    now: Timestamp,
) -> Result<ResponseId, ResponsesError> {
    let original = reply.texts.first().ok_or(ResponsesError::Corrupt)?;
    if !editor.may_edit(reply.scope, false, editor.agent()) {
        return Err(ResponsesError::Denied);
    }
    let meta = (&original.title, reply.scope, false, original.locale);
    let id = insert(tx, editor.agent(), (None, Some(&reply.key)), meta, now).await?;
    // Le titre de l'original est celui de la réponse : une traduction du même nom n'en a pas à elle.
    let own = |t: &'_ SavedText| t.title != original.title;
    let texts: Vec<_> = (reply.texts.iter())
        .map(|t| (t.locale, own(t).then_some(&t.title), t.translation.common(), t.translation.email()))
        .collect();
    first_revisions(tx, id, &texts).await?;
    audit::append(tx, &entry(editor, "response.imported", id)?).await?;
    Ok(id)
}

/// Première révision de chaque langue d'une réponse neuve (titre propre, texte commun, texte d'email) : l'original, dans la
/// langue d'origine de la réponse, et ses traductions, qui le citent.
async fn first_revisions(
    tx: &mut PgConnection,
    id: ResponseId,
    texts: &[(Locale, Option<&ResponseTitle>, &ResponseText, Option<&ResponseText>)],
) -> Result<(), ResponsesError> {
    let rows: Vec<serde_json::Value> = texts
        .iter()
        .map(|(lang, title, common, email)| {
            serde_json::json!({
                "lang": lang.as_str(),
                "title": title.map(ResponseTitle::as_str),
                "body": common.template(),
                "links": links_json(common.links()),
                "email": email.map(ResponseText::template),
                "email_links": email.map(|email| links_json(email.links())),
            })
        })
        .collect();
    // Source d'une traduction : même colonne que [`revise`] selon la langue de l'original.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, title, body, body_links, email_body, email_links,
                                         source_fr_revision, origin_lang, origin_revision, author_id, created_at)
         SELECT r.id, t.lang, 1, t.title, t.body, t.links::jsonb, t.email, t.email_links::jsonb,
                CASE WHEN t.lang <> r.source_lang AND r.source_lang = 'fr' THEN 1 END,
                CASE WHEN t.lang <> r.source_lang AND r.source_lang <> 'fr' THEN r.source_lang END,
                CASE WHEN t.lang <> r.source_lang AND r.source_lang <> 'fr' THEN 1 END,
                r.owner_id, r.created_at
         FROM responses r, jsonb_to_recordset($2::jsonb)
              AS t(lang text, title text, body text, links text, email text, email_links text)
         WHERE r.id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(serde_json::Value::Array(rows).to_string())
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Réponse, langue, révision, texte commun et ses liens, texte d'email et ses liens, source (langue, révision), auteur,
/// sources des passages.
type RevisionRow = (
    String,
    String,
    i64,
    String,
    Vec<String>,
    Vec<String>,
    Option<String>,
    Vec<String>,
    Vec<String>,
    Option<String>,
    Option<i64>,
    String,
    Option<Vec<String>>,
    Option<Vec<String>>,
    Option<String>,
);

fn text(
    template: &str,
    hosts: Vec<String>,
    paths: Vec<String>,
    kind: TextKind,
) -> Result<ResponseText, ResponsesError> {
    let links: Vec<(String, String)> = hosts.into_iter().zip(paths).collect();
    ResponseText::from_stored(template, &links, kind).map_err(|_| ResponsesError::Corrupt)
}

fn revision(row: RevisionRow) -> Result<(String, Revision), ResponsesError> {
    let (id, lang, number, body, body_hosts, body_paths, email, email_hosts, email_paths, source_lang, source, author) =
        (row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8, row.9, row.10, row.11);
    let title = row.14.as_deref().map(stored_title).transpose()?;
    let passage_sources = match (row.12, row.13) {
        (Some(common), Some(email)) => Some(PassageSources { common, email }),
        (None, None) => None,
        _ => return Err(ResponsesError::Corrupt),
    };
    let common = text(&body, body_hosts, body_paths, TextKind::Common)?;
    let email = email.map(|email| text(&email, email_hosts, email_paths, TextKind::Email)).transpose()?;
    let to_u32 = |n: i64| u32::try_from(n).map_err(|_| ResponsesError::Corrupt);
    let revision = Revision {
        lang: Locale::parse(&lang).map_err(|_| ResponsesError::Corrupt)?,
        revision: to_u32(number)?,
        translation: Translation::new(common, email).map_err(|_| ResponsesError::Corrupt)?,
        source_text: None,
        source: match (source_lang, source) {
            (Some(lang), Some(n)) => Some((Locale::parse(&lang).map_err(|_| ResponsesError::Corrupt)?, to_u32(n)?)),
            (None, None) => None,
            _ => return Err(ResponsesError::Corrupt),
        },
        passage_sources,
        title,
        author: AgentId::parse(&author)?,
    };
    Ok((id, revision))
}

/// Dernière révision de chaque langue de réponses (colonnes de `RevisionRow`, les mêmes que `CITED`).
const LATEST: &str = "SELECT DISTINCT ON (response_id, lang) response_id::text, lang, revision::bigint, body,
            ARRAY(SELECT l->>'host' FROM jsonb_array_elements(coalesce(body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            ARRAY(SELECT l->>'path' FROM jsonb_array_elements(coalesce(body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            email_body,
            ARRAY(SELECT l->>'host' FROM jsonb_array_elements(coalesce(email_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            ARRAY(SELECT l->>'path' FROM jsonb_array_elements(coalesce(email_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            coalesce(origin_lang, source_lang), coalesce(origin_revision, source_fr_revision)::bigint, author_id::text,
            body_sources, email_sources, title
         FROM response_revisions WHERE response_id = ANY($1::uuid[]) ORDER BY response_id, lang, revision DESC LIMIT $2";

/// Révisions citées, par (réponse, langue, révision) (colonnes de `RevisionRow`, les mêmes que `LATEST`).
const CITED: &str = "SELECT response_id::text, lang, revision::bigint, body,
            ARRAY(SELECT l->>'host' FROM jsonb_array_elements(coalesce(body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            ARRAY(SELECT l->>'path' FROM jsonb_array_elements(coalesce(body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            email_body,
            ARRAY(SELECT l->>'host' FROM jsonb_array_elements(coalesce(email_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            ARRAY(SELECT l->>'path' FROM jsonb_array_elements(coalesce(email_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
            coalesce(origin_lang, source_lang), coalesce(origin_revision, source_fr_revision)::bigint, author_id::text,
            body_sources, email_sources, title
         FROM response_revisions
         WHERE (response_id, lang, revision) IN (SELECT * FROM unnest($1::uuid[], $2::text[], $3::int[]))";

/// Dernière révision de chaque langue des réponses `ids` (au plus `RESPONSE_LANGUAGES_MAX` chacune, `Corrupt`
/// au-delà), triées par réponse puis par code de langue, chacune avec le texte de l'original qu'elle cite.
async fn latest(tx: &mut PgConnection, ids: &[String]) -> Result<Vec<(String, Revision)>, ResponsesError> {
    let per = i64::try_from(limits::RESPONSE_LANGUAGES_MAX).unwrap_or(i64::MAX).saturating_add(1);
    let max = i64::try_from(ids.len()).unwrap_or(i64::MAX).saturating_mul(per);
    let rows: Vec<RevisionRow> = sqlx::query_as(LATEST).bind(ids).bind(max).fetch_all(&mut *tx).await?;
    let mut revisions: Vec<(String, Revision)> = rows.into_iter().map(revision).collect::<Result<_, _>>()?;
    for id in ids {
        if revisions.iter().filter(|(of, _)| of == id).count() > limits::RESPONSE_LANGUAGES_MAX {
            return Err(ResponsesError::Corrupt);
        }
    }
    with_sources(tx, &mut revisions).await?;
    Ok(revisions)
}

/// Les révisions (réponse, langue, numéro) qui existent parmi `wanted`, sans le texte de l'original qu'elles citent.
async fn numbered(
    tx: &mut PgConnection,
    wanted: impl Iterator<Item = (String, Locale, u32)>,
) -> Result<Vec<(String, Revision)>, ResponsesError> {
    let (mut ids, mut langs, mut numbers) = (Vec::new(), Vec::new(), Vec::new());
    for (id, lang, n) in wanted {
        ids.push(id);
        langs.push(lang.as_str().to_owned());
        numbers.push(i64::from(n));
    }
    let rows: Vec<RevisionRow> =
        sqlx::query_as(CITED).bind(&ids).bind(&langs).bind(&numbers).fetch_all(&mut *tx).await?;
    rows.into_iter().map(revision).collect()
}

/// Textes de l'original cités par les traductions (une révision au plus par langue lue).
async fn with_sources(tx: &mut PgConnection, revisions: &mut [(String, Revision)]) -> Result<(), ResponsesError> {
    let cited = revisions.iter().filter_map(|(id, r)| r.source.map(|(lang, n)| (id.clone(), lang, n)));
    let sources = numbered(tx, cited).await?;
    for (id, current) in revisions {
        let cited = current
            .source
            .and_then(|(lang, n)| sources.iter().find(|(of, s)| of == id && s.lang == lang && s.revision == n));
        current.source_text = cited.map(|(_, s)| s.translation.clone());
    }
    Ok(())
}

/// Réponse, langue, révision, texte commun et ses liens (hôtes, chemins).
type CommonRow = (String, String, i64, String, Vec<String>, Vec<String>);

/// Remet dans `revisions` ce que la version en ligne du bot cite (AC-BOT-3, F-MACRO-4) : pour chaque texte qu'elle montre, la
/// dernière révision qui a ce texte commun, à la place d'une plus récente ; un texte d'email modifié seul n'attend donc pas, le
/// bot ne le montre jamais. Rend les réponses citées, que la macro propose même archivées. « En ligne » : la version désignée, même bot arrêté (il peut être
/// relancé). Une version que le contrôle refuse ne cite rien ([`bot_live::cited_texts`]).
async fn hold_online(
    tx: &mut Transaction<'_, Postgres>,
    server: &AllowedLinks,
    revisions: &mut [(String, Revision)],
) -> Result<Vec<String>, ResponsesError> {
    let online = bot_live::cited_texts(tx, server).await.map_err(|error| match error {
        BotStoreError::Database { code } => ResponsesError::Database { code },
        _ => ResponsesError::Corrupt,
    })?;
    let shown = |id: &str, lang: &str| {
        let texts = online.iter().find(|(of, _)| of == id).map(|(_, texts)| texts)?;
        texts.iter().find(|(l, _)| l.as_str() == lang).map(|(_, text)| text.as_str())
    };
    let (mut ids, mut langs) = (Vec::new(), Vec::new());
    for (id, latest) in revisions.iter() {
        let lang = latest.lang.as_str();
        if shown(id, lang).is_some_and(|text| text != latest.translation.common().authored()) {
            ids.push(id.clone());
            langs.push(lang.to_owned());
        }
    }
    if !ids.is_empty() {
        let rows: Vec<CommonRow> = sqlx::query_as(
            "SELECT v.response_id::text, v.lang, v.revision::bigint, v.body,
                    ARRAY(SELECT l->>'host' FROM jsonb_array_elements(coalesce(v.body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i),
                    ARRAY(SELECT l->>'path' FROM jsonb_array_elements(coalesce(v.body_links, '[]')) WITH ORDINALITY AS t(l, i) ORDER BY i)
             FROM unnest($1::uuid[], $2::text[]) AS w(id, lang) CROSS JOIN LATERAL
                  (SELECT * FROM response_revisions r WHERE r.response_id = w.id AND r.lang = w.lang
                   ORDER BY r.revision DESC LIMIT $3) v
             ORDER BY v.revision ASC",
        )
        .bind(&ids)
        .bind(&langs)
        .bind(i64::from(limits::RESPONSE_ONLINE_LOOKBACK_MAX))
        .fetch_all(&mut **tx)
        .await?;
        // De la plus ancienne à la plus récente : la dernière qui a ce texte reste.
        let mut kept: BTreeMap<(String, String), i64> = BTreeMap::new();
        for (id, lang, number, body, hosts, paths) in rows {
            let same = |text: ResponseText| shown(&id, &lang) == Some(text.authored().as_str());
            // Une ancienne révision que les règles du jour refusent n'est pas celle que montre une version lisible.
            if text(&body, hosts, paths, TextKind::Common).is_ok_and(same) {
                kept.insert((id, lang), number);
            }
        }
        let wanted = kept.into_iter().map(|((id, lang), number)| {
            let lang = Locale::parse(&lang).map_err(|_| ResponsesError::Corrupt)?;
            Ok((id, lang, u32::try_from(number).map_err(|_| ResponsesError::Corrupt)?))
        });
        let wanted: Vec<_> = wanted.collect::<Result<_, ResponsesError>>()?;
        let mut held = numbered(tx, wanted.into_iter()).await?;
        with_sources(tx, &mut held).await?;
        for (id, revision) in held {
            if let Some((_, slot)) = revisions.iter_mut().find(|(of, r)| *of == id && r.lang == revision.lang) {
                *slot = revision;
            }
        }
    }
    Ok(online.into_iter().map(|(id, _)| id).collect())
}

/// La réponse `id` telle que sa macro l'insère : comme [`get`], mais ce que cite la version en ligne du bot attend la mise en
/// ligne (texte, et archivage : elle reste active). Avec elle, ses traductions à revoir : celles qui ne traduisent ni l'original
/// inséré, ni le dernier.
pub async fn macro_of(
    conn: &mut PgConnection,
    id: ResponseId,
    server: &AllowedLinks,
) -> Result<(Response, Vec<Locale>), ResponsesError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let mut response = read(&mut tx, &[id]).await?.pop().ok_or(ResponsesError::UnknownResponse)?;
    let before = response.clone();
    let id = id.as_uuid().to_string();
    let mut revisions: Vec<_> = response.revisions.drain(..).map(|r| (id.clone(), r)).collect();
    if hold_online(&mut tx, server, &mut revisions).await?.contains(&id) {
        response.state = ResponseState::Active;
    }
    tx.commit().await?;
    response.revisions = revisions.into_iter().map(|(_, r)| r).collect();
    let late = response.revisions.iter().filter(|r| response.late(r) && before.late(r)).map(|r| r.lang).collect();
    Ok((response, late))
}

/// Traduction d'un texte commun en retard sur l'original (BOT §4, V3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LateTranslation {
    pub response: ResponseId,
    pub locale: Locale,
    /// Depuis quand l'original a changé ; `None` si la traduction ne cite pas de révision antérieure de l'original.
    pub since: Option<Timestamp>,
}

/// Texte commun d'une traduction en retard sur `wanted`, les passages du texte commun de l'original en vigueur (règle de
/// `late_against`, sans le texte d'email).
fn common_late(wanted: Option<&[String]>, revision: &Revision) -> bool {
    let passages = split_both(&revision.translation).0.len();
    sources_of(revision).zip(wanted).is_none_or(|((common, _), wanted)| common != wanted || passages != wanted.len())
}

/// Traductions des réponses `ids`, dans les langues `served`, dont le texte commun ne traduit plus l'original en
/// vigueur (règle de `late_against`, sans le texte d'email, que le bot ne montre pas), triées par réponse et langue.
pub(crate) async fn late_common(
    tx: &mut PgConnection,
    ids: &[String],
    served: &[Locale],
) -> Result<Vec<LateTranslation>, ResponsesError> {
    let origins: Vec<(String, String)> =
        sqlx::query_as("SELECT id::text, source_lang FROM responses WHERE id = ANY($1::uuid[])")
            .bind(ids)
            .fetch_all(&mut *tx)
            .await?;
    let revisions = latest(tx, ids).await?;
    let (mut of, mut langs, mut sources, mut cited) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (id, origin) in &origins {
        let origin = Locale::parse(origin).map_err(|_| ResponsesError::Corrupt)?;
        let own = || revisions.iter().filter(|(r, _)| r == id).map(|(_, r)| r);
        let wanted = own().find(|r| r.lang == origin).map(|r| split_both(&r.translation).0);
        for revision in own().filter(|r| r.lang != origin && served.contains(&r.lang)) {
            if common_late(wanted.as_deref(), revision) {
                of.push(id.clone());
                langs.push(revision.lang.as_str().to_owned());
                sources.push(origin.as_str().to_owned());
                cited.push(revision.source.filter(|(lang, _)| *lang == origin).map(|(_, n)| i64::from(n)));
            }
        }
    }
    let rows: Vec<(String, String, Option<i64>)> = sqlx::query_as(
        "SELECT t.id::text, t.lang, (extract(epoch FROM min(r.created_at)) * 1000000)::bigint
         FROM unnest($1::uuid[], $2::text[], $3::text[], $4::bigint[]) AS t(id, lang, origin, cited)
         LEFT JOIN response_revisions r ON r.response_id = t.id AND r.lang = t.origin AND r.revision > t.cited
         GROUP BY t.id, t.lang ORDER BY t.id, t.lang",
    )
    .bind(&of)
    .bind(&langs)
    .bind(&sources)
    .bind(&cited)
    .fetch_all(tx)
    .await?;
    rows.into_iter()
        .map(|(id, lang, since)| {
            Ok(LateTranslation {
                response: ResponseId::parse(&id)?,
                locale: Locale::parse(&lang).map_err(|_| ResponsesError::Corrupt)?,
                since: since.map(Timestamp::from_unix_micros).transpose().map_err(|_| ResponsesError::Corrupt)?,
            })
        })
        .collect()
}

/// Texte commun à donner comme source de l'IA pour chaque réponse de `ids`, dans leur ordre : l'original si `lang` est
/// `None` ; sinon dans la langue `lang`, sinon en anglais, sinon l'original (F-MACRO-3) ; jamais une traduction en retard
/// sur l'original. Sans titre dans cette langue, celui de la réponse.
pub(crate) async fn current_common(
    tx: &mut PgConnection,
    ids: &[String],
    lang: Option<Locale>,
) -> Result<Vec<Source>, ResponsesError> {
    let metas: Vec<(String, String, String)> =
        sqlx::query_as("SELECT id::text, title, source_lang FROM responses WHERE id = ANY($1::uuid[])")
            .bind(ids)
            .fetch_all(&mut *tx)
            .await?;
    let revisions = latest(tx, ids).await?;
    let english = Locale::parse("en").map_err(|_| ResponsesError::Corrupt)?;
    let mut sources = Vec::new();
    for id in ids {
        let (_, title, origin) = metas.iter().find(|(of, ..)| of == id).ok_or(ResponsesError::Corrupt)?;
        let origin = Locale::parse(origin).map_err(|_| ResponsesError::Corrupt)?;
        let own = |lang: Locale| revisions.iter().find(|(of, r)| of == id && r.lang == lang).map(|(_, r)| r);
        let original = own(origin).ok_or(ResponsesError::Corrupt)?;
        let wanted = split_both(&original.translation).0;
        let up_to_date = |r: &&Revision| r.lang == origin || !common_late(Some(&wanted), r);
        let wished = lang.map_or_default(|lang| vec![lang, english]);
        let chosen = wished.into_iter().find_map(|l| own(l).filter(up_to_date)).unwrap_or(original);
        let title = chosen.title.clone().map_or_else(|| stored_title(title), Ok)?;
        sources.push(Source::response(ResponseId::parse(id)?, chosen.lang, &title, chosen.translation.common()));
    }
    Ok(sources)
}

/// Titre relu tel quel : une forme que `ResponseTitle::parse` corrigerait (espaces de bord) est une ligne abîmée.
fn stored_title(title: &str) -> Result<ResponseTitle, ResponsesError> {
    ResponseTitle::parse(title).ok().filter(|t| t.as_str() == title).ok_or(ResponsesError::Corrupt)
}

/// Une réponse et la dernière révision de chaque langue (au plus `RESPONSE_LANGUAGES_MAX`), lues dans un même état de
/// la base ; chaque texte est revérifié (`ResponseText::from_stored`), un titre qui n'est pas déjà dans sa forme admise
/// est illisible.
pub async fn get(conn: &mut PgConnection, id: ResponseId) -> Result<Response, ResponsesError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let found = read(&mut tx, &[id]).await?.pop();
    tx.commit().await?;
    found.ok_or(ResponsesError::UnknownResponse)
}

/// Identifiant, titre, portée, marques (officielle, après action), responsable, langue d'origine, vérifiée le, état, actions (étiquettes,
/// agent, statut).
type MetaRow =
    (String, String, String, bool, bool, String, String, i64, String, Vec<String>, Option<String>, Option<String>);

/// Les réponses de `ids` qui existent, comme [`get`], triées par identifiant, dans la transaction de l'appelant.
pub async fn read(tx: &mut PgConnection, ids: &[ResponseId]) -> Result<Vec<Response>, ResponsesError> {
    let ids: Vec<String> = ids.iter().map(|id| id.as_uuid().to_string()).collect();
    let metas: Vec<MetaRow> = sqlx::query_as(
        "SELECT id::text, title, scope, official, after_action, owner_id::text, source_lang,
                (extract(epoch FROM verified_at) * 1000000)::bigint,
                CASE WHEN archived_at IS NULL THEN 'active' WHEN to_review THEN 'to_review' ELSE 'archived' END,
                action_tags::text[], action_assign, action_status
         FROM responses WHERE id = ANY($1::uuid[]) ORDER BY id",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;
    let mut revisions = latest(tx, &ids).await?;
    let mut out = Vec::new();
    for (id, title, scope, official, after_action, owner, source_lang, verified_at, state, tags, assign, status) in
        metas
    {
        let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
        let actions =
            MacroActions::parse(&tags, assign.as_deref(), status.as_deref()).map_err(|_| ResponsesError::Corrupt)?;
        let own = revisions.extract_if(.., |(of, _)| *of == id).map(|(_, r)| r).collect();
        out.push(Response {
            id: ResponseId::parse(&id)?,
            title: stored_title(&title)?,
            scope: ResponseScope::parse(&scope).map_err(|_| ResponsesError::Corrupt)?,
            official,
            after_action,
            owner: AgentId::parse(&owner)?,
            source_lang: Locale::parse(&source_lang).map_err(|_| ResponsesError::Corrupt)?,
            verified_at: Timestamp::from_unix_micros(verified_at).map_err(|_| ResponsesError::Corrupt)?,
            state: ResponseState::parse(&state)?,
            revisions: own,
            actions,
        });
    }
    Ok(out)
}

/// Verrouille les réponses de `ids` qui existent, dans l'ordre des identifiants : à faire avant le premier audit d'une
/// transaction qui en écrit plusieurs, car chaque autre écriture prend sa réponse, puis l'audit.
pub(crate) async fn lock_all(tx: &mut PgConnection, ids: &[ResponseId]) -> Result<(), ResponsesError> {
    let ids: Vec<String> = ids.iter().map(|id| id.as_uuid().to_string()).collect();
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    sqlx::query("SELECT FROM responses WHERE id = ANY($1::uuid[]) ORDER BY id FOR UPDATE")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Remplace les actions de la macro (`response.actions_changed`) : qui peut modifier la réponse, pas sur une réponse
/// archivée. Chaque étiquette est active (`UnknownTag` sinon) et l'agent nommé est un compte actif qui peut recevoir
/// une demande (`UnknownAgent` sinon), verrouillés en partage jusqu'au COMMIT ; un refus n'écrit rien.
pub async fn set_actions(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    actions: &MacroActions,
) -> Result<(), ResponsesError> {
    let mut tx = conn.begin().await?;
    if lock(&mut tx, editor, id).await? == ResponseState::Archived {
        return Err(ResponsesError::Archived);
    }
    let (tags, assign, status) = actions.to_parts();
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM tags WHERE id = ANY($1::uuid[]) AND archived_at IS NULL FOR SHARE) t",
    )
    .bind(&tags)
    .fetch_one(&mut *tx)
    .await?;
    if usize::try_from(active).ok() != Some(tags.len()) {
        return Err(ResponsesError::UnknownTag);
    }
    if let Some(MacroAssign::Agent(agent)) = actions.assign() {
        let found: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM agents WHERE id = $1::uuid AND disabled_at IS NULL AND role IN ('agent', 'kb_editor', 'admin', 'owner')
             FOR SHARE",
        )
        .bind(agent.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?;
        if found.is_none() {
            return Err(ResponsesError::UnknownAgent);
        }
    }
    sqlx::query(
        "UPDATE responses SET action_tags = $2::uuid[], action_assign = $3, action_status = $4 WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(&tags)
    .bind(assign)
    .bind(status)
    .execute(&mut *tx)
    .await?;
    audit::append(&mut tx, &entry_with(editor, "response.actions_changed", id, &[])?).await?;
    tx.commit().await?;
    Ok(())
}

/// Nouvelle révision dans une langue, sur la dernière révision lue (`expected`, `None` si la langue n'existe pas).
pub struct Revise {
    pub lang: Locale,
    pub expected: Option<u32>,
    pub translation: Translation,
    /// Pour une traduction, la dernière révision lue de l'original ; `None` pour l'original.
    pub source_revision: Option<u32>,
    /// Geste sur un passage (P1-T21f4) : la source de chaque passage, une par passage de chaque texte ; `None` : chaque
    /// passage traduit celui de même place dans l'original cité.
    pub passage_sources: Option<PassageSources>,
    /// Titre dans cette langue, pour une traduction seulement (P1-T21f5) ; `None` : celui de l'original.
    pub title: Option<ResponseTitle>,
}

/// Ligne d'une réponse verrouillée pour une écriture, après contrôle du droit ; renvoie son état.
pub(crate) async fn lock(
    tx: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
) -> Result<ResponseState, ResponsesError> {
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    let row: Option<(String, bool, String, String)> = sqlx::query_as(
        "SELECT scope, official, owner_id::text, CASE WHEN archived_at IS NULL THEN 'active' WHEN to_review THEN 'to_review' ELSE 'archived' END FROM responses WHERE id = $1::uuid FOR UPDATE",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let (scope, official, owner, state) = row.ok_or(ResponsesError::UnknownResponse)?;
    let scope = ResponseScope::parse(&scope).map_err(|_| ResponsesError::Corrupt)?;
    if !editor.may_edit(scope, official, AgentId::parse(&owner)?) {
        return Err(ResponsesError::Denied);
    }
    ResponseState::parse(&state)
}

/// Ajoute une révision dans une langue (`response.revised`) et renvoie son numéro. Refusée sans le droit de modifier
/// la réponse, si elle est archivée, ou si la dernière révision de cette langue n'est plus `expected` (même en cas
/// d'écritures simultanées : la clé primaire départage). Une traduction cite la dernière révision de l'original, dans
/// la langue d'origine de la réponse lue sous son verrou (ADR 0022) ; l'original n'en cite aucune.
pub async fn revise(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    change: &Revise,
    now: Timestamp,
) -> Result<u32, ResponsesError> {
    let mut tx = conn.begin().await?;
    if lock(&mut tx, editor, id).await? == ResponseState::Archived {
        return Err(ResponsesError::Archived);
    }
    // Sous le verrou : langue d'origine, dernière révision de cette langue et de l'original, langues déjà écrites.
    let (origin, current, original, languages): (String, Option<i64>, Option<i64>, i64) = sqlx::query_as(
        "SELECT r.source_lang,
                (SELECT max(v.revision) FROM response_revisions v WHERE v.response_id = r.id AND v.lang = $2)::bigint,
                (SELECT max(v.revision) FROM response_revisions v
                 WHERE v.response_id = r.id AND v.lang = r.source_lang)::bigint,
                (SELECT count(DISTINCT v.lang) FROM response_revisions v WHERE v.response_id = r.id)
         FROM responses r WHERE r.id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(change.lang.as_str())
    .fetch_one(&mut *tx)
    .await?;
    if current != change.expected.map(i64::from) {
        return Err(ResponsesError::Conflict);
    }
    if current.is_none() && usize::try_from(languages).map_or(true, |n| n >= limits::RESPONSE_LANGUAGES_MAX) {
        return Err(ResponsesError::TooManyLanguages);
    }
    // Une traduction cite la dernière révision de l'original ; l'original n'en cite aucune.
    let wanted = if change.lang.as_str() == origin { None } else { original.or(Some(0)) };
    if change.source_revision.map(i64::from) != wanted {
        return Err(ResponsesError::Source);
    }
    // Une source par passage, pour une traduction seulement.
    let (passages, passages_email) = split_both(&change.translation);
    let aligned = |sources: &PassageSources| {
        sources.common.len() == passages.len() && sources.email.len() == passages_email.len()
    };
    let translated = change.passage_sources.is_some() || change.title.is_some();
    if translated && wanted.is_none() || change.passage_sources.as_ref().is_some_and(|sources| !aligned(sources)) {
        return Err(ResponsesError::Source);
    }
    // Original français : la colonne de la version précédente (`source_fr_revision`), qu'elle sait encore lire après un
    // retour arrière ; autre original : `origin_lang` et `origin_revision` (migration 0053, « expand »).
    let source = change.source_revision.map(i64::from);
    let (fr_source, origin_source) = if origin == "fr" { (source, None) } else { (None, source) };
    let origin_lang = origin_source.map(|_| origin.as_str());
    // La colonne est un `integer` : au-delà, la réponse ne prend plus de révision dans cette langue.
    let revision = change.expected.map_or(Some(1), |n| n.checked_add(1)).filter(|n| i32::try_from(*n).is_ok());
    let revision = revision.ok_or(ResponsesError::Conflict)?;
    let (common, email) = (change.translation.common(), change.translation.email());
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, email_body, email_links,
                                         source_fr_revision, origin_lang, origin_revision, author_id, body_sources,
                                         email_sources, title, created_at)
         VALUES ($2::uuid, $3, $4, $5, $6::jsonb, $7, $8::jsonb, $9, $11, $12, $10::uuid, $13, $14, $15,
                 to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond')",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string())
    .bind(change.lang.as_str())
    .bind(i64::from(revision))
    .bind(common.template())
    .bind(links_json(common.links()))
    .bind(email.map(ResponseText::template))
    .bind(email.map(|email| links_json(email.links())))
    .bind(fr_source)
    .bind(editor.agent().as_uuid().to_string())
    .bind(origin_lang)
    .bind(origin_source)
    .bind(change.passage_sources.as_ref().map(|sources| &sources.common))
    .bind(change.passage_sources.as_ref().map(|sources| &sources.email))
    .bind(change.title.as_ref().map(ResponseTitle::as_str))
    .execute(&mut *tx)
    .await
    .map_err(|error| match ResponsesError::from(error) {
        // Même numéro écrit entre-temps par une autre personne ; révision de l'original inexistante.
        ResponsesError::Database { code: Some(code) } if code == "23505" => ResponsesError::Conflict,
        ResponsesError::Database { code: Some(code) } if code == "23503" => ResponsesError::Source,
        other => other,
    })?;
    let changes = [
        ("revision", AuditValue::Int(i64::from(revision))),
        ("translation", AuditValue::Bool(change.source_revision.is_some())),
        ("passage", AuditValue::Bool(change.passage_sources.is_some())),
    ];
    audit::append(&mut tx, &entry_with(editor, "response.revised", id, &changes)?).await?;
    tx.commit().await?;
    Ok(revision)
}

/// Remet `common` comme texte commun d'une langue déjà écrite (annulation d'un retour arrière du bot), par une nouvelle
/// révision : texte d'email et titre gardés. `Conflict` si `seen`, la révision montrée, n'est plus la dernière. `None` si ce texte est déjà en vigueur. Pour une traduction, nul ne sait quel
/// original ce texte traduit : ses passages restent « à revoir ».
pub async fn restore_common(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    lang: Locale,
    seen: u32,
    common: ResponseText,
    now: Timestamp,
) -> Result<Option<u32>, ResponsesError> {
    let response = get(conn, id).await?;
    let current = response.revisions.iter().find(|r| r.lang == lang).ok_or(ResponsesError::Conflict)?;
    if current.translation.common() == &common {
        return Ok(None);
    }
    let unknown = vec![String::new(); response_passage::split(&common.authored()).len()];
    let sources = PassageSources { common: unknown, email: response.passage_sources(current).email };
    let translated = lang != response.source_lang;
    let change = Revise {
        lang,
        expected: Some(seen),
        translation: Translation::new(common, current.translation.email().cloned())
            .map_err(|_| ResponsesError::Corrupt)?,
        source_revision: if translated { response.original().map(|o| o.revision) } else { None },
        passage_sources: translated.then_some(sources),
        title: current.title.clone(),
    };
    revise(conn, editor, id, &change, now).await.map(Some)
}

/// Écrit d'un coup les textes communs `texts` (langue, texte), tous différents de ceux en vigueur, dans la réponse
/// `held`, lue sous [`lock_all`] : une révision par langue, texte d'email et titre gardés, les traductions « à revoir »
/// comme dans [`restore_common`] ; une seule ligne d'audit (`response.revised`, nombre de langues), pour ne pas tenir la
/// chaîne d'audit le temps d'un gros fichier.
pub(crate) async fn revise_cited(
    tx: &mut PgConnection,
    editor: Editor<'_>,
    held: &Response,
    texts: &[(Locale, &ResponseText)],
    now: Timestamp,
) -> Result<(), ResponsesError> {
    let current = |lang: Locale| held.revisions.iter().find(|r| r.lang == lang);
    let new = texts.iter().filter(|(lang, _)| current(*lang).is_none()).count();
    if held.revisions.len() + new > limits::RESPONSE_LANGUAGES_MAX {
        return Err(ResponsesError::TooManyLanguages);
    }
    let rows: Vec<serde_json::Value> = texts
        .iter()
        .map(|(lang, text)| {
            let translated = *lang != held.source_lang;
            let email = current(*lang).map(|r| held.passage_sources(r).email).unwrap_or_default();
            serde_json::json!({
                "lang": lang.as_str(),
                "body": text.template(),
                "links": links_json(text.links()),
                "sources": translated.then(|| vec![""; response_passage::split(&text.authored()).len()]),
                "email_sources": translated.then_some(email),
            })
        })
        .collect();
    sqlx::query(
        "WITH new AS (
           SELECT r.id, r.source_lang, t.*, coalesce(c.revision, 0) + 1 AS revision, c.email_body, c.email_links, c.title
           FROM responses r, jsonb_to_recordset($2::jsonb)
                AS t(lang text, body text, links text, sources text[], email_sources text[])
           LEFT JOIN LATERAL (SELECT * FROM response_revisions v WHERE v.response_id = $1::uuid AND v.lang = t.lang
                              ORDER BY v.revision DESC LIMIT 1) c ON true
           WHERE r.id = $1::uuid),
         origin AS (
           SELECT max(revision) AS revision FROM (
             SELECT revision FROM new WHERE lang = source_lang
             UNION ALL SELECT v.revision FROM response_revisions v JOIN responses r ON r.id = v.response_id
                       WHERE r.id = $1::uuid AND v.lang = r.source_lang) o)
         INSERT INTO response_revisions (response_id, lang, revision, body, body_links, email_body, email_links, title,
                                         body_sources, email_sources, source_fr_revision, origin_lang, origin_revision,
                                         author_id, created_at)
         SELECT n.id, n.lang, n.revision, n.body, n.links::jsonb, n.email_body, n.email_links, n.title,
                n.sources, n.email_sources,
                CASE WHEN n.lang <> n.source_lang AND n.source_lang = 'fr' THEN o.revision END,
                CASE WHEN n.lang <> n.source_lang AND n.source_lang <> 'fr' THEN n.source_lang END,
                CASE WHEN n.lang <> n.source_lang AND n.source_lang <> 'fr' THEN o.revision END,
                $3::uuid,
                to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond'
         FROM new n, origin o",
    )
    .bind(held.id.as_uuid().to_string())
    .bind(serde_json::Value::Array(rows).to_string())
    .bind(editor.agent().as_uuid().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let count = i64::try_from(texts.len()).unwrap_or(i64::MAX);
    audit::append(tx, &entry_with(editor, "response.revised", held.id, &[("languages", AuditValue::Int(count))])?)
        .await?;
    Ok(())
}

/// Changer l'original : la langue choisie, les dernières révisions lues de l'original et d'elle, le titre de la réponse
/// dans cette langue.
pub struct NewOrigin {
    pub lang: Locale,
    pub expected_origin: u32,
    pub expected: u32,
    pub title: ResponseTitle,
}

/// Fait de la traduction `lang` l'original de la réponse (`response.origin_changed`, ADR 0022 point 2), sur les
/// dernières révisions lues de l'original (`expected_origin`) et de cette langue (`expected`) : `Conflict` sinon,
/// `NotUpToDate` si elle n'est pas validée passage par passage, `Source` si c'est déjà l'original. Elle prend une
/// révision de même texte sans source et `title`, écrit dans sa langue, devient le titre de la réponse ; l'ancien
/// original (qui garde son titre comme titre de sa langue) et chaque traduction validée prennent une révision de même
/// texte qui la traduit : ils restent à jour. Les autres gardent leur source et passent « à revoir ». Rien n'est effacé.
pub async fn set_origin(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    change: &NewOrigin,
    now: Timestamp,
) -> Result<(), ResponsesError> {
    let NewOrigin { lang, expected_origin, expected, title } = change;
    let (lang, expected_origin, expected) = (*lang, *expected_origin, *expected);
    let mut tx = conn.begin().await?;
    if lock(&mut tx, editor, id).await? == ResponseState::Archived {
        return Err(ResponsesError::Archived);
    }
    let (origin, main_title): (String, String) =
        sqlx::query_as("SELECT source_lang, title FROM responses WHERE id = $1::uuid")
            .bind(id.as_uuid().to_string())
            .fetch_one(&mut *tx)
            .await?;
    let origin = Locale::parse(&origin).map_err(|_| ResponsesError::Corrupt)?;
    if origin == lang {
        return Err(ResponsesError::Source);
    }
    let revisions: Vec<Revision> =
        latest(&mut tx, &[id.as_uuid().to_string()]).await?.into_iter().map(|(_, r)| r).collect();
    let original = revisions.iter().find(|r| r.lang == origin);
    let chosen = revisions.iter().find(|r| r.lang == lang);
    if original.map(|r| r.revision) != Some(expected_origin) || chosen.map(|r| r.revision) != Some(expected) {
        return Err(ResponsesError::Conflict);
    }
    // Validée passage par passage, texte d'email compris : sinon l'original perdrait un passage ou un texte d'email.
    let Some(original) = original else { return Err(ResponsesError::Conflict) };
    if chosen.is_none_or(|r| !validated_against(original, r)) {
        return Err(ResponsesError::NotUpToDate);
    }
    // Nouvelles révisions : la langue choisie, sans source, puis l'ancien original et chaque traduction validée passage
    // par passage, qui la traduisent ; une traduction seulement « à jour » mais d'un autre découpage passe à revoir.
    let kept: Vec<&Revision> =
        revisions.iter().filter(|r| r.lang != lang && (r.lang == origin || validated_against(original, r))).collect();
    let next = |n: u32| n.checked_add(1).filter(|n| i32::try_from(*n).is_ok()).ok_or(ResponsesError::Conflict);
    let source = i64::from(next(expected)?);
    let cites = |r: &Revision| r.lang != lang;
    let (fr_source, origin_source) = if lang.as_str() == "fr" { (Some(source), None) } else { (None, Some(source)) };
    for revision in chosen.into_iter().chain(kept.iter().copied()) {
        let (fr_source, origin_source) = if cites(revision) { (fr_source, origin_source) } else { (None, None) };
        // Titres (P1-T21f5) : `title`, écrit dans la langue choisie, devient celui de la réponse ; l'ancien original
        // garde le sien comme titre de sa langue ; les autres gardent le leur.
        let title = match revision.lang {
            l if l == lang => None,
            l if l == origin => Some(main_title.clone()),
            _ => revision.title.as_ref().map(|t| t.as_str().to_owned()),
        };
        sqlx::query(
            "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, email_body, email_links,
                                             source_fr_revision, origin_lang, origin_revision, author_id, title,
                                             created_at)
             SELECT response_id, lang, $4, body, body_links, email_body, email_links, $5, $6, $7, $8::uuid, $10,
                    to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
             FROM response_revisions WHERE response_id = $2::uuid AND lang = $3 AND revision = $9",
        )
        .bind(now.as_unix_micros())
        .bind(id.as_uuid().to_string())
        .bind(revision.lang.as_str())
        .bind(i64::from(next(revision.revision)?))
        .bind(fr_source)
        .bind(origin_source.map(|_| lang.as_str()))
        .bind(origin_source)
        .bind(editor.agent().as_uuid().to_string())
        .bind(i64::from(revision.revision))
        .bind(title)
        .execute(&mut *tx)
        .await?;
    }
    let title = title.as_str();
    sqlx::query("UPDATE responses SET source_lang = $2, title = $3 WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .bind(lang.as_str())
        .bind(title)
        .execute(&mut *tx)
        .await?;
    let count = i64::try_from(kept.len()).unwrap_or(i64::MAX);
    audit::append(&mut tx, &entry_with(editor, "response.origin_changed", id, &[("kept", AuditValue::Int(count))])?)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Archive (`response.archived`) ou restaure (`response.restored`) une réponse, sans rien supprimer. Mettre en service une
/// réponse à relire (`response.reviewed`) la marque aussi vérifiée à cet instant. Seul l'import crée une réponse à relire ;
/// restaurée, une réponse importée le redevient : elle a pu être archivée sans jamais avoir été relue.
pub async fn set_state(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    wanted: ResponseState,
    now: Timestamp,
) -> Result<Change, ResponsesError> {
    let mut tx = conn.begin().await?;
    let current = lock(&mut tx, editor, id).await?;
    let action = match (current, wanted) {
        (_, ResponseState::ToReview) => return Err(ResponsesError::Denied),
        (current, wanted) if current == wanted => return Ok(Change::Unchanged),
        (_, ResponseState::Archived) => "response.archived",
        (ResponseState::ToReview, ResponseState::Active) => "response.reviewed",
        (_, ResponseState::Active) => "response.restored",
    };
    sqlx::query(
        "UPDATE responses SET to_review = $5 AND import_key IS NOT NULL,
                archived_at = CASE WHEN $3 THEN 'epoch'::timestamptz + $1 * interval '1 microsecond'
                                   WHEN $5 AND import_key IS NOT NULL THEN archived_at END,
                verified_at = CASE WHEN $4 THEN 'epoch'::timestamptz + $1 * interval '1 microsecond' ELSE verified_at END
         WHERE id = $2::uuid",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string())
    .bind(wanted == ResponseState::Archived)
    .bind(action == "response.reviewed")
    .bind(action == "response.restored")
    .execute(&mut *tx)
    .await?;
    audit::append(&mut tx, &entry(editor, action, id)?).await?;
    tx.commit().await?;
    Ok(Change::Changed)
}

/// Change une colonne d'une réponse non archivée sous son verrou, après contrôle du droit, et l'audite.
async fn update(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    action: (&'static str, &[(&'static str, AuditValue)]),
    query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
) -> Result<(), ResponsesError> {
    let mut tx = conn.begin().await?;
    if lock(&mut tx, editor, id).await? == ResponseState::Archived {
        return Err(ResponsesError::Archived);
    }
    // Aucune ligne modifiée : le nouveau responsable n'est pas un compte actif qui peut tenir une réponse.
    if query.execute(&mut *tx).await?.rows_affected() == 0 {
        return Err(ResponsesError::UnknownAgent);
    }
    audit::append(&mut tx, &entry_with(editor, action.0, id, action.1)?).await?;
    tx.commit().await?;
    Ok(())
}

/// Marque la réponse vérifiée à cet instant (`response.verified`) : son responsable ou un rédacteur.
pub async fn mark_verified(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    now: Timestamp,
) -> Result<(), ResponsesError> {
    let query = sqlx::query(
        "UPDATE responses SET verified_at =
             to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
         WHERE id = $2::uuid",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string());
    update(conn, editor, id, ("response.verified", &[]), query).await
}

/// Transfère la réponse à un autre responsable (`response.owner_changed`) : rédacteur seulement ; le nouveau
/// responsable est un compte actif d'agent, de rédacteur ou d'administrateur (`UnknownAgent` sinon), verrouillé en
/// partage jusqu'au COMMIT comme pour une assignation : une désactivation concurrente attend.
pub async fn set_owner(
    conn: &mut PgConnection,
    kb: &CanEditSharedResponses,
    id: ResponseId,
    owner: AgentId,
) -> Result<(), ResponsesError> {
    let query = sqlx::query(
        "UPDATE responses SET owner_id = $2::uuid WHERE id = $1::uuid AND EXISTS (
           SELECT 1 FROM agents WHERE id = $2::uuid AND disabled_at IS NULL AND role IN ('agent', 'kb_editor', 'admin', 'owner')
           FOR SHARE)",
    )
    .bind(id.as_uuid().to_string())
    .bind(owner.as_uuid().to_string());
    let changes = [("owner", AuditValue::Id(owner.as_uuid()))];
    update(conn, Editor::Kb(kb), id, ("response.owner_changed", &changes), query).await
}

/// Change la portée et les marques « procédure officielle » et « après action » (`response.scope_changed`) : rédacteur seulement.
/// Sans `after_action`, cette dernière ne bouge pas.
pub async fn set_scope(
    conn: &mut PgConnection,
    kb: &CanEditSharedResponses,
    id: ResponseId,
    scope: ResponseScope,
    official: bool,
    after_action: Option<bool>,
) -> Result<(), ResponsesError> {
    write_scope(conn, Editor::Kb(kb), id, (scope, official), after_action).await
}

/// Pose la marque « procédure officielle » sur une réponse publique, comme [`set_scope`] ; « après action » ne bouge pas.
pub(crate) async fn mark_official(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
) -> Result<(), ResponsesError> {
    write_scope(conn, editor, id, (ResponseScope::Public, true), None).await
}

async fn write_scope(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ResponseId,
    (scope, official): (ResponseScope, bool),
    after_action: Option<bool>,
) -> Result<(), ResponsesError> {
    let query = sqlx::query(
        "UPDATE responses SET scope = $2, official = $3, after_action = coalesce($4, after_action) WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(scope.as_str())
    .bind(official)
    .bind(after_action);
    let mut changes = vec![
        ("scope", AuditValue::Code(AuditCode::from_static(scope.as_str())?)),
        ("official", AuditValue::Bool(official)),
    ];
    changes.extend(after_action.map(|after| ("after_action", AuditValue::Bool(after))));
    update(conn, editor, id, ("response.scope_changed", &changes), query).await
}

/// Langue d'origine des nouvelles réponses, réglée pour l'équipe (ADR 0022).
pub async fn team_source_lang(conn: &mut PgConnection) -> Result<Locale, ResponsesError> {
    let code: String =
        sqlx::query_scalar("SELECT responses_source_lang FROM team_settings").fetch_one(&mut *conn).await?;
    Locale::parse(&code).map_err(|_| ResponsesError::Corrupt)
}

/// Change la langue d'origine des nouvelles réponses (`responses.source_lang_changed`) : qui gère les réponses
/// partagées. Les réponses existantes gardent la leur ; la même valeur n'écrit rien.
pub async fn set_team_source_lang(
    conn: &mut PgConnection,
    kb: &CanEditSharedResponses,
    lang: &Locale,
) -> Result<Change, ResponsesError> {
    let mut tx = conn.begin().await?;
    let changed = sqlx::query(
        "UPDATE team_settings SET responses_source_lang = $1 WHERE responses_source_lang IS DISTINCT FROM $1",
    )
    .bind(lang.as_str())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Ok(Change::Unchanged);
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(kb.agent()),
        action: AuditCode::from_static("responses.source_lang_changed")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(Change::Changed)
}

/// Langue proposée à l'insertion quand celle de la demande est inconnue (F-MACRO-3), réglée pour l'équipe.
pub async fn team_unknown_lang(conn: &mut PgConnection) -> Result<Locale, ResponsesError> {
    let code: String =
        sqlx::query_scalar("SELECT responses_unknown_lang FROM team_settings").fetch_one(&mut *conn).await?;
    Locale::parse(&code).map_err(|_| ResponsesError::Corrupt)
}

/// Change cette langue (`responses.unknown_lang_changed`) : qui gère les réponses partagées. La même valeur n'écrit rien.
pub async fn set_team_unknown_lang(
    conn: &mut PgConnection,
    kb: &CanEditSharedResponses,
    lang: &Locale,
) -> Result<Change, ResponsesError> {
    let mut tx = conn.begin().await?;
    let changed = sqlx::query(
        "UPDATE team_settings SET responses_unknown_lang = $1 WHERE responses_unknown_lang IS DISTINCT FROM $1",
    )
    .bind(lang.as_str())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Ok(Change::Unchanged);
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(kb.agent()),
        action: AuditCode::from_static("responses.unknown_lang_changed")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(Change::Changed)
}

/// Ligne de l'écran « Réponses ».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub id: ResponseId,
    pub title: ResponseTitle,
    pub scope: ResponseScope,
    pub official: bool,
    /// « Après action » (P6-T2b3).
    pub after_action: bool,
    pub owner: AgentId,
    pub state: ResponseState,
    /// Langue de l'original (ADR 0022).
    pub source_lang: Locale,
    /// Langues qui ont au moins une révision, par code.
    pub languages: Vec<Locale>,
    /// Traductions dont la dernière révision ne traduit pas le texte en vigueur de l'original (« à revoir », même règle
    /// que `Response::late`), par code.
    pub late: Vec<Locale>,
    /// Titres propres à une langue (P1-T21f5), par code ; une langue absente prend `title`.
    pub titles: Vec<(Locale, ResponseTitle)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub rows: Vec<Summary>,
    /// Plus de `RESPONSE_LIST_MAX` réponses : les suivantes ne sont pas montrées.
    pub truncated: bool,
}

/// id, titre, portée, marques (officielle, après action), responsable, état, langue d'origine, langues.
type SummaryRow = (String, String, String, bool, bool, String, String, String, Vec<String>);

/// Toutes les réponses, actives d'abord, puis à relire, par titre (casse ignorée), au plus `RESPONSE_LIST_MAX`, lues dans un même
/// état de la base ; les traductions à revoir suivent la règle de `Response::late`.
pub async fn list(conn: &mut PgConnection) -> Result<Listed, ResponsesError> {
    listed(conn, None).await
}

/// Comme [`list`], pour les macros : même règle que [`macro_of`].
pub async fn macros(conn: &mut PgConnection, server: &AllowedLinks) -> Result<Listed, ResponsesError> {
    listed(conn, Some(server)).await
}

async fn listed(conn: &mut PgConnection, online: Option<&AllowedLinks>) -> Result<Listed, ResponsesError> {
    let max = i64::try_from(limits::RESPONSE_LIST_MAX).unwrap_or(i64::MAX);
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let rows: Vec<SummaryRow> = sqlx::query_as(
        "SELECT r.id::text, r.title, r.scope, r.official, r.after_action, r.owner_id::text,
                CASE WHEN r.archived_at IS NULL THEN 'active' WHEN r.to_review THEN 'to_review' ELSE 'archived' END, r.source_lang,
                ARRAY(SELECT DISTINCT v.lang FROM response_revisions v WHERE v.response_id = r.id ORDER BY v.lang)
         FROM responses r ORDER BY r.archived_at IS NOT NULL, NOT r.to_review, lower(r.title), r.title, r.id LIMIT $1",
    )
    .bind(max + 1)
    .fetch_all(&mut *tx)
    .await?;
    let truncated = rows.len() > limits::RESPONSE_LIST_MAX;
    let rows: Vec<SummaryRow> = rows.into_iter().take(limits::RESPONSE_LIST_MAX).collect();
    let ids: Vec<String> = rows.iter().map(|row| row.0.clone()).collect();
    let mut revisions = latest(&mut tx, &ids).await?;
    let latest = revisions.clone();
    let cited = match online {
        Some(server) => hold_online(&mut tx, server, &mut revisions).await?,
        None => Vec::new(),
    };
    tx.commit().await?;
    let mut rows: Vec<Summary> =
        rows.into_iter().map(|row| summary(row, &revisions, &latest)).collect::<Result<_, _>>()?;
    for row in &mut rows {
        if cited.contains(&row.id.as_uuid().to_string()) {
            row.state = ResponseState::Active;
        }
    }
    Ok(Listed { rows, truncated })
}

/// Titre des réponses publiques et actives, celles qu'un bloc du bot peut montrer (P5-T7d) ; au plus `RESPONSE_LIST_MAX`, par titre.
pub async fn public_titles(conn: &mut PgConnection) -> Result<Vec<(ResponseId, String)>, ResponsesError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id::text, title FROM responses WHERE scope = 'public' AND archived_at IS NULL
         ORDER BY lower(title), title, id LIMIT $1",
    )
    .bind(i64::try_from(limits::RESPONSE_LIST_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    rows.into_iter().map(|(id, title)| Ok((ResponseId::parse(&id)?, title))).collect()
}

/// `latest` : les dernières révisions, quand `revisions` en retient d'autres ; même règle que [`macro_of`].
fn summary(
    row: SummaryRow,
    revisions: &[(String, Revision)],
    latest: &[(String, Revision)],
) -> Result<Summary, ResponsesError> {
    let (id, title, scope, official, after_action, owner, state, source_lang, languages) = row;
    let origin = Locale::parse(&source_lang).map_err(|_| ResponsesError::Corrupt)?;
    let own: Vec<&Revision> = revisions.iter().filter(|(of, _)| *of == id).map(|(_, r)| r).collect();
    let original = own.iter().find(|r| r.lang == origin).copied();
    let newest = latest.iter().find(|(of, r)| *of == id && r.lang == origin).map(|(_, r)| r);
    let is_late = |r: &&&Revision| late_against(origin, original, r) && late_against(origin, newest, r);
    let late = own.iter().filter(is_late).map(|r| r.lang).collect();
    let titles = own.iter().filter_map(|r| r.title.clone().map(|t| (r.lang, t))).collect();
    let locales = |codes: Vec<String>| {
        codes.iter().map(|l| Locale::parse(l)).collect::<Result<Vec<_>, _>>().map_err(|_| ResponsesError::Corrupt)
    };
    Ok(Summary {
        id: ResponseId::parse(&id)?,
        title: stored_title(&title)?,
        scope: ResponseScope::parse(&scope).map_err(|_| ResponsesError::Corrupt)?,
        official,
        after_action,
        owner: AgentId::parse(&owner)?,
        state: ResponseState::parse(&state)?,
        source_lang: origin,
        languages: locales(languages)?,
        late,
        titles,
    })
}

/// Ce qu'il faut savoir d'une demande pour y insérer une réponse : nom du contact et langue de la demande.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct InsertContext {
    pub contact_name: Option<String>,
    /// Langue de la demande (P1-T13c), code en minuscules ; `None` : inconnue.
    pub language: Option<String>,
    /// Une demande email reçoit le texte d'email d'une réponse ; widget et bot, le texte commun.
    pub email: bool,
}

/// Note que la réponse `id`, dans la langue `lang`, a été insérée dans la demande `number` (F-REPORT-3.2) : événement
/// `ResponseInserted`, identifiant et langue seulement, jamais de texte. La demande ne change pas (ni statut ni version).
/// `false` : rien de noté (demande, langue ou réponse inconnue, réponse archivée que le bot en ligne ne cite pas, ou
/// `limits::RESPONSE_INSERTS_PER_CONVERSATION_MAX` atteint).
pub async fn record_insert(
    conn: &mut PgConnection,
    agent: &CanReply,
    number: ConversationNumber,
    id: ResponseId,
    lang: &Locale,
    now: Timestamp,
) -> Result<bool, ResponsesError> {
    let number = i64::try_from(number.get()).map_err(|_| ResponsesError::Corrupt)?;
    let done = sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id, at)
         SELECT c.id, 'ResponseInserted', jsonb_build_object('response_id', r.id::text, 'language', $3::text), 'agent',
                $4::uuid, 'epoch'::timestamptz + $5 * interval '1 microsecond'
         FROM conversations c, responses r
         WHERE c.number = $1 AND r.id = $2::uuid
           AND (r.archived_at IS NULL OR EXISTS (SELECT 1 FROM bot_live l JOIN bot_versions b ON b.number = l.version
                                                 WHERE strpos(b.texts, r.id::text) > 0))
           AND EXISTS (SELECT 1 FROM response_revisions v WHERE v.response_id = r.id AND v.lang = $3)
           AND (SELECT count(*) FROM conversation_events e
                WHERE e.conversation_id = c.id AND e.type = 'ResponseInserted') < $6",
    )
    .bind(number)
    .bind(id.as_uuid().to_string())
    .bind(lang.as_str())
    .bind(agent.agent().to_string())
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::RESPONSE_INSERTS_PER_CONVERSATION_MAX))
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// `None` : aucune demande de ce numéro.
pub async fn insert_context(
    conn: &mut PgConnection,
    number: ConversationNumber,
) -> Result<Option<InsertContext>, ResponsesError> {
    let number = i64::try_from(number.get()).map_err(|_| ResponsesError::Corrupt)?;
    Ok(sqlx::query_as(
        "SELECT ct.display_name AS contact_name, c.language, c.channel = 'email' AS email
         FROM conversations c JOIN contacts ct ON ct.id = c.contact_id WHERE c.number = $1",
    )
    .bind(number)
    .fetch_optional(conn)
    .await?)
}
