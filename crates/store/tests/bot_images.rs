//! P5-T15f : images du bot dans la bibliothèque du centre d'aide (F-BOT-15) : prêtes avant la mise en ligne,
//! gardées pour les changements en attente et leurs gestes, publiques avec la version en marche. Textes inventés.

use domain::article_image::ArticleImageFile;
use domain::authz::{CanEditBot, can_add_images, can_edit_bot};
use domain::bot::graph::{BlockId, BlockKind, GraphDraft, GraphOp};
use domain::bot::graph_ready::{GraphCode, GraphPlace};
use domain::response::AllowedLinks;
use domain::role::Role;
use domain::{AgentId, ArticleImageId, BotOpId, Locale, Timestamp, limits};
use sqlx::{PgConnection, PgPool};
use store::article_images::{self, Open, for_public, is_public, purge_unused};
use store::articles::ArticlesError;
use store::bot::{self, BotStoreError};
use store::{bot_live, bot_review};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const SHOWN: &str = "0193b5f0-0000-7000-8000-0000000000e1";
const OTHER: &str = "0193b5f0-0000-7000-8000-0000000000e2";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

fn editor() -> R<CanEditBot> {
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?)
}

fn fr() -> R<[Locale; 1]> {
    Ok([Locale::parse("fr")?])
}

/// Début (1), l'image `SHOWN` (2), équipe (3).
fn plan() -> R<GraphDraft> {
    testkit::bot::single_flow(vec![
        BlockKind::Start { next: Some(BlockId::new(2)?) },
        testkit::bot::image(&fr()?, SHOWN, "Écran d'accueil", 3)?,
        BlockKind::Team,
    ])
}

/// Ce plan en attente, et deux images prêtes.
async fn setup(pool: &PgPool) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(pool)
        .await?;
    for id in [SHOWN, OTHER] {
        testkit::bot::stored_image(pool, id, KB, b"copie", NOW).await?;
    }
    bot::start(&mut *pool.acquire().await?, &editor()?, op(1)?, &plan()?, now()?).await?;
    Ok(())
}

async fn first(conn: &mut PgConnection) -> R<Result<u64, BotStoreError>> {
    let seen = bot_review::review(conn, &fr()?, &AllowedLinks::default()).await?.digest.ok_or("pas prêt")?;
    Ok(bot_review::first_version(conn, &fr()?, &seen, &AllowedLinks::default(), now()?).await)
}

/// Sans copie prête (en attente, refusée, effacée), le bloc est à reprendre et rien ne part en ligne.
#[tokio::test]
async fn ac_p5_t15_review_needs_a_ready_image() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let seen = bot_review::review(&mut conn, &fr()?, &AllowedLinks::default()).await?;
    let digest = seen.digest.ok_or("pas prêt")?;
    assert_eq!(seen.findings, []);
    sqlx::query("ALTER TABLE article_images DISABLE TRIGGER USER").execute(&pool).await?;
    for sql in [
        "UPDATE article_images SET state = 'pending', source = 'x', png = NULL, width = NULL, height = NULL, settled_at = NULL",
        "UPDATE article_images SET state = 'refused', source = NULL, refusal = 'unreadable', settled_at = now()",
        "DELETE FROM article_images",
    ] {
        sqlx::query(sql).execute(&pool).await?;
        let found = bot_review::review(&mut conn, &fr()?, &AllowedLinks::default()).await?;
        let codes: Vec<_> = found.findings.iter().map(|f| (f.code, f.place)).collect();
        assert_eq!(codes, [(GraphCode::ImageUnavailable, GraphPlace::Block(BlockId::new(2)?))], "{sql}");
        assert!(found.digest.is_none());
        let sent = bot_review::first_version(&mut conn, &fr()?, &digest, &AllowedLinks::default(), now()?).await;
        assert_eq!(sent, Err(BotStoreError::NotReady), "{sql}");
    }
    Ok(())
}

/// Image effacée entre la relecture et l'écriture de la version : le refus dit « pas prêt », comme la relecture suivante.
#[tokio::test]
async fn ac_p5_t15_image_removed_while_publishing_is_not_ready() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(first(&mut *pool.acquire().await?).await?, Ok(1));
    let gone = "INSERT INTO bot_version_images (version, image_id) VALUES (1, $1::uuid)";
    let refused = sqlx::query(gone).bind(KB).execute(&pool).await.err().ok_or("lien accepté")?;
    assert_eq!(BotStoreError::from(refused), BotStoreError::NotReady);
    Ok(())
}

/// Les changements en attente gardent leur image, puis les gestes qu'on peut encore annuler ; l'autre part.
#[tokio::test]
async fn ac_p5_t15_image_kept_for_pending_changes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let due = now()?.checked_add(limits::ARTICLE_IMAGE_UNUSED_AFTER)?;
    let left = async || sqlx::query_scalar::<_, String>("SELECT id::text FROM article_images").fetch_all(&pool).await;
    assert_eq!(purge_unused(&pool, due).await?, 1);
    assert_eq!(left().await?, [SHOWN], "changements en attente");
    let text = testkit::bot::message(&fr()?, "Sans image")?;
    let swap =
        GraphOp::SetBlock { id: BlockId::new(2)?, kind: BlockKind::Message { text, next: Some(BlockId::new(3)?) } };
    bot::apply(&mut *pool.acquire().await?, &editor()?, op(2)?, 0, swap, now()?).await?;
    assert_eq!(purge_unused(&pool, due).await?, 0, "geste annulable");
    sqlx::query("DELETE FROM bot_draft_ops").execute(&pool).await?;
    assert_eq!(purge_unused(&pool, due).await?, 1);
    Ok(())
}

/// Le public voit l'image de la version en marche, et elle seule : ni bot arrêté, ni bot éteint au réglage, ni base
/// restaurée ailleurs, ni ancienne version.
#[tokio::test]
async fn ac_p5_t15_image_public_with_the_running_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let (shown, other) = (ArticleImageId::parse(SHOWN)?, ArticleImageId::parse(OTHER)?);
    let both = Open { help: true, bot: true };
    let bot = Open { help: false, bot: true };
    let sees = async |conn: &mut PgConnection, id, open| -> R<bool> {
        let seen = is_public(conn, id, open, now()?).await?;
        assert_eq!(for_public(conn, id, open, now()?).await?.is_some(), seen);
        Ok(seen)
    };
    assert!(!sees(&mut conn, shown, both).await?, "changements en attente seulement");
    assert_eq!(first(&mut conn).await?, Ok(1));
    bot_live::check_instance(&mut conn, now()?).await?;
    assert!(!sees(&mut conn, shown, both).await?, "arrêté");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let mut reader = pool.acquire().await?;
    let served = bot_live::load_running(&mut conn, &mut reader, &AllowedLinks::default(), now()?).await?;
    let sizes: Vec<_> = served.ok_or("rien de servi")?.sizes.into_iter().collect();
    assert_eq!(sizes, [(shown, (3, 2))], "place réservée dans la page");
    for (id, open, seen) in [
        (shown, both, true),
        (shown, bot, true),
        (shown, Open { help: true, bot: false }, false),
        (shown, Open { help: false, bot: false }, false),
        (other, both, false),
    ] {
        assert_eq!(sees(&mut conn, id, open).await?, seen, "{open:?}");
    }
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert!(!sees(&mut conn, shown, bot).await?, "base restaurée");
    bot_live::check_instance(&mut conn, now()?).await?;
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, note, author_id, op_id, created_at)
         VALUES (2, 'publish', '{fr}', 'x', sha256('a'), sha256('b'), 'N', $1::uuid, $1::uuid, now())",
    )
    .bind(KB)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = 2, state = 'running', stop_reason = NULL").execute(&pool).await?;
    assert!(!sees(&mut conn, shown, bot).await?, "ancienne version");
    // Une panne se dit : elle ne passe pas pour une image cachée.
    sqlx::query("ALTER TABLE bot_live RENAME TO bot_ailleurs").execute(&pool).await?;
    assert_eq!(
        is_public(&mut conn, shown, bot, now()?).await.err(),
        Some(store::articles::ArticlesError::Database { code: Some("42P01".to_owned()) })
    );
    Ok(())
}

/// P2-T58 : les images du bot (changements en attente, geste annulable, version) ne comptent pas pour la personne qui les a envoyées.
#[tokio::test]
async fn ac_p2_t58_bot_images_not_counted_for_their_author() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sqlx::query("UPDATE service_settings SET person_images = 10").execute(&pool).await?;
    let cap = can_add_images(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    // `OTHER` et `others` images que rien ne montre, puis un envoi.
    let sent = async |others: i32| -> R<Result<ArticleImageId, ArticlesError>> {
        sqlx::query("DELETE FROM article_images WHERE state <> 'ready'").execute(&pool).await?;
        sqlx::query(
            "INSERT INTO article_images (state, refusal, author_id, created_at, settled_at)
             SELECT 'refused', 'unreadable', $1::uuid, now(), now() FROM generate_series(1, $2)",
        )
        .bind(KB)
        .bind(others)
        .execute(&pool)
        .await?;
        Ok(article_images::add(&mut *pool.acquire().await?, &cap, &file, now()?).await)
    };
    assert!(sent(8).await?.is_ok(), "changements en attente");
    assert_eq!(sent(9).await?, Err(ArticlesError::TooManyOwn));
    let text = testkit::bot::message(&fr()?, "Sans image")?;
    let swap =
        GraphOp::SetBlock { id: BlockId::new(2)?, kind: BlockKind::Message { text, next: Some(BlockId::new(3)?) } };
    bot::apply(&mut *pool.acquire().await?, &editor()?, op(2)?, 0, swap, now()?).await?;
    assert!(sent(8).await?.is_ok(), "geste annulable");
    sqlx::query("DELETE FROM bot_draft_ops").execute(&pool).await?;
    assert_eq!(sent(8).await?, Err(ArticlesError::TooManyOwn));
    assert_eq!(first(&mut *pool.acquire().await?).await?, Ok(1));
    sqlx::query("INSERT INTO bot_version_images (version, image_id) VALUES (1, $1::uuid)")
        .bind(SHOWN)
        .execute(&pool)
        .await?;
    assert!(sent(8).await?.is_ok(), "version mise en ligne");
    Ok(())
}
