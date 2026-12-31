//! Formulaire de contact (P3-T1, SPEC F-WIDGET-4b et 6) : usage unique des défis de preuve de travail, puis création de la
//! demande, **en une transaction** (contact provisoire, demande ouverte par `domain::decide`, événements, message, accusé
//! de réception à envoyer s'il est allumé, fichiers joints, réponse gardée pour une relance). L'heure vient de
//! l'horloge injectée (`now`), jamais de celle de la base.

use domain::ack::{AckTo, form_ack_to};
use domain::audit::AuditActor;
use domain::bot::graph::Filed;
use domain::catalogue::CatalogueCode;
use domain::contact_files::ContactFile;
use domain::contact_form::{AdmittedRequest, ContactMessage, IdempotencyKey, ListRequest, Opening};
use domain::conversation::DomainError;
use domain::proof_of_work::SolvedChallenge;
use domain::{ConversationId, EmailAddress, Locale, MailboxId, TagId, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use crate::ack::{self, Acked};
use crate::attachments::{self, StoredFile};
use crate::blobs;
use crate::bot_trail::{self, Judged};
use crate::conversation::{Change, RepoError, insert_events, notify, read, write_change};
use crate::reply_files;
use crate::routing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "un défi déjà utilisé ou échu doit faire refuser la demande"]
pub enum Spend {
    First,
    AlreadySpent,
    Expired,
}

/// Issue d'une création. Aucune ne dit si l'adresse était connue, ni si un accusé part (il dépend de l'adresse tapée). Hors `Created`, rien de la demande n'est écrit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Creation {
    Created {
        conversation: ConversationId,
        /// Accusé perdu, plus aucune heure libre : pour le journal seulement, jamais pour la réponse.
        ack_dropped: bool,
    },
    /// Relance d'une demande déjà créée (même clé, même contenu) : à répondre comme `Created`.
    Replayed {
        conversation: ConversationId,
    },
    /// Même clé pour une autre demande : 409.
    KeyReused,
    /// Le navigateur doit demander un nouveau défi.
    ProofSpent,
    ProofExpired,
}

/// Crée la demande, ou retrouve celle déjà créée sous la même clé. La clé se cherche avant l'échéance et l'usage du défi :
/// une relance honnête réussit même si son défi a servi ou expiré. Un défi trop vieux pour toute relance est refusé avant la
/// première requête. L'appelant a déjà appliqué les limites de débit.
/// `ack_from` : la boîte qui accuse réception (réglage `form_ack_from`) ; `None`, le réglage par défaut : aucun accusé.
/// `put` range le contenu des `files`, appelé seulement si une demande est créée et qu'elle en a ; son échec annule tout.
/// Chaque contenu est d'abord annoncé (`reply_files::announce`) : rangé sans ligne au bout du compte, il est retrouvé et supprimé.
pub async fn create<F, E>(
    pool: &PgPool,
    request: &AdmittedRequest,
    files: &[ContactFile],
    key: &IdempotencyKey,
    ack_from: Option<&EmailAddress>,
    now: Timestamp,
    put: F,
) -> Result<Creation, E>
where
    F: AsyncFnOnce() -> Result<(), E>,
    E: From<RepoError>,
{
    if !request.proof().may_be_replayed(now) {
        return Ok(Creation::ProofExpired);
    }
    let (key_sha, request_sha) = (key_digest(key), request_digest(key, request, files));
    let stored: Vec<StoredFile> = files.iter().map(stored).collect();
    let mut announced = Vec::new();
    for file in &stored {
        announced.push(reply_files::announce(pool, file.sha, now).await?);
    }
    // Avant la transaction : lire une version ne retient ni verrou ni connexion.
    let judged = bot_trail::judge(pool, request, now).await?;
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    // Deux envois de même clé s'attendent : le second retrouve la réponse du premier.
    sqlx::query("SELECT pg_advisory_xact_lock(('x' || encode(substr($1, 1, 8), 'hex'))::bit(64)::bigint)")
        .bind(&key_sha[..])
        .execute(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    let already = match replay(&mut tx, key_sha, request_sha, now).await? {
        Some(done) => Some(done),
        None => match spend(&mut tx, request.proof(), now).await? {
            Spend::First => None,
            Spend::AlreadySpent => Some(Creation::ProofSpent),
            Spend::Expired => Some(Creation::ProofExpired),
        },
    };
    // Rien ne sera rangé, ou tout l'est dans cette transaction : dans les deux cas, plus rien à vérifier.
    for id in &announced {
        reply_files::kept(&mut tx, id).await?;
    }
    if let Some(done) = already {
        tx.commit().await.map_err(RepoError::from)?;
        return Ok(done);
    }
    let asks = Asks {
        email: request.email(),
        message: request.message(),
        language: request.language(),
        product: request.product(),
        from: judged.followed.and(request.trail()).map(|trail| trail.origin.code()),
    };
    let opened = open(&mut tx, &asks, |id| request.open(id, now), &judged, ack_from, now).await?;
    let Opened { conversation, message, ack } = opened;
    if !stored.is_empty() {
        // Avant l'accusé, comme à la réception d'un email : son verrou, commun à tous les accusés, se prend en dernier.
        attachments::lock_all(&mut tx, &stored).await?;
        put().await?;
    }
    // Après les fichiers : ni l'étiquette ni l'agent choisi n'attendent leur rangement. Le classement d'abord, la répartition le lit.
    file(&mut tx, request, &judged.told.filed, conversation, now).await?;
    // La priorité dite par le bot l'emporte sur les règles, même si c'est la normale.
    if judged.told.filed.priority.is_none() {
        routing::prioritize(&mut tx, conversation, now, |opened, to| request.rank(opened, to, now)).await?;
    }
    routing::give(&mut tx, conversation, now, |opened, to| request.route(opened, to, now)).await?;
    if !stored.is_empty() {
        // Après l'agent choisi : le verrou des réglages vient après celui d'un compte, comme à la réception d'un email et à
        // l'enregistrement d'une durée (P2-T40b).
        attachments::insert(&mut tx, &message, &stored, now).await?;
    }
    let mut acked = Acked::Not;
    if let Some((mailbox, to)) = ack {
        acked = ack::enqueue_form(&mut tx, &to, &message, mailbox, now).await?;
    }
    notify(&mut tx, &conversation.to_string()).await?;
    let expires = now.checked_add(limits::IDEMPOTENCY_KEEP).map_err(|_| RepoError::Corrupt)?;
    sqlx::query(
        "INSERT INTO contact_form_replies (key_sha256, request_sha256, conversation_id, expires_at)
         VALUES ($1, $2, $3::uuid, 'epoch'::timestamptz + $4::bigint * interval '1 microsecond')",
    )
    .bind(&key_sha[..])
    .bind(&request_sha[..])
    .bind(conversation.to_string())
    .bind(expires.as_unix_micros())
    .execute(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(Creation::Created { conversation, ack_dropped: acked == Acked::Capped })
}

/// Avant de recevoir des fichiers : le défi peut-il encore créer une demande, ou est-ce la relance d'une demande déjà créée ? Un
/// premier tri sans verrou ; `create` juge de nouveau.
pub async fn may_send_files(
    pool: &PgPool,
    proof: &SolvedChallenge,
    key: &IdempotencyKey,
    now: Timestamp,
) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT ($1 AND NOT EXISTS (SELECT 1 FROM contact_form_challenges WHERE nonce = $2))
             OR EXISTS (SELECT 1 FROM contact_form_replies WHERE key_sha256 = $3
                          AND expires_at > 'epoch'::timestamptz + $4::bigint * interval '1 microsecond')",
    )
    .bind(proof.is_fresh(now))
    .bind(proof.nonce().as_slice())
    .bind(&key_digest(key)[..])
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?)
}

fn stored(file: &ContactFile) -> StoredFile {
    StoredFile {
        name: file.name().clone(),
        kind: file.kind(),
        declared_mime: String::new(),
        size: file.content().len(),
        sha: blobs::sha256(file.content()),
    }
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
    let found: Option<(Vec<u8>, String)> =
        sqlx::query_as("SELECT request_sha256, conversation_id::text FROM contact_form_replies WHERE key_sha256 = $1")
            .bind(&key[..])
            .fetch_optional(&mut *tx)
            .await?;
    let Some((known, conversation)) = found else { return Ok(None) };
    if known != request {
        return Ok(Some(Creation::KeyReused));
    }
    let conversation = ConversationId::parse(&conversation).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(Creation::Replayed { conversation }))
}

/// Entrée d'une liste sans demande devenue demande (P5-T16c3), dans la transaction de l'appelant : comme au formulaire, mais sans
/// accusé (la personne l'a envoyée il y a peut-être longtemps, et n'attendait rien) ni répartition : qui l'ouvre l'a sous les yeux.
pub(crate) async fn open_from_list(
    tx: &mut PgConnection,
    request: &ListRequest,
    mailbox: &EmailAddress,
    now: Timestamp,
) -> Result<ConversationId, RepoError> {
    let (email, message, language) = (request.email(), request.message(), request.language());
    let asks = Asks { email, message, language, product: None, from: None };
    let opened = open(tx, &asks, |id| request.open(id, now), &Judged::default(), Some(mailbox), now).await?;
    notify(tx, &opened.conversation.to_string()).await?;
    Ok(opened.conversation)
}

/// Ce que dit la personne, d'où que vienne la demande.
struct Asks<'a> {
    email: &'a EmailAddress,
    message: &'a ContactMessage,
    language: Option<Locale>,
    product: Option<&'a CatalogueCode>,
    /// D'où elle a quitté le bot, si le parcours est reconnu.
    from: Option<String>,
}

/// Demande ouverte dans la transaction ; reste à y joindre les fichiers, puis l'accusé.
struct Opened {
    conversation: ConversationId,
    message: String,
    /// Boîte et destinataire de l'accusé, s'il en faut un.
    ack: Option<(MailboxId, AckTo)>,
}

/// Contact provisoire **neuf**, sans jamais regarder si l'adresse est connue (F-WIDGET-4b) : ni rattachement, ni ligne
/// `contact_emails`. Puis la demande, ses événements et le message. La demande appartient à
/// la boîte `ack_from`, si elle est activée ; sinon elle existe quand même, sans boîte ni accusé. Un produit que le
/// catalogue ne connaît pas s'oublie ; retiré depuis l'ouverture de la page, il reste. Celui que la personne a choisi passe avant
/// celui du bot, qui s'oublie s'il est retiré. Un parcours du bot forgé ou périmé
/// s'oublie aussi ; les réponses au bot que ce parcours n'explique pas, de même, et la demande le dit.
async fn open(
    tx: &mut PgConnection,
    asks: &Asks<'_>,
    opening: impl FnOnce(ConversationId) -> Result<Opening, DomainError>,
    judged: &Judged,
    ack_from: Option<&EmailAddress>,
    now: Timestamp,
) -> Result<Opened, RepoError> {
    // Verrou partagé pris en premier : un changement de mode de la boîte en cours est vu (`send::lock_mailboxes`).
    let mailbox: Option<String> =
        sqlx::query_scalar("SELECT id::text FROM mailboxes WHERE address = $1::citext AND enabled FOR KEY SHARE")
            .bind(ack_from.map(EmailAddress::as_str))
            .fetch_optional(&mut *tx)
            .await?;
    let (contact, address): (String, String) = sqlx::query_as(
        "INSERT INTO contacts (unverified_email) VALUES ($1::citext) RETURNING id::text, unverified_email::text",
    )
    .bind(asks.email.as_str())
    .fetch_one(&mut *tx)
    .await?;
    let id: String = sqlx::query_scalar("SELECT uuidv7()::text").fetch_one(&mut *tx).await?;
    let conversation = ConversationId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let opening = opening(conversation)?;
    sqlx::query(
        "INSERT INTO conversations (id, contact_id, channel, status, status_since, version, mailbox_id, product,
                                    bot_version, bot_from, bot_answers_lost, bot_path)
         VALUES ($1::uuid, $2::uuid, 'widget', 'open', 'epoch'::timestamptz + $3::bigint * interval '1 microsecond', $4,
                 $5::uuid, coalesce((SELECT slug FROM catalogue_items WHERE kind = 'product' AND slug = $6),
                                   (SELECT slug FROM catalogue_items WHERE kind = 'product' AND slug = $10 AND NOT retired)), $7, $8, $9, $11)",
    )
    .bind(&id)
    .bind(&contact)
    .bind(now.as_unix_micros())
    .bind(i64::try_from(opening.version.get()).map_err(|_| RepoError::Corrupt)?)
    .bind(&mailbox)
    .bind(asks.product.map(CatalogueCode::as_str))
    .bind(judged.followed)
    .bind(asks.from.as_deref())
    .bind(judged.told.lost)
    .bind(judged.told.filed.product.as_ref().map(CatalogueCode::as_str))
    .bind(judged.path())
    .execute(&mut *tx)
    .await?;
    bot_trail::insert(tx, &id, judged).await?;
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
    .bind(asks.message.as_str())
    .bind(asks.language.as_ref().map(Locale::as_str))
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    // L'accusé part à l'adresse de la fiche provisoire, jamais à une ligne de `contact_emails`.
    let to = form_ack_to(&EmailAddress::parse(&address).map_err(|_| RepoError::Corrupt)?);
    let mailbox = mailbox.map(|id| MailboxId::parse(&id).map_err(|_| RepoError::Corrupt)).transpose()?;
    Ok(Opened { conversation, message, ack: mailbox.zip(to) })
}

/// Étiquettes et priorité des blocs « Classer » du parcours (P5-T15e), avant la répartition, qui les regarde. Une étiquette
/// fusionnée depuis la mise en ligne cède la place à celle qui la remplace, comme dans les règles de répartition ; archivée, elle
/// s'oublie. La demande, elle, est créée.
async fn file(
    tx: &mut PgConnection,
    request: &AdmittedRequest,
    filed: &Filed,
    id: ConversationId,
    now: Timestamp,
) -> Result<(), RepoError> {
    let mut filed = filed.clone();
    if !filed.tags.is_empty() {
        let wanted: Vec<String> = filed.tags.iter().map(|tag| tag.as_uuid().to_string()).collect();
        // Verrou jusqu'au COMMIT, dans l'ordre des identifiants : un archivage concurrent attend.
        let active: Vec<String> = sqlx::query_scalar(
            "SELECT id::text FROM tags WHERE id IN (SELECT coalesce(merged_into, id) FROM tags WHERE id = ANY($1::uuid[]))
               AND archived_at IS NULL ORDER BY id FOR SHARE",
        )
        .bind(&wanted)
        .fetch_all(&mut *tx)
        .await?;
        filed.tags =
            active.iter().map(|id| TagId::parse(id).map_err(|_| RepoError::Corrupt)).collect::<Result<_, _>>()?;
    }
    if filed.tags.is_empty() && filed.priority.is_none() {
        return Ok(());
    }
    let opened = read(tx, &id.to_string()).await?.ok_or(RepoError::NotFound)?;
    for decided in request.file(opened, &filed, now)? {
        let version = decided.expected_version().ok_or(RepoError::Corrupt)?;
        let change = Change { decided: &decided, now, outbox: &[], audit: None };
        write_change(tx, change, AuditActor::System, version).await?;
    }
    Ok(())
}

fn key_digest(key: &IdempotencyKey) -> [u8; 32] {
    Sha256::digest(key.as_str()).into()
}

/// Empreinte de la demande, salée par la clé (préfixes de longueur : deux découpages différents ne se confondent pas).
/// Sans la clé, que la base ne garde pas, on ne peut pas essayer des adresses. Le défi n'y entre pas : une relance peut
/// en porter un neuf. Les réponses au bot et les fichiers comptent, nom et contenu ; pas le parcours
/// du bot, qui ne change rien à ce que la personne a écrit : le classement est celui du premier envoi.
fn request_digest(key: &IdempotencyKey, request: &AdmittedRequest, files: &[ContactFile]) -> [u8; 32] {
    let locale = request.locale();
    let page = locale.as_ref().map_or("", Locale::as_str);
    let mut hash = Sha256::new();
    let product = request.product().map_or("", CatalogueCode::as_str);
    let (email, message) = (request.email().as_str(), request.message().as_str());
    for part in ["waqf:contact-form-request", key.as_str(), email, message, page, product] {
        hash.update(part.len().to_be_bytes());
        hash.update(part);
    }
    let joined = request.joined();
    if !joined.is_empty() {
        // Aucun nom de fichier n'a cette longueur : des réponses ne se confondent pas avec des fichiers.
        hash.update(usize::MAX.to_be_bytes());
        hash.update(joined.answers().len().to_be_bytes());
        for (question, value) in joined.answers() {
            hash.update(question.get().to_be_bytes());
            hash.update(value.len().to_be_bytes());
            hash.update(value);
        }
    }
    for file in files {
        hash.update(file.name().as_str().len().to_be_bytes());
        hash.update(file.name().as_str());
        hash.update(blobs::sha256(file.content()).as_bytes());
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
