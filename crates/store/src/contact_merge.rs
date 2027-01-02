//! Fusion de deux fiches contact (P1-T16b, SPEC F-CONTACT-3, D2). La fiche de la demande ouverte est gardée ; l'autre y est
//! rangée (`contacts.merged_into`) : ses adresses et ses demandes passent à la première, elle reste l'auteur de ses anciens
//! messages. Chaque demande garde l'adresse où l'on répondait (`conversations.reply_email`). Définitif, avec une ligne
//! d'audit sans donnée personnelle. Une fiche sans adresse à elle (formulaire jamais confirmé, expéditeur que DMARC contredit) ne se fusionne
//! jamais : n'importe qui a pu l'ouvrir au nom d'un autre.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::CanMergeContacts;
use domain::rights::Right;
use domain::{ContactId, ConversationNumber, EmailAddress, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::agents::still_allowed;
use crate::audit;
use crate::conversation::RepoError;

#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error("aucune fiche pour cette adresse ou cette demande")]
    NotFound,
    #[error("les deux demandes sont déjà de la même fiche")]
    Same,
    #[error("fiche effacée, ou en cours d'effacement")]
    Erased,
    /// Adresse tapée dans le formulaire, ou annoncée par un email que DMARC contredit : peut-être une autre personne.
    #[error("adresse non confirmée")]
    Unconfirmed,
    /// Plus de `CONTACT_MERGE_MAX_CONVERSATIONS` demandes ou de `CONTACT_MERGE_MAX_ADDRESSES` adresses à elles deux.
    #[error("fiches trop grandes")]
    TooLarge,
    /// Une des fiches a changé depuis la page (autre personne, déjà rangée, adresse en plus ou en moins).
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
    Audit(#[from] audit::AuditStoreError),
}

impl From<sqlx::Error> for MergeError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        match error.as_database_error().and_then(|e| e.code()).as_deref() {
            Some(code) if code == "55P03" || code.starts_with("40") => Self::Busy,
            _ => Self::Store(error.into()),
        }
    }
}

/// Comment l'agent désigne une fiche.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    Request(ConversationNumber),
    Email(EmailAddress),
}

/// Une fiche, telle que l'écran la montre avant la fusion. Textes tels qu'en base, à neutraliser à l'affichage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub contact: ContactId,
    pub name: Option<String>,
    /// De la plus ancienne à la plus récente.
    pub addresses: Vec<String>,
    pub conversations: i64,
    /// Sa dernière demande : numéro et objet.
    pub last: Option<(i64, String)>,
}

/// La fiche désignée, si elle peut entrer dans une fusion. Lecture seule : `merge` relit tout sous verrou.
pub async fn card(conn: &mut PgConnection, _cap: &CanMergeContacts, wanted: &Wanted) -> Result<Card, MergeError> {
    let id: Option<String> = match wanted {
        Wanted::Request(number) => {
            let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
            sqlx::query_scalar("SELECT contact_id::text FROM conversations WHERE number = $1").bind(number)
        }
        Wanted::Email(email) => {
            sqlx::query_scalar("SELECT contact_id::text FROM contact_emails WHERE email = $1::citext")
                .bind(email.as_str())
        }
    }
    .fetch_optional(&mut *conn)
    .await?;
    let contact = ContactId::parse(&id.ok_or(MergeError::NotFound)?).map_err(|_| RepoError::Corrupt)?;
    read(conn, contact).await
}

async fn read(conn: &mut PgConnection, contact: ContactId) -> Result<Card, MergeError> {
    type Row = (Option<String>, bool, bool, bool, Vec<String>, i64, Option<(i64, String)>);
    let row: Option<Row> = sqlx::query_as(
        "SELECT k.display_name,
                k.erased_at IS NOT NULL OR EXISTS (SELECT 1 FROM erasure_followups f WHERE f.contact_id = k.id),
                k.unverified_email IS NOT NULL OR NOT EXISTS (SELECT 1 FROM contact_emails e WHERE e.contact_id = k.id),
                k.merged_into IS NOT NULL,
                ARRAY(SELECT e.email::text FROM contact_emails e WHERE e.contact_id = k.id ORDER BY e.created_at, e.email),
                (SELECT count(*) FROM conversations c WHERE c.contact_id = k.id),
                (SELECT ROW(c.number, c.subject) FROM conversations c WHERE c.contact_id = k.id ORDER BY c.number DESC LIMIT 1)
         FROM contacts k WHERE k.id = $1::uuid",
    )
    .bind(contact.to_string())
    .fetch_optional(conn)
    .await?;
    let (name, erased, unconfirmed, merged, addresses, conversations, last) = row.ok_or(MergeError::NotFound)?;
    if erased {
        return Err(MergeError::Erased);
    }
    if merged {
        return Err(MergeError::Stale);
    }
    if unconfirmed {
        return Err(MergeError::Unconfirmed);
    }
    Ok(Card { contact, name, addresses, conversations, last })
}

/// Les deux fiches peuvent n'en faire qu'une : différentes, et dans les limites d'une seule transaction.
pub fn check(kept: &Card, other: &Card) -> Result<(), MergeError> {
    if kept.contact == other.contact {
        return Err(MergeError::Same);
    }
    let conversations = kept.conversations.saturating_add(other.conversations);
    let addresses = kept.addresses.len().saturating_add(other.addresses.len());
    if conversations > i64::from(limits::CONTACT_MERGE_MAX_CONVERSATIONS)
        || addresses > limits::CONTACT_MERGE_MAX_ADDRESSES
    {
        return Err(MergeError::TooLarge);
    }
    Ok(())
}

/// Range `other` dans `kept`, deux fiches telles que la page les a montrées : identifiant et nombre d'adresses (une fusion
/// faite entre-temps en ajoute). Rend le nombre de demandes qui changent de fiche.
pub async fn merge(
    conn: &mut PgConnection,
    cap: &CanMergeContacts,
    kept: (ContactId, usize),
    other: (ContactId, usize),
    now: Timestamp,
) -> Result<u64, MergeError> {
    let (into, from) = (kept.0.to_string(), other.0.to_string());
    let mut tx = conn.begin().await?;
    still_allowed(&mut tx, cap.agent(), Right::HandleConversations, now).await.map_err(|error| match error {
        RepoError::Denied => MergeError::Denied,
        error if error.is_contention() => MergeError::Busy,
        error => error.into(),
    })?;
    // Même ordre que l'effacement et que la réception : les demandes, puis les fiches.
    for lock in [
        "SELECT 1 FROM conversations WHERE contact_id = ANY ($1::uuid[]) ORDER BY id FOR UPDATE",
        "SELECT 1 FROM contacts WHERE id = ANY ($1::uuid[]) ORDER BY id FOR UPDATE",
    ] {
        sqlx::query(lock).bind([&into, &from].as_slice()).execute(&mut *tx).await?;
    }
    let (kept_card, other_card) = (read(&mut tx, kept.0).await?, read(&mut tx, other.0).await?);
    if (kept_card.addresses.len(), other_card.addresses.len()) != (kept.1, other.1) {
        return Err(MergeError::Stale);
    }
    check(&kept_card, &other_card)?;
    // Avant de réunir les adresses : chaque demande des deux fiches retient celle à laquelle on répondait (la confirmée
    // l'emporte toujours), aussi quand la retenue est en échec et qu'une autre servait. Toutes en échec, rien ne change : la
    // réponse partira à une adresse de l'autre fiche, que la page montre.
    sqlx::query(
        "UPDATE conversations c SET reply_email = used.email
         FROM conversations o CROSS JOIN LATERAL (
                SELECT ce.email FROM contact_emails ce WHERE ce.contact_id = o.contact_id AND ce.status <> 'bouncing'
                ORDER BY ce.email = o.confirmed_email DESC NULLS LAST, ce.email = o.reply_email DESC NULLS LAST, ce.created_at,
                         ce.email LIMIT 1) AS used
         WHERE o.id = c.id AND c.contact_id = ANY ($1::uuid[]) AND c.reply_email IS DISTINCT FROM used.email",
    )
    .bind([&into, &from].as_slice())
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE contact_emails SET contact_id = $2::uuid WHERE contact_id = $1::uuid")
        .bind(&from)
        .bind(&into)
        .execute(&mut *tx)
        .await?;
    let moved: Vec<String> = sqlx::query_scalar(
        "UPDATE conversations SET contact_id = $2::uuid WHERE contact_id = $1::uuid RETURNING id::text",
    )
    .bind(&from)
    .bind(&into)
    .fetch_all(&mut *tx)
    .await?;
    // La fiche gardée complète ce qui lui manque ; les notes des deux y sont réunies, et n'existent plus ailleurs.
    sqlx::query(
        "UPDATE contacts k SET display_name = coalesce(nullif(btrim(k.display_name), ''), o.display_name),
                locale = coalesce(k.locale, o.locale), mosque_ref = coalesce(k.mosque_ref, o.mosque_ref),
                notes = nullif(concat_ws(E'\\n', k.notes, o.notes), '')
         FROM contacts o WHERE k.id = $2::uuid AND o.id = $1::uuid",
    )
    .bind(&from)
    .bind(&into)
    .execute(&mut *tx)
    .await?;
    // Les fiches déjà rangées dans `other` visent `kept` : un seul saut à suivre.
    sqlx::query(
        "UPDATE contacts SET merged_into = $2::uuid, notes = NULL WHERE id = $1::uuid OR merged_into = $1::uuid",
    )
    .bind(&from)
    .bind(&into)
    .execute(&mut *tx)
    .await?;
    audit::append(&mut tx, &entry(cap, kept.0, other.0)?).await?;
    // Les pages ouvertes sur une demande de l'une ou de l'autre se relisent.
    sqlx::query("SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE contact_id = $1::uuid")
        .bind(&into)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    u64::try_from(moved.len()).map_err(|_| RepoError::Corrupt.into())
}

/// Qui a rangé quelle fiche dans quelle autre : des identifiants seulement.
fn entry(cap: &CanMergeContacts, kept: ContactId, other: ContactId) -> Result<AuditEntry, RepoError> {
    let code = |text| AuditCode::from_static(text).map_err(|_| RepoError::Corrupt);
    let mut details = AuditDetails::default();
    details.insert(code("into")?, AuditValue::Id(kept.as_uuid())).map_err(|_| RepoError::Corrupt)?;
    Ok(AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: code("contact.merged")?,
        target: Some(AuditTarget::new("contact", other.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details,
    })
}
