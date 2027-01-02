//! Fiche contact corrigée par un agent (P1-T16d, SPEC F-CONTACT-1, D2) : nom, langue, mosquée liée, notes. Les adresses n'y
//! changent pas : elles viennent des emails de la personne, ou d'une fusion (`contact_merge`). Audit sans donnée personnelle.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::CanEditContact;
use domain::contact_card::{CardEdit, ContactNotes, Field, MosqueRef};
use domain::display_name::DisplayName;
use domain::rights::Right;
use domain::{ContactId, ConversationNumber, Locale, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::agents::still_allowed;
use crate::audit;
use crate::conversation::RepoError;

#[derive(Debug, thiserror::Error)]
pub enum CardError {
    #[error("demande inconnue, ou fiche effacée ou en cours d'effacement")]
    Gone,
    /// Un collègue l'a corrigée, ou la demande a changé de fiche.
    #[error("fiche changée depuis l'affichage")]
    Stale,
    #[error("fiche occupée")]
    Busy,
    /// Compte désactivé ou droit de traiter les demandes retiré depuis l'ouverture de la page.
    #[error("droit perdu")]
    Denied,
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(audit::AuditStoreError),
}

impl From<sqlx::Error> for CardError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        if conflict(error.as_database_error().and_then(|e| e.code()).as_deref()) {
            Self::Busy
        } else {
            Self::Store(error.into())
        }
    }
}

impl From<audit::AuditStoreError> for CardError {
    fn from(error: audit::AuditStoreError) -> Self {
        match &error {
            audit::AuditStoreError::Database { sqlstate } if conflict(sqlstate.as_deref()) => Self::Busy,
            _ => Self::Audit(error),
        }
    }
}

/// Fiche ou journal tenus par une fusion, un effacement : attente bornée, ou blocage mutuel ; rien n'est écrit.
fn conflict(sqlstate: Option<&str>) -> bool {
    sqlstate.is_some_and(|code| code == "55P03" || code.starts_with("40"))
}

/// La fiche d'une demande, textes tels qu'en base (un nom peut venir d'un email) : à neutraliser à l'affichage.
#[derive(Clone, PartialEq, Eq)]
pub struct ContactCard {
    pub contact: ContactId,
    /// Empreinte de ce qui se modifie : une page périmée est refusée.
    pub revision: String,
    pub name: Option<String>,
    pub language: Option<String>,
    pub mosque: Option<String>,
    pub notes: Option<String>,
    former_names: Vec<String>,
}

/// La fiche de la demande `number`.
pub async fn read(
    conn: &mut PgConnection,
    _cap: &CanEditContact,
    number: ConversationNumber,
) -> Result<ContactCard, CardError> {
    type Row = (String, String, Option<String>, Option<String>, Option<String>, Option<String>, Vec<String>);
    let row: Option<Row> = sqlx::query_as(
        "SELECT k.id::text, encode(sha256(convert_to(
                  jsonb_build_array(k.display_name, k.locale, k.mosque_ref, k.notes)::text, 'UTF8')), 'hex'),
                k.display_name, k.locale, k.mosque_ref, k.notes, k.former_names
         FROM conversations c JOIN contacts k ON k.id = c.contact_id
         WHERE c.number = $1 AND k.erased_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM erasure_followups f WHERE f.contact_id = k.id)",
    )
    .bind(i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?)
    .fetch_optional(conn)
    .await?;
    let (id, revision, name, language, mosque, notes, former_names) = row.ok_or(CardError::Gone)?;
    let contact = ContactId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    Ok(ContactCard { contact, revision, name, language, mosque, notes, former_names })
}

/// Écrit la fiche que la page a montrée (`seen` : son identifiant et sa révision). `false` : rien n'a changé.
pub async fn edit(
    conn: &mut PgConnection,
    cap: &CanEditContact,
    number: ConversationNumber,
    seen: (ContactId, &str),
    edit: &CardEdit,
    at: Timestamp,
) -> Result<bool, CardError> {
    let mut tx = conn.begin().await?;
    still_allowed(&mut tx, cap.agent(), Right::HandleConversations, at).await.map_err(|error| match error {
        RepoError::Denied => CardError::Denied,
        error if error.is_contention() => CardError::Busy,
        error => error.into(),
    })?;
    // Une fusion, un effacement ou un autre agent tient la fiche : relue ensuite, elle dit ce qu'il a laissé.
    let id = seen.0.to_string();
    sqlx::query("SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE").bind(&id).execute(&mut *tx).await?;
    let now = read(&mut tx, cap, number).await?;
    if (now.contact, now.revision.as_str()) != seen {
        return Err(CardError::Stale);
    }
    let name = written(&edit.name, now.name.as_deref(), DisplayName::as_str);
    let language = written(&edit.language, now.language.as_deref(), Locale::as_str);
    let mosque = written(&edit.mosque, now.mosque.as_deref(), MosqueRef::as_str);
    let notes = written(&edit.notes, now.notes.as_deref(), ContactNotes::as_str);
    let changed = [
        ("name", name != now.name.as_deref()),
        ("language", language != now.language.as_deref()),
        ("mosque", mosque != now.mosque.as_deref()),
        ("notes", notes != now.notes.as_deref()),
    ];
    if !changed.iter().any(|(_, changed)| *changed) {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE contacts SET display_name = $2, locale = $3, mosque_ref = $4, notes = $5, former_names = $6 WHERE id = $1::uuid",
    )
    .bind(&id)
    .bind(name)
    .bind(language)
    .bind(mosque)
    .bind(notes)
    .bind(former_names(&now, name))
    .execute(&mut *tx)
    .await?;
    audit::append(&mut tx, &entry(cap, seen.0, changed)?).await?;
    // Les pages ouvertes sur ses demandes les plus récentes se relisent.
    sqlx::query(
        "SELECT pg_notify('conv_changed', c.id::text)
         FROM (SELECT id FROM conversations WHERE contact_id = $1::uuid ORDER BY number DESC LIMIT $2) c",
    )
    .bind(&id)
    .bind(i64::from(limits::CONTACT_MERGE_MAX_CONVERSATIONS))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Ce que la base gardera d'un champ.
fn written<'a, T>(field: &'a Field<T>, now: Option<&'a str>, text: fn(&T) -> &str) -> Option<&'a str> {
    match field {
        Field::Keep => now,
        Field::Clear => None,
        Field::Set(value) => Some(text(value)),
    }
}

/// Les noms d'avant, avec celui que `name` remplace, le plus récent en dernier.
fn former_names(now: &ContactCard, name: Option<&str>) -> Vec<String> {
    let mut names = now.former_names.clone();
    if let Some(old) = now.name.as_ref().filter(|old| !old.trim().is_empty() && name != Some(old.as_str())) {
        names.retain(|known| known != old);
        names.push(old.clone());
    }
    let extra = names.len().saturating_sub(limits::CONTACT_FORMER_NAMES_MAX);
    names.split_off(extra)
}

/// Qui a corrigé quelle fiche, et quels champs : jamais leur contenu.
fn entry(
    cap: &CanEditContact,
    contact: ContactId,
    changed: [(&'static str, bool); 4],
) -> Result<AuditEntry, RepoError> {
    let code = |text| AuditCode::from_static(text).map_err(|_| RepoError::Corrupt);
    let mut details = AuditDetails::default();
    for (field, _) in changed.into_iter().filter(|(_, changed)| *changed) {
        details.insert(code(field)?, AuditValue::Bool(true)).map_err(|_| RepoError::Corrupt)?;
    }
    Ok(AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: code("contact.edited")?,
        target: Some(AuditTarget::new("contact", contact.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details,
    })
}
