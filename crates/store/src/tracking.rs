//! Page de suivi d'une demande du formulaire (P3-T3, SPEC F-WIDGET-4b et 5) : le jeton reçu par email ouvre cette demande
//! seule. Lire ne change rien, car les antivirus de messagerie ouvrent les liens tout seuls ; `confirm` rattache le contact
//! provisoire à la fiche de l'adresse. Un lien vaut jusqu'à `TRACKING_TOKEN_VALIDITY` après la dernière activité publique.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::tracking::TrackingToken;
use domain::{ConversationId, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::conversation::{RepoError, notify};

/// Ce que la page montre à la personne qui tient le lien.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracked {
    pub number: u64,
    /// L'adresse a déjà été confirmée par ce lien.
    pub confirmed: bool,
    /// Du plus ancien au plus récent ; les `TRACKING_MESSAGES_MAX` derniers.
    pub messages: Vec<TrackedMessage>,
}

/// Un échange public. Ni nom d'agent, ni note interne, ni réponse pas encore partie, ni email d'une autre personne.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TrackedMessage {
    /// Réponse de l'équipe ; sinon, message de la personne.
    pub ours: bool,
    pub body: String,
    /// `AAAA-MM-JJ HH:MM`, UTC.
    pub at: String,
}

#[derive(sqlx::FromRow)]
struct Found {
    id: String,
    #[sqlx(try_from = "i64")]
    number: u64,
    contact: String,
    typed: Option<String>,
    confirmed: bool,
}

/// La demande de ce lien, s'il vaut encore : ni révoqué, ni échu, et sa demande n'est pas en spam.
async fn find(conn: &mut PgConnection, token: &TrackingToken, now: Timestamp) -> Result<Option<Found>, RepoError> {
    Ok(sqlx::query_as(
        "SELECT c.id::text AS id, c.number, k.id::text AS contact, k.unverified_email::text AS typed,
                c.confirmed_email IS NOT NULL AS confirmed
         FROM tracking_tokens t JOIN conversations c ON c.id = t.conversation_id JOIN contacts k ON k.id = c.contact_id
         WHERE t.token_hash = $1 AND t.revoked_at IS NULL AND c.status <> 'spam' AND k.erased_at IS NULL
           AND greatest(t.expires_at, (SELECT max(m.created_at) FROM messages m WHERE m.conversation_id = c.id
                                         AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery = 'sent')))
                                      + $3::bigint * interval '1 second')
               > 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'",
    )
    .bind(&Sha256::digest(token.as_bytes())[..])
    .bind(now.as_unix_micros())
    .bind(validity()?)
    .fetch_optional(conn)
    .await?)
}

pub(crate) fn validity() -> Result<i64, RepoError> {
    i64::try_from(limits::TRACKING_TOKEN_VALIDITY.as_secs()).map_err(|_| RepoError::Corrupt)
}

/// La demande suivie, lue sans rien écrire. `None` : lien inconnu, révoqué ou échu, sans dire lequel.
pub async fn read(pool: &PgPool, token: &TrackingToken, now: Timestamp) -> Result<Option<Tracked>, RepoError> {
    let mut conn = pool.acquire().await?;
    let Some(found) = find(&mut conn, token, now).await? else { return Ok(None) };
    // Un email reçu d'une autre personne dans la même demande n'est pas montré : le lien n'appartient qu'à la première.
    let messages = sqlx::query_as(
        "SELECT ours, body, at FROM (
           SELECT m.kind = 'public_reply' AS ours,
                  CASE WHEN m.body_new_text ~ '[^[:space:]]' THEN m.body_new_text ELSE m.body_text END AS body,
                  to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at, m.created_at, m.id
           FROM messages m
           WHERE m.conversation_id = $1::uuid
             AND ((m.kind = 'inbound' AND m.author_contact_id = $2::uuid)
                  OR (m.kind = 'public_reply' AND m.delivery = 'sent'))
           ORDER BY m.created_at DESC, m.id DESC LIMIT $3) last
         ORDER BY created_at, id",
    )
    .bind(&found.id)
    .bind(&found.contact)
    .bind(i64::from(limits::TRACKING_MESSAGES_MAX))
    .fetch_all(&mut *conn)
    .await?;
    Ok(Some(Tracked { number: found.number, confirmed: found.confirmed, messages }))
}

/// « C'est bien ma demande » : seul le titulaire de l'adresse a reçu le lien. Dans une transaction, le contact provisoire
/// rejoint la fiche qui porte l'adresse, ou devient cette fiche. `false` : le lien ne vaut plus. Recommencer ne change rien.
pub async fn confirm(pool: &PgPool, token: &TrackingToken, now: Timestamp) -> Result<bool, RepoError> {
    let mut tx = pool.begin().await?;
    let Some(seen) = find(&mut tx, token, now).await? else { return Ok(false) };
    // Même verrou que l'ouverture d'une fiche par un email (`ingest`) : une adresse n'a jamais deux fiches.
    if let Some(typed) = &seen.typed {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(typed).execute(&mut *tx).await?;
    }
    sqlx::query("SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE").bind(&seen.contact).execute(&mut *tx).await?;
    // Relue sous le verrou : un double clic, ou un effacement, a pu passer avant.
    let Some(found) = find(&mut tx, token, now).await? else { return Ok(false) };
    if found.confirmed {
        return Ok(true);
    }
    let Some(typed) = found.typed else { return Ok(false) };
    sqlx::query("INSERT INTO contact_emails (email, contact_id) VALUES ($1::citext, $2::uuid) ON CONFLICT DO NOTHING")
        .bind(&typed)
        .bind(&found.contact)
        .execute(&mut *tx)
        .await?;
    let card: String =
        sqlx::query_scalar("SELECT contact_id::text FROM contact_emails WHERE email = $1::citext FOR SHARE")
            .bind(&typed)
            .fetch_one(&mut *tx)
            .await?;
    if card != found.contact {
        sqlx::query("UPDATE messages SET author_contact_id = $2::uuid WHERE author_contact_id = $1::uuid")
            .bind(&found.contact)
            .bind(&card)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "UPDATE conversations SET contact_id = $2::uuid,
                confirmed_email = CASE WHEN id = $3::uuid THEN $4::citext ELSE confirmed_email END
         WHERE contact_id = $1::uuid",
    )
    .bind(&found.contact)
    .bind(&card)
    .bind(&found.id)
    .bind(&typed)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE contacts SET unverified_email = NULL, merged_into = nullif($2::uuid, id) WHERE id = $1::uuid")
        .bind(&found.contact)
        .bind(&card)
        .execute(&mut *tx)
        .await?;
    let conversation = ConversationId::parse(&found.id).map_err(|_| RepoError::Corrupt)?;
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static("tracking.confirmed").map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("conversation", conversation.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::default(),
    };
    crate::audit::append(&mut tx, &entry).await?;
    notify(&mut tx, &found.id).await?;
    tx.commit().await?;
    Ok(true)
}
