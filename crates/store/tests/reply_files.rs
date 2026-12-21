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
#[sqlx::test]
async fn ac_p1_t7_reply_files_added_listed_removed(admin: PgPool) -> R {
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
#[sqlx::test]
async fn ac_p1_t7_reply_files_bounded(admin: PgPool) -> R {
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
    Ok(())
}

/// Un contenu reste dans le stockage tant qu'un autre fichier de réponse ou une pièce jointe reçue l'utilise ; la purge
/// des pièces reçues expirées ne supprime pas un contenu joint à une réponse.
#[sqlx::test]
async fn ac_p1_t7_reply_file_content_kept_while_used(admin: PgPool) -> R {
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
    attachments::purge_rendered_one(&pool, &expired, async || {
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

/// Des ajouts simultanés du même agent sur la même demande (deux onglets, double dépôt) ne dépassent jamais la borne :
/// ils passent un par un sous le verrou du lot.
#[sqlx::test]
async fn ac_p1_t7_reply_files_bounded_under_concurrency(admin: PgPool) -> R {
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
