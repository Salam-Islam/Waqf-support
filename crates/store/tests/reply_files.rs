//! P1-T7d1 : fichiers joints à une réponse pas encore envoyée (table `reply_files`), par agent et par demande : rangés
//! sous le verrou de leur contenu, bornés en nombre et en taille, retirés sans supprimer un contenu encore utilisé.
//! Données inventées, domaines `example.*`, contenus synthétiques.

use std::cell::RefCell;

use domain::attachment::{FileKind, FileName};
use domain::authz::{CanReply, can_reply};
use domain::ports::RawSha256;
use domain::role::Role;
use domain::{AgentId, ConversationId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::attachments::{self, Expired};
use store::conversation::RepoError;
use store::reply_files::{self, Added, NewFile, Removed};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AISHA: &str = "0190a8f0-0000-7000-8000-00000000000a";
const BILAL: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn sha(byte: u8) -> RawSha256 {
    RawSha256::from_bytes([byte; 32])
}

async fn agent(pool: &PgPool, id: &str) -> R<CanReply> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', 'agent')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(can_reply(&testkit::active_principal(AgentId::parse(id)?, Role::Agent)?)?)
}

async fn conversation(pool: &PgPool) -> R<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT c.id, 'email', 'open', now() FROM c RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

/// Les connexions de l'application agissent en `app_rw`.
async fn app_pool(pool: &PgPool) -> R<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

/// Ajoute un fichier ; `puts` note chaque contenu rangé.
async fn add(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    (byte, name, size): (u8, &str, u64),
    puts: &RefCell<Vec<u8>>,
) -> Result<Added, RepoError> {
    let name = FileName::clean(Some(name), FileKind::Png);
    let file = NewFile { sha: sha(byte), name: &name, kind: FileKind::Png, size };
    reply_files::add(
        pool,
        cap,
        conversation,
        file,
        Timestamp::from_unix_micros(NOW).map_err(|_| RepoError::Corrupt)?,
        async || {
            puts.borrow_mut().push(byte);
            Ok::<(), RepoError>(())
        },
    )
    .await
}

async fn listed(pool: &PgPool, cap: &CanReply, conversation: ConversationId) -> R<Vec<(String, u64)>> {
    let mut conn = pool.acquire().await?;
    let files = reply_files::list(&mut conn, cap, conversation).await?;
    Ok(files.into_iter().map(|f| (f.name, f.size)).collect())
}

/// Retire un fichier ; `deleted` note chaque contenu supprimé du stockage.
async fn remove(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    id: &str,
    deleted: &RefCell<Vec<u8>>,
) -> Result<Removed, RepoError> {
    reply_files::remove(pool, cap, conversation, id, async |sha: RawSha256| {
        deleted.borrow_mut().push(sha.as_bytes()[0]);
        Ok::<(), RepoError>(())
    })
    .await
}

fn id_of(added: Added) -> R<String> {
    match added {
        Added::Added { id } => Ok(id),
        other => Err(format!("refusé : {other:?}").into()),
    }
}

/// Les fichiers sont rangés, listés dans l'ordre d'ajout pour leur seul auteur, puis retirés un par un.
#[tokio::test]
async fn ac_p1_t7_reply_files_added_listed_removed() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let (aisha, bilal) = (agent(&admin, AISHA).await?, agent(&admin, BILAL).await?);
    let (c, other) = (conversation(&admin).await?, conversation(&admin).await?);
    let pool = app_pool(&admin).await?;
    let (puts, deleted) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    let first = id_of(add(&pool, &aisha, c, (1, "photo de la salle.png", 2048), &puts).await?)?;
    id_of(add(&pool, &aisha, c, (2, "../plan\u{202e}.png", 10), &puts).await?)?;
    assert_eq!(*puts.borrow(), [1, 2]);
    assert_eq!(
        listed(&pool, &aisha, c).await?,
        [("photo de la salle.png".to_owned(), 2048), ("plan.png".to_owned(), 10)]
    );
    // Ni un collègue, ni une autre demande.
    assert!(listed(&pool, &bilal, c).await?.is_empty());
    assert!(listed(&pool, &aisha, other).await?.is_empty());
    assert_eq!(remove(&pool, &bilal, c, &first, &deleted).await?, Removed::Missing);
    assert_eq!(remove(&pool, &aisha, other, &first, &deleted).await?, Removed::Missing);
    for wrong in
        ["pas-un-uuid", &"x".repeat(36), "0190a8f0x0000-7000-8000-00000000000a", "0190a8f0-0000-7000-8000-00000000000g"]
    {
        assert_eq!(remove(&pool, &aisha, c, wrong, &deleted).await?, Removed::Missing, "{wrong}");
    }
    assert!(deleted.borrow().is_empty());
    assert_eq!(remove(&pool, &aisha, c, &first, &deleted).await?, Removed::Removed);
    assert_eq!(*deleted.borrow(), [1]);
    assert_eq!(listed(&pool, &aisha, c).await?, [("plan.png".to_owned(), 10)]);
    assert_eq!(remove(&pool, &aisha, c, &first, &deleted).await?, Removed::Missing);
    // Demande inconnue : rien n'est rangé.
    let unknown = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert!(matches!(add(&pool, &aisha, unknown, (3, "x.png", 1), &puts).await, Err(RepoError::NotFound)));
    assert_eq!(*puts.borrow(), [1, 2]);
    Ok(())
}

/// Au plus `REPLY_FILES_MAX` fichiers et `REPLY_FILES_TOTAL_MAX_BYTES` par réponse : au-delà, rien n'est rangé. Le
/// collègue a ses propres bornes.
#[tokio::test]
async fn ac_p1_t7_reply_files_bounded() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let (aisha, bilal) = (agent(&admin, AISHA).await?, agent(&admin, BILAL).await?);
    let c = conversation(&admin).await?;
    let pool = app_pool(&admin).await?;
    let puts = RefCell::new(Vec::new());
    let max = u64::try_from(limits::REPLY_FILE_MAX_BYTES)?;
    let total = u64::try_from(limits::REPLY_FILES_TOTAL_MAX_BYTES)?;
    id_of(add(&pool, &aisha, c, (1, "a.png", max), &puts).await?)?;
    assert_eq!(add(&pool, &aisha, c, (2, "b.png", total - max + 1), &puts).await?, Added::TooLarge);
    id_of(add(&pool, &aisha, c, (2, "b.png", total - max), &puts).await?)?;
    let mut few = Vec::new();
    for byte in 3..=u8::try_from(limits::REPLY_FILES_MAX)? + 3 {
        few.push(add(&pool, &bilal, c, (byte, "c.png", 1), &puts).await?);
    }
    assert_eq!(few.pop(), Some(Added::TooMany));
    assert!(few.iter().all(|a| matches!(a, Added::Added { .. })), "{few:?}");
    assert_eq!(listed(&pool, &bilal, c).await?.len(), limits::REPLY_FILES_MAX);
    assert_eq!(puts.borrow().len(), 2 + limits::REPLY_FILES_MAX);
    assert_eq!(listed(&pool, &aisha, c).await?.iter().map(|f| f.1).sum::<u64>(), total);
    // Au-delà de la borne (fichiers rendus par une annulation, P1-T7d2) : la liste en lit un de plus, pas tous.
    for _ in 0..2 {
        sqlx::query(
            "INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
             SELECT conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, clock_timestamp()
               FROM reply_files WHERE agent_id = $1::uuid LIMIT 1",
        )
        .bind(BILAL)
        .execute(&admin)
        .await?;
    }
    assert_eq!(listed(&pool, &bilal, c).await?.len(), limits::REPLY_FILES_MAX + 1);
    Ok(())
}

/// Un contenu reste dans le stockage tant qu'un autre fichier de réponse ou une pièce jointe reçue l'utilise ; la purge
/// des pièces reçues expirées ne supprime pas un contenu joint à une réponse.
#[tokio::test]
async fn ac_p1_t7_reply_file_content_kept_while_used() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let (aisha, bilal) = (agent(&admin, AISHA).await?, agent(&admin, BILAL).await?);
    let c = conversation(&admin).await?;
    let pool = app_pool(&admin).await?;
    let (puts, deleted) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    let mine = id_of(add(&pool, &aisha, c, (7, "a.png", 5), &puts).await?)?;
    let theirs = id_of(add(&pool, &bilal, c, (7, "a.png", 5), &puts).await?)?;
    assert_eq!(remove(&pool, &aisha, c, &mine, &deleted).await?, Removed::Removed);
    assert!(deleted.borrow().is_empty(), "encore joint par le collègue");
    // Une pièce reçue expirée, de même contenu : sa purge le laisse au fichier de réponse.
    let message: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, 'x' FROM conversations WHERE id = $1::uuid RETURNING id::text",
    )
    .bind(c.to_string())
    .fetch_one(&admin)
    .await?;
    let received: String = sqlx::query_scalar(
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at)
         VALUES ($1::uuid, $2, 'a.png', 'image/png', 5, 'clean', 'epoch'::timestamptz) RETURNING id::text",
    )
    .bind(&message)
    .bind(vec![7_u8; 32])
    .fetch_one(&admin)
    .await?;
    let purged = RefCell::new(0);
    let expired = Expired { id: received.clone(), sha: sha(7), rendered: None };
    attachments::purge_one(&pool, &expired, now()?, async || {
        *purged.borrow_mut() += 1;
        Ok::<(), RepoError>(())
    })
    .await?;
    assert_eq!(*purged.borrow(), 0, "contenu joint à une réponse");
    // Une pièce reçue dont la copie reconstruite a ce même contenu : la copie est oubliée, le contenu reste.
    let copied: String = sqlx::query_scalar(
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, rendered_sha256,
                                  expires_at)
         VALUES ($1::uuid, $2, 'b.png', 'image/png', 5, 'clean', $3, 'epoch'::timestamptz) RETURNING id::text",
    )
    .bind(&message)
    .bind(vec![8_u8; 32])
    .bind(vec![7_u8; 32])
    .fetch_one(&admin)
    .await?;
    let expired = Expired { id: copied.clone(), sha: sha(8), rendered: Some(sha(7)) };
    attachments::purge_rendered_one(&pool, &expired, now()?, async || {
        *purged.borrow_mut() += 1;
        Ok::<(), RepoError>(())
    })
    .await?;
    assert_eq!(*purged.borrow(), 0, "copie identique à un contenu joint à une réponse");
    let left: Option<Vec<u8>> = sqlx::query_scalar("SELECT rendered_sha256 FROM attachments WHERE id = $1::uuid")
        .bind(&copied)
        .fetch_one(&admin)
        .await?;
    assert_eq!(left, None, "copie oubliée");
    // Dernier usage retiré : le contenu part.
    assert_eq!(remove(&pool, &bilal, c, &theirs, &deleted).await?, Removed::Removed);
    assert_eq!(*deleted.borrow(), [7]);
    Ok(())
}

/// P2-T40b : une pièce échue à la lecture, puis gardée plus longtemps par le réglage, n'est plus supprimée par la purge en cours.
#[tokio::test]
async fn ac_p2_t40_purge_stops_when_the_period_grows() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let received = "WITH m AS (UPDATE messages SET created_at = to_timestamp($1::bigint / 1000000) RETURNING 1)
                    UPDATE attachments SET expires_at = to_timestamp($1::bigint / 1000000) + interval '90 days'";
    sqlx::query(received).bind(NOW).execute(&pool).await?;
    let later = now()?.checked_add(std::time::Duration::from_hours(91 * 24))?;
    let due = attachments::due(&pool, later, 100).await?;
    assert!(due.iter().any(|file| file.rendered.is_some()), "{due:?}");
    let state = async || -> R<Vec<(bool, bool)>> {
        let sql = "SELECT purged_at IS NULL, rendered_sha256 IS NULL FROM attachments ORDER BY id";
        Ok(sqlx::query_as(sql).fetch_all(&pool).await?)
    };
    let purge = async || -> R<usize> {
        let removed = RefCell::new(0);
        let remove = async || {
            *removed.borrow_mut() += 1;
            Ok::<(), RepoError>(())
        };
        for file in &due {
            attachments::purge_rendered_one(&pool, file, later, remove).await?;
            attachments::purge_one(&pool, file, later, remove).await?;
        }
        Ok(removed.into_inner())
    };
    let before = state().await?;
    for days in [0, 120] {
        sqlx::query("UPDATE service_settings SET received_file_days = $1").bind(days).execute(&pool).await?;
        assert_eq!((purge().await?, state().await?), (0, before.clone()), "{days}");
    }
    sqlx::query("UPDATE service_settings SET received_file_days = 90").execute(&pool).await?;
    assert!(purge().await? > 0);
    assert!(state().await?.iter().all(|row| *row == (false, true)));
    Ok(())
}

/// P2-T40b : deux pièces échues au même contenu. La première purgée laisse le fichier à la seconde, que le réglage peut encore
/// garder plus longtemps ; la dernière l'emporte.
#[tokio::test]
async fn ac_p2_t40_shared_file_leaves_with_the_last_purged() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    sqlx::query(
        "UPDATE attachments SET rendered_sha256 = NULL, blob_sha256 = decode(repeat('5e', 32), 'hex'), purged_at = NULL,
                expires_at = to_timestamp($1::bigint / 1000000)",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let due = attachments::due(&pool, now()?, 100).await?;
    let (last, first) = due.split_last().ok_or("aucune pièce échue")?;
    assert!(!first.is_empty(), "deux pièces au moins : {due:?}");
    let removed = RefCell::new(0);
    let remove = async || {
        *removed.borrow_mut() += 1;
        Ok::<(), RepoError>(())
    };
    for file in first {
        attachments::purge_one(&pool, file, now()?, remove).await?;
    }
    assert_eq!(*removed.borrow(), 0, "la dernière s'en sert encore");
    attachments::purge_one(&pool, last, now()?, remove).await?;
    assert_eq!(removed.into_inner(), 1);
    Ok(())
}

/// Des ajouts simultanés du même agent sur la même demande (deux onglets, double dépôt) ne dépassent jamais la borne :
/// ils passent un par un sous le verrou du lot.
#[tokio::test]
async fn ac_p1_t7_reply_files_bounded_under_concurrency() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let aisha = agent(&admin, AISHA).await?;
    let c = conversation(&admin).await?;
    let pool = app_pool(&admin).await?;
    let mut tasks = tokio::task::JoinSet::new();
    for byte in 0..u8::try_from(limits::REPLY_FILES_MAX * 3)? {
        let (pool, aisha) =
            (pool.clone(), can_reply(&testkit::active_principal(AgentId::parse(AISHA)?, Role::Agent)?)?);
        tasks.spawn(async move {
            let name = FileName::clean(Some("x.png"), FileKind::Png);
            let file = NewFile { sha: sha(byte), name: &name, kind: FileKind::Png, size: 1 };
            let now = Timestamp::from_unix_micros(NOW).map_err(|_| RepoError::Corrupt)?;
            reply_files::add(&pool, &aisha, c, file, now, async || Ok::<(), RepoError>(())).await
        });
    }
    let mut added = 0;
    while let Some(done) = tasks.join_next().await {
        if matches!(done??, Added::Added { .. }) {
            added += 1;
        }
    }
    assert_eq!(added, limits::REPLY_FILES_MAX);
    assert_eq!(listed(&pool, &aisha, c).await?.len(), limits::REPLY_FILES_MAX);
    Ok(())
}

/// P1-T21f6 : `add_once` ne joint pas deux fois le même contenu à la même réponse ; `add` le fait, et un autre agent le peut.
#[tokio::test]
async fn ac_p1_t21_same_content_joined_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (aisha, bilal) = (agent(&pool, AISHA).await?, agent(&pool, BILAL).await?);
    let c = conversation(&pool).await?;
    let name = FileName::clean(Some("x.png"), FileKind::Png);
    let once = async |cap: &CanReply, byte| {
        let file = NewFile { sha: sha(byte), name: &name, kind: FileKind::Png, size: 1 };
        let at = Timestamp::from_unix_micros(NOW).map_err(|_| RepoError::Corrupt)?;
        reply_files::add_once(&pool, cap, c, file, at, async || Ok::<(), RepoError>(())).await
    };
    id_of(once(&aisha, 1).await?)?;
    assert_eq!(once(&aisha, 1).await?, Added::Already);
    id_of(once(&aisha, 2).await?)?;
    id_of(once(&bilal, 1).await?)?;
    add_at(&pool, &aisha, c, 1, NOW).await?;
    assert_eq!(listed(&pool, &aisha, c).await?.len(), 3, "choisi deux fois par l'agent, joint deux fois");
    Ok(())
}

/// Ajoute un fichier à l'instant `at` (microsecondes), sans rien ranger.
async fn add_at(pool: &PgPool, cap: &CanReply, c: ConversationId, byte: u8, at: i64) -> R<String> {
    let name = FileName::clean(Some("x.png"), FileKind::Png);
    let file = NewFile { sha: sha(byte), name: &name, kind: FileKind::Png, size: 1 };
    let added =
        reply_files::add(pool, cap, c, file, Timestamp::from_unix_micros(at)?, async || Ok::<(), RepoError>(()));
    id_of(added.await?)
}

/// Empreintes (premier octet) des contenus à vérifier à `at`, dans l'ordre.
async fn due_at(pool: &PgPool, at: i64) -> R<Vec<u8>> {
    let due = reply_files::due_cleanups(pool, Timestamp::from_unix_micros(at)?).await?;
    Ok(due.iter().map(|c| c.sha.as_bytes()[0]).collect())
}

const DAY: i64 = 24 * 3_600_000_000;

/// P1-T7d2 : un fichier joint jamais envoyé est effacé après `REPLY_FILE_DRAFT_RETENTION` ; un fichier parti avec sa
/// réponse ou plus récent reste. Son contenu devient à vérifier, tout de suite.
#[tokio::test]
async fn ac_p1_t7_draft_files_expire_after_retention() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let aisha = agent(&admin, AISHA).await?;
    let c = conversation(&admin).await?;
    let pool = app_pool(&admin).await?;
    let old = add_at(&pool, &aisha, c, 1, NOW - 8 * DAY).await?;
    let recent = add_at(&pool, &aisha, c, 2, NOW - 6 * DAY).await?;
    let sent = add_at(&pool, &aisha, c, 3, NOW - 9 * DAY).await?;
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    VALUES ($1::uuid, 'public_reply', $2::uuid, 'x', 'sent') RETURNING id)
         UPDATE reply_files SET message_id = (SELECT id FROM m) WHERE id = $3::uuid",
    )
    .bind(c.to_string())
    .bind(AISHA)
    .bind(&sent)
    .execute(&admin)
    .await?;
    assert!(due_at(&pool, NOW).await?.is_empty());
    assert_eq!(reply_files::expire_drafts(&pool, now()?).await?, 1);
    let left: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM reply_files ORDER BY created_at").fetch_all(&admin).await?;
    assert_eq!(left, [sent, recent]);
    assert!(!left.contains(&old));
    assert_eq!(due_at(&pool, NOW).await?, [1]);
    assert_eq!(reply_files::expire_drafts(&pool, now()?).await?, 0);
    Ok(())
}

/// P1-T7d2 : contenu rangé puis échec avant la ligne (ici `put` écrit puis échoue) : il est à vérifier une fois passé
/// `REPLY_FILE_ORPHAN_GRACE`, jamais avant (un ajout peut encore être en cours). La vérification le supprime s'il ne
/// sert à rien, le garde sinon, et se retire dans les deux cas.
#[tokio::test]
async fn ac_p1_t7_orphan_content_cleaned_after_grace() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let (aisha, bilal) = (agent(&admin, AISHA).await?, agent(&admin, BILAL).await?);
    let c = conversation(&admin).await?;
    let pool = app_pool(&admin).await?;
    let name = FileName::clean(Some("x.png"), FileKind::Png);
    for byte in [4, 5] {
        let file = NewFile { sha: sha(byte), name: &name, kind: FileKind::Png, size: 1 };
        let failed =
            reply_files::add(&pool, &aisha, c, file, now()?, async || Err::<(), RepoError>(RepoError::Corrupt));
        assert!(matches!(failed.await, Err(RepoError::Corrupt)));
    }
    let added = add_at(&pool, &aisha, c, 6, NOW).await?;
    add_at(&pool, &bilal, c, 5, NOW).await?;
    let grace = i64::try_from(limits::REPLY_FILE_ORPHAN_GRACE.as_micros())?;
    assert!(due_at(&pool, NOW + grace - 1).await?.is_empty(), "ajout peut-être en cours");
    assert_eq!(due_at(&pool, NOW + grace).await?, [4, 5], "le fichier bien ajouté n'est pas à vérifier");
    let deleted = RefCell::new(Vec::new());
    for cleanup in reply_files::due_cleanups(&pool, Timestamp::from_unix_micros(NOW + grace)?).await? {
        reply_files::clean_one(&pool, &cleanup, async |sha: RawSha256| {
            deleted.borrow_mut().push(sha.as_bytes()[0]);
            Ok::<(), RepoError>(())
        })
        .await?;
    }
    assert_eq!(*deleted.borrow(), [4], "le contenu 5 sert au fichier du collègue");
    assert!(due_at(&pool, NOW + grace).await?.is_empty());
    assert_eq!(listed(&pool, &aisha, c).await?.len(), 1, "{added}");
    Ok(())
}

/// P1-T7d2 : fichiers effacés en cascade avec leur demande : leurs contenus sont à vérifier, tout de suite.
#[tokio::test]
async fn ac_p1_t7_cascade_deleted_files_cleaned() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let aisha = agent(&admin, AISHA).await?;
    let c = conversation(&admin).await?;
    let pool = app_pool(&admin).await?;
    add_at(&pool, &aisha, c, 8, NOW).await?;
    add_at(&pool, &aisha, c, 9, NOW).await?;
    sqlx::query("DELETE FROM conversations WHERE id = $1::uuid").bind(c.to_string()).execute(&admin).await?;
    let mut due = due_at(&pool, NOW).await?;
    due.sort_unstable();
    assert_eq!(due, [8, 9]);
    Ok(())
}

/// P1-T7d2 : un fichier expiré que l'agent envoie pendant le passage de purge n'est pas effacé. La purge attend le
/// verrou du rattachement, puis relit la ligne : elle porte un message, elle reste (la réponse part avec sa pièce).
#[tokio::test]
async fn ac_p1_t7_draft_purge_spares_file_sent_meanwhile() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let aisha = agent(&admin, AISHA).await?;
    let c = conversation(&admin).await?;
    let pool = app_pool(&admin).await?;
    let file = add_at(&pool, &aisha, c, 1, NOW - 8 * DAY).await?;
    let mut sending = admin.begin().await?;
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    VALUES ($1::uuid, 'public_reply', $2::uuid, 'x', 'queued') RETURNING id)
         UPDATE reply_files SET message_id = (SELECT id FROM m) WHERE id = $3::uuid",
    )
    .bind(c.to_string())
    .bind(AISHA)
    .bind(&file)
    .execute(&mut *sending)
    .await?;
    let purge = {
        let (pool, now) = (pool.clone(), now()?);
        tokio::spawn(async move { reply_files::expire_drafts(&pool, now).await })
    };
    // La purge est arrêtée sur le verrou de la ligne avant que l'envoi ne soit validé.
    let mut waiting = false;
    for _ in 0..200 {
        let blocked: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE 'DELETE FROM reply_files%'")
                .fetch_one(&admin)
                .await?;
        if blocked > 0 {
            waiting = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(waiting, "la purge n'a pas attendu le verrou");
    sending.commit().await?;
    assert_eq!(purge.await??, 0);
    let left: Option<String> = sqlx::query_scalar("SELECT message_id::text FROM reply_files WHERE id = $1::uuid")
        .bind(&file)
        .fetch_optional(&admin)
        .await?
        .flatten();
    assert!(left.is_some(), "le fichier parti avec la réponse est gardé");
    Ok(())
}
