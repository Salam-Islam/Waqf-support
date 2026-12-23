//! Formulaire de contact (P3-T1, SPEC F-WIDGET-4b et 6) : usage unique des défis de preuve de travail, puis création de la
//! demande, **en une transaction** (contact provisoire, demande ouverte par `domain::decide`, événements, message, accusé
//! de réception à envoyer s'il est allumé, réponse gardée pour une relance). Appelée par `web::contact_form` (P3-T1d). L'heure vient de
//! l'horloge injectée (`now`), jamais de celle de la base.

use domain::ack::form_ack_to;
use domain::audit::AuditActor;
use domain::contact_form::{AdmittedRequest, IdempotencyKey};
use domain::proof_of_work::SolvedChallenge;
use domain::{ConversationId, EmailAddress, Locale, MailboxId, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool};

use crate::ack;
use crate::conversation::{Change, RepoError, insert_events, notify, write_change};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "un défi déjà utilisé ou échu doit faire refuser la demande"]
pub enum Spend {
    First,
    AlreadySpent,
    Expired,
}

/// Effet d'une demande admise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Ouvre la demande.
    Open,
    /// Trop de demandes pour cette adresse : rien ne s'ouvre et aucun accusé ne part, mais la clé et le défi se comportent
    /// comme d'habitude. La réponse ne dit donc jamais que quelqu'un vient d'écrire avec cette adresse.
    Silent,
    /// Trop de demandes en tout ou depuis ce réseau, quelle que soit l'adresse : rien n'est écrit, le défi reste utilisable.
    Refuse,
}

/// Issue d'une création. Aucune ne dit si l'adresse était connue, ni si un accusé part (il dépend de l'adresse tapée). Hors `Created` et `Silenced`, rien n'est écrit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Creation {
    Created {
        conversation: ConversationId,
    },
    /// Relance d'une demande déjà créée (même clé, même contenu) : à répondre comme `Created`.
    Replayed {
        conversation: ConversationId,
    },
    /// Rien d'ouvert (`Effect::Silent`), maintenant ou lors du premier envoi : à répondre **comme `Created`**.
    Silenced,
    /// Même clé pour une autre demande : 409.
    KeyReused,
    /// Le navigateur doit demander un nouveau défi.
    ProofSpent,
    ProofExpired,
    /// `Effect::Refuse` : à dire au visiteur.
    Refused,
}

/// Crée la demande, ou retrouve celle déjà créée sous la même clé. La clé se cherche avant l'échéance et l'usage du défi :
/// une relance honnête réussit même si son défi a servi ou expiré. Un défi trop vieux pour toute relance est refusé avant la
/// première requête.
/// `decide` compte la demande et rend son effet. Appelée **une fois au plus**, quand la clé est neuve et le défi consommé :
/// une preuve rejouée ne compte donc jamais, ni contre une adresse, ni contre tous.
/// `ack_from` : la boîte qui accuse réception (réglage `form_ack_from`) ; `None`, le réglage par défaut : aucun accusé.
pub async fn create(
    pool: &PgPool,
    request: &AdmittedRequest,
    key: &IdempotencyKey,
    ack_from: Option<&EmailAddress>,
    decide: impl FnOnce() -> Effect,
    now: Timestamp,
) -> Result<Creation, RepoError> {
    if !request.proof().may_be_replayed(now) {
        return Ok(Creation::ProofExpired);
    }
    let (key_sha, request_sha) = (key_digest(key), request_digest(key, request));
    let mut tx = pool.begin().await?;
    // Deux envois de même clé s'attendent : le second retrouve la réponse du premier.
    sqlx::query("SELECT pg_advisory_xact_lock(('x' || encode(substr($1, 1, 8), 'hex'))::bit(64)::bigint)")
        .bind(&key_sha[..])
        .execute(&mut *tx)
        .await?;
    if let Some(done) = replay(&mut tx, key_sha, request_sha, now).await? {
        return Ok(done);
    }
    match spend(&mut tx, request.proof(), now).await? {
        Spend::First => {}
        Spend::AlreadySpent => return Ok(Creation::ProofSpent),
        Spend::Expired => return Ok(Creation::ProofExpired),
    }
    let effect = decide();
    if effect == Effect::Refuse {
        return Ok(Creation::Refused);
    }
    // Sans effet, la demande s'écrit puis s'annule : même travail et mêmes requêtes, donc ni la durée de la réponse ni le
    // journal ne trahissent la limite d'une adresse.
    let mut writing = tx.begin().await?;
    let opened = open(&mut writing, request, ack_from, now).await?;
    let conversation = if effect == Effect::Open {
        writing.commit().await?;
        Some(opened)
    } else {
        writing.rollback().await?;
        None
    };
    let expires = now.checked_add(limits::IDEMPOTENCY_KEEP).map_err(|_| RepoError::Corrupt)?;
    sqlx::query(
        "INSERT INTO contact_form_replies (key_sha256, request_sha256, conversation_id, expires_at)
         VALUES ($1, $2, $3::uuid, 'epoch'::timestamptz + $4::bigint * interval '1 microsecond')",
    )
    .bind(&key_sha[..])
    .bind(&request_sha[..])
    .bind(conversation.map(|id| id.to_string()))
    .bind(expires.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(conversation.map_or(Creation::Silenced, |conversation| Creation::Created { conversation }))
}

/// La réponse déjà donnée sous cette clé, si elle vaut encore ; une réponse échue s'oublie et la clé redevient libre.
async fn replay(
    tx: &mut PgConnection,
    key: [u8; 32],
    request: [u8; 32],
    now: Timestamp,
) -> Result<Option<Creation>, RepoError> {
    sqlx::query(
        "DELETE FROM contact_form_replies
         WHERE key_sha256 = $1 AND expires_at <= 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'",
    )
    .bind(&key[..])
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let found: Option<(Vec<u8>, Option<String>)> =
        sqlx::query_as("SELECT request_sha256, conversation_id::text FROM contact_form_replies WHERE key_sha256 = $1")
            .bind(&key[..])
            .fetch_optional(&mut *tx)
            .await?;
    let Some((known, conversation)) = found else { return Ok(None) };
    if known != request {
        return Ok(Some(Creation::KeyReused));
    }
    let Some(conversation) = conversation else { return Ok(Some(Creation::Silenced)) };
    let conversation = ConversationId::parse(&conversation).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(Creation::Replayed { conversation }))
}

/// Contact provisoire **neuf**, sans jamais regarder si l'adresse est connue (F-WIDGET-4b) : ni rattachement, ni ligne
/// `contact_emails`. Puis la demande, ses événements, le message et l'accusé de réception à envoyer. La demande appartient à
/// la boîte `ack_from`, si elle est activée ; sinon elle existe quand même, sans boîte ni accusé.
async fn open(
    tx: &mut PgConnection,
    request: &AdmittedRequest,
    ack_from: Option<&EmailAddress>,
    now: Timestamp,
) -> Result<ConversationId, RepoError> {
    // Verrou partagé pris en premier : un changement de mode de la boîte en cours est vu (`send::lock_mailboxes`).
    let mailbox: Option<String> =
        sqlx::query_scalar("SELECT id::text FROM mailboxes WHERE address = $1::citext AND enabled FOR KEY SHARE")
            .bind(ack_from.map(EmailAddress::as_str))
            .fetch_optional(&mut *tx)
            .await?;
    let (contact, address): (String, String) = sqlx::query_as(
        "INSERT INTO contacts (unverified_email) VALUES ($1::citext) RETURNING id::text, unverified_email::text",
    )
    .bind(request.email().as_str())
    .fetch_one(&mut *tx)
    .await?;
    let id: String = sqlx::query_scalar("SELECT uuidv7()::text").fetch_one(&mut *tx).await?;
    let conversation = ConversationId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let opening = request.open(conversation, now)?;
    sqlx::query(
        "INSERT INTO conversations (id, contact_id, channel, status, status_since, version, mailbox_id)
         VALUES ($1::uuid, $2::uuid, 'widget', 'open', 'epoch'::timestamptz + $3::bigint * interval '1 microsecond', $4,
                 $5::uuid)",
    )
    .bind(&id)
    .bind(&contact)
    .bind(now.as_unix_micros())
    .bind(i64::try_from(opening.version.get()).map_err(|_| RepoError::Corrupt)?)
    .bind(&mailbox)
    .execute(&mut *tx)
    .await?;
    insert_events(tx, &id, opening.opened.events(), AuditActor::System, now).await?;
    if let Some(decided) = &opening.language {
        let change = Change { decided, now, outbox: &[], audit: None };
        write_change(tx, change, AuditActor::System, opening.version).await?;
    }
    let message: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, language, created_at)
         VALUES ($1::uuid, 'inbound', $2::uuid, $3, $4, 'epoch'::timestamptz + $5::bigint * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(&id)
    .bind(&contact)
    .bind(request.message().as_str())
    .bind(request.language().as_ref().map(Locale::as_str))
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    // L'accusé part à l'adresse de la fiche provisoire, jamais à une ligne de `contact_emails`.
    let to = form_ack_to(&EmailAddress::parse(&address).map_err(|_| RepoError::Corrupt)?);
    if let (Some(mailbox), Some(to)) = (mailbox, to) {
        let mailbox = MailboxId::parse(&mailbox).map_err(|_| RepoError::Corrupt)?;
        ack::enqueue_form(tx, &to, &message, mailbox, now).await?;
    }
    notify(tx, &id).await?;
    Ok(conversation)
}

fn key_digest(key: &IdempotencyKey) -> [u8; 32] {
    Sha256::digest(key.as_str()).into()
}

/// Empreinte de la demande, salée par la clé (préfixes de longueur : deux découpages différents ne se confondent pas).
/// Sans la clé, que la base ne garde pas, on ne peut pas essayer des adresses. Le défi n'y entre pas : une relance peut
/// en porter un neuf.
fn request_digest(key: &IdempotencyKey, request: &AdmittedRequest) -> [u8; 32] {
    let locale = request.locale();
    let page = locale.as_ref().map_or("", Locale::as_str);
    let mut hash = Sha256::new();
    for part in ["waqf:contact-form-request", key.as_str(), request.email().as_str(), request.message().as_str(), page]
    {
        hash.update(part.len().to_be_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

/// Consomme `challenge` dans la transaction de l'appelant, celle qui crée la demande : si elle est annulée, le défi reste
/// utilisable. Échu à `now` : refusé, rien n'est écrit. Une transaction concurrente sur le même défi attend l'issue de la
/// première.
pub async fn spend(tx: &mut PgConnection, challenge: &SolvedChallenge, now: Timestamp) -> Result<Spend, RepoError> {
    if !challenge.is_fresh(now) {
        return Ok(Spend::Expired);
    }
    let done = sqlx::query(
        "INSERT INTO contact_form_challenges (nonce, expires_at)
         VALUES ($1, 'epoch'::timestamptz + $2::bigint * interval '1 microsecond') ON CONFLICT (nonce) DO NOTHING",
    )
    .bind(challenge.nonce().as_slice())
    .bind(challenge.expires_at().as_unix_micros())
    .execute(tx)
    .await?;
    Ok(if done.rows_affected() == 1 { Spend::First } else { Spend::AlreadySpent })
}

/// Oublie au plus `WIDGET_SPENT_PURGE_MAX` défis échus depuis plus de `WIDGET_SPENT_GRACE` et autant de réponses échues ;
/// rend leur nombre. À appeler après chaque création, hors de sa transaction : elle ajoute une ligne à chaque table et en
/// oublie jusqu'à 100, elles restent bornées.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let before = now.checked_sub(limits::WIDGET_SPENT_GRACE).map_err(|_| RepoError::Corrupt)?;
    let challenges = sqlx::query(
        "DELETE FROM contact_form_challenges WHERE nonce IN
           (SELECT nonce FROM contact_form_challenges
            WHERE expires_at < 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' ORDER BY expires_at LIMIT $2)",
    )
    .bind(before.as_unix_micros())
    .bind(i64::from(limits::WIDGET_SPENT_PURGE_MAX))
    .execute(pool)
    .await?;
    let replies = sqlx::query(
        "DELETE FROM contact_form_replies WHERE key_sha256 IN
           (SELECT key_sha256 FROM contact_form_replies
            WHERE expires_at <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' ORDER BY expires_at LIMIT $2)",
    )
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::WIDGET_SPENT_PURGE_MAX))
    .execute(pool)
    .await?;
    Ok(challenges.rows_affected() + replies.rows_affected())
}
