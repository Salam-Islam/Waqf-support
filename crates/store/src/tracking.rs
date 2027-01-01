//! Page de suivi d'une demande du formulaire (P3-T3, SPEC F-WIDGET-4b et 5) : le jeton reçu par email ouvre cette demande
//! seule. Lire ne change rien, car les antivirus de messagerie ouvrent les liens tout seuls ; `confirm` rattache le contact
//! provisoire à la fiche de l'adresse. Un lien vaut jusqu'à `TRACKING_TOKEN_VALIDITY` après la dernière activité publique.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::contact_form::ContactMessage;
use domain::conversation::DomainError;
use domain::language::detect;
use domain::tracking::TrackingToken;
use domain::{ConversationId, Locale, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::conversation::{Change, RepoError, notify, read as read_conversation, write_change};

/// Ce que la page montre à la personne qui tient le lien.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracked {
    pub number: u64,
    /// L'adresse a déjà été confirmée par ce lien.
    pub confirmed: bool,
    /// Demande fermée : on n'y écrit plus.
    pub closed: bool,
    /// Résolue par l'équipe, pas encore close : un message la rouvre.
    pub resolved: bool,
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
    closed: bool,
    resolved: bool,
}

/// La demande de ce lien, s'il vaut encore : ni révoqué, ni échu, ni sa demande en spam, ni sa fiche effacée ou
/// sur le point de l'être.
async fn find(conn: &mut PgConnection, token: &TrackingToken, now: Timestamp) -> Result<Option<Found>, RepoError> {
    Ok(sqlx::query_as(
        "SELECT c.id::text AS id, c.number, k.id::text AS contact, k.unverified_email::text AS typed,
                c.confirmed_email IS NOT NULL AS confirmed, c.status = 'closed' AS closed,
                c.status = 'resolved' AS resolved
         FROM tracking_tokens t JOIN conversations c ON c.id = t.conversation_id JOIN contacts k ON k.id = c.contact_id
         WHERE t.token_hash = $1 AND t.revoked_at IS NULL AND c.status <> 'spam' AND k.erased_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM erasure_followups f WHERE f.contact_id = k.id)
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
    // Un email reçu d'une autre personne dans la même demande n'est pas montré : le lien n'appartient qu'à la première. Le
    // message du formulaire garde pour auteur la fiche provisoire ; un email de l'adresse tapée porte celle de l'adresse.
    let messages = sqlx::query_as(
        "SELECT ours, body, at FROM (
           SELECT m.kind = 'public_reply' AS ours,
                  CASE WHEN m.body_new_text ~ '[^[:space:]]' THEN m.body_new_text ELSE m.body_text END AS body,
                  to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at, m.created_at, m.id
           FROM messages m LEFT JOIN contacts k ON k.id = m.author_contact_id
                LEFT JOIN email_meta e ON e.message_id_pk = m.id
           WHERE m.conversation_id = $1::uuid
             AND ((m.kind = 'inbound' AND (k.id = $2::uuid OR k.merged_into = $2::uuid
                                           OR (e.from_address = $4::citext AND NOT e.attached_unverified)))
                  OR (m.kind = 'public_reply' AND m.delivery = 'sent'))
           ORDER BY m.created_at DESC, m.id DESC LIMIT $3) last
         ORDER BY created_at, id",
    )
    .bind(&found.id)
    .bind(&found.contact)
    .bind(i64::from(limits::TRACKING_MESSAGES_MAX))
    .bind(&found.typed)
    .fetch_all(&mut *conn)
    .await?;
    Ok(Some(Tracked {
        number: found.number,
        confirmed: found.confirmed,
        closed: found.closed,
        resolved: found.resolved,
        messages,
    }))
}

/// « C'est bien ma demande » : seul le titulaire de l'adresse a reçu le lien. Dans une transaction, la demande passe du
/// contact provisoire à la fiche qui porte l'adresse, ou la fiche provisoire devient cette fiche ; l'auteur d'un message
/// ne change jamais. `false` : le lien ne vaut plus. Recommencer ne change rien.
///
/// Verrous dans l'ordre des autres écritures (0091) : l'adresse (`ingest`), les demandes, la fiche de l'adresse, puis la
/// provisoire (un effacement tient la première quand il note la seconde).
pub async fn confirm(pool: &PgPool, token: &TrackingToken, now: Timestamp) -> Result<bool, RepoError> {
    let mut tx = pool.begin().await?;
    let Some(seen) = find(&mut tx, token, now).await? else { return Ok(false) };
    let Some(typed) = seen.typed else { return Ok(seen.confirmed) };
    let contact = &seen.contact;
    for (lock, of) in [
        ("SELECT pg_advisory_xact_lock(hashtextextended(lower($1), 0))", &typed),
        ("SELECT 1 FROM conversations WHERE contact_id = $1::uuid ORDER BY id FOR UPDATE", contact),
        (
            "SELECT 1 FROM contacts WHERE id = (SELECT contact_id FROM contact_emails WHERE email = $1::citext) FOR UPDATE",
            &typed,
        ),
        ("SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE", contact),
    ] {
        sqlx::query(lock).bind(of).execute(&mut *tx).await?;
    }
    // Relue sous les verrous : un double clic, ou un effacement, a pu passer avant.
    let Some(found) = find(&mut tx, token, now).await? else { return Ok(false) };
    if found.confirmed {
        return Ok(true);
    }
    // Le lien vient d'être reçu : une adresse notée « rebondit » sert de nouveau.
    let card: String = sqlx::query_scalar(
        "INSERT INTO contact_emails (email, contact_id) VALUES ($1::citext, $2::uuid)
         ON CONFLICT (email) DO UPDATE SET
                status = CASE WHEN contact_emails.status <> 'bouncing' THEN contact_emails.status
                              WHEN contact_emails.bounced_was_verified THEN 'verified' ELSE 'unverified' END,
                bounced_at = NULL, bounced_was_verified = false
         RETURNING contact_id::text",
    )
    .bind(&typed)
    .bind(&found.contact)
    .fetch_one(&mut *tx)
    .await?;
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
    // Ce que l'équipe a écrit sur la fiche provisoire (P1-T16d) suit la demande, sans rien remplacer ; le formulaire ne donne
    // pas de nom, celui-ci est donc aussi de l'équipe. Les notes ne restent pas en double sur la fiche rangée.
    sqlx::query(
        "UPDATE contacts k SET display_name = coalesce(nullif(btrim(k.display_name), ''), o.display_name),
                locale = coalesce(k.locale, o.locale), mosque_ref = coalesce(k.mosque_ref, o.mosque_ref),
                notes = nullif(concat_ws(E'\\n', k.notes, o.notes), '')
         FROM contacts o WHERE k.id = $2::uuid AND o.id = $1::uuid AND k.id <> o.id",
    )
    .bind(&found.contact)
    .bind(&card)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE contacts SET unverified_email = NULL, merged_into = nullif($2::uuid, id),
                notes = CASE WHEN id = $2::uuid THEN notes END WHERE id = $1::uuid",
    )
    .bind(&found.contact)
    .bind(&card)
    .execute(&mut *tx)
    .await?;
    crate::audit::append(&mut tx, &entry("tracking.confirmed", &found.id)?).await?;
    notify(&mut tx, &found.id).await?;
    tx.commit().await?;
    Ok(true)
}

fn entry(action: &'static str, conversation: &str) -> Result<AuditEntry, RepoError> {
    let conversation = ConversationId::parse(conversation).map_err(|_| RepoError::Corrupt)?;
    Ok(AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static(action).map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("conversation", conversation.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::default(),
    })
}

/// La demande de ce lien, verrouillée puis relue : une fermeture, un effacement ou un autre clic a pu passer entre-temps.
async fn find_locked(tx: &mut PgConnection, token: &TrackingToken, now: Timestamp) -> Result<Option<Found>, RepoError> {
    let Some(seen) = find(tx, token, now).await? else { return Ok(None) };
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE").bind(&seen.id).execute(&mut *tx).await?;
    find(tx, token, now).await
}

/// Issue d'un message écrit depuis la page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Replied {
    /// Écrit, ou déjà écrit il y a moins de `TRACKING_REPEAT_WINDOW`.
    Received,
    /// L'adresse doit d'abord être confirmée.
    Unconfirmed,
    /// Demande fermée : rien ne s'y ajoute.
    Closed,
    /// `TRACKING_REPLIES_PER_HOUR` atteint.
    TooMany,
    /// Le lien ne vaut plus.
    Gone,
}

/// Ajoute à la demande un message de la personne, au nom de la fiche de son adresse, comme le ferait un email reçu d'elle.
pub async fn reply(
    pool: &PgPool,
    token: &TrackingToken,
    message: &ContactMessage,
    now: Timestamp,
) -> Result<Replied, RepoError> {
    let mut tx = pool.begin().await?;
    let Some(found) = find_locked(&mut tx, token, now).await? else { return Ok(Replied::Gone) };
    if !found.confirmed {
        return Ok(Replied::Unconfirmed);
    }
    if found.closed {
        return Ok(Replied::Closed);
    }
    let since = |window| now.checked_sub(window).map(|t: Timestamp| t.as_unix_micros()).map_err(|_| RepoError::Corrupt);
    // Doublon : le même texte, écrit ici, est encore le dernier échange (après une réponse, « Oui » est un nouveau message).
    // Limite : les messages de la page, sans ligne `email_meta`, moins celui du formulaire, le premier de la demande.
    let (repeated, written): (bool, i64) = sqlx::query_as(
        "SELECT coalesce(bool_or(m.body_text = $2 AND m.created_at > 'epoch'::timestamptz + $3::bigint * interval '1 microsecond'
                                 AND m.id = (SELECT l.id FROM messages l WHERE l.conversation_id = $1::uuid
                                               AND l.kind IN ('inbound', 'public_reply')
                                             ORDER BY l.created_at DESC, l.id DESC LIMIT 1)), false),
                count(*) FILTER (WHERE m.id <> (SELECT f.id FROM messages f WHERE f.conversation_id = $1::uuid
                                                ORDER BY f.created_at, f.id LIMIT 1))
         FROM messages m
         WHERE m.conversation_id = $1::uuid AND m.kind = 'inbound'
           AND m.created_at > 'epoch'::timestamptz + $4::bigint * interval '1 microsecond'
           AND NOT EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id)",
    )
    .bind(&found.id)
    .bind(message.as_str())
    .bind(since(limits::TRACKING_REPEAT_WINDOW)?)
    .bind(since(std::time::Duration::from_hours(1))?)
    .fetch_one(&mut *tx)
    .await?;
    if repeated {
        return Ok(Replied::Received);
    }
    if written >= i64::from(limits::TRACKING_REPLIES_PER_HOUR) {
        return Ok(Replied::TooMany);
    }
    let current = read_conversation(&mut tx, &found.id).await?.ok_or(RepoError::NotFound)?;
    let version = current.version();
    let decided = token.receive(current, now)?;
    write_change(&mut tx, Change { decided: &decided, now, outbox: &[], audit: None }, AuditActor::System, version)
        .await?;
    let language = detect("", message.as_str(), None);
    if let Some(spoken) = language {
        let current = read_conversation(&mut tx, &found.id).await?.ok_or(RepoError::NotFound)?;
        let version = current.version();
        if let Some(decided) = token.speaks(current, spoken, now)? {
            let change = Change { decided: &decided, now, outbox: &[], audit: None };
            write_change(&mut tx, change, AuditActor::System, version).await?;
        }
    }
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, language, created_at)
         VALUES ($1::uuid, 'inbound', $2::uuid, $3, $4, 'epoch'::timestamptz + $5::bigint * interval '1 microsecond')",
    )
    .bind(&found.id)
    .bind(&found.contact)
    .bind(message.as_str())
    .bind(language.as_ref().map(Locale::as_str))
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Replied::Received)
}

/// « Ce n'est pas moi » : la demande passe en indésirable et le lien est révoqué, ensemble ; `disowned_at` le garde
/// pour l'agent. `false`, rien n'est écrit : le lien
/// ne vaut plus, ou la personne a déjà dit que c'était bien sa demande. Une demande fermée le reste ; son lien est révoqué.
pub async fn disown(pool: &PgPool, token: &TrackingToken, now: Timestamp) -> Result<bool, RepoError> {
    let mut tx = pool.begin().await?;
    let Some(found) = find_locked(&mut tx, token, now).await?.filter(|f| !f.confirmed) else { return Ok(false) };
    let current = read_conversation(&mut tx, &found.id).await?.ok_or(RepoError::NotFound)?;
    let version = current.version();
    match token.disown(current, now) {
        Ok(decided) => {
            let change = Change { decided: &decided, now, outbox: &[], audit: None };
            write_change(&mut tx, change, AuditActor::System, version).await?;
        }
        Err(DomainError::InvalidTransition) => {}
        Err(error) => return Err(error.into()),
    }
    sqlx::query(
        "UPDATE tracking_tokens SET revoked_at = 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'
         WHERE conversation_id = $1::uuid AND revoked_at IS NULL",
    )
    .bind(&found.id)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE conversations SET disowned_at = 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' WHERE id = $1::uuid",
    )
    .bind(&found.id)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    crate::audit::append(&mut tx, &entry("tracking.disowned", &found.id)?).await?;
    notify(&mut tx, &found.id).await?;
    tx.commit().await?;
    Ok(true)
}
