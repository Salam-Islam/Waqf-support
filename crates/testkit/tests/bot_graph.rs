//! Les petits graphes d'essai (P5-T3e) : rien de perdu en route, et le geste vise le bon bloc.

use domain::Locale;
use domain::bot::Label;
use domain::bot::graph::{Block, BlockKind, GraphOp};
use testkit::bot::{relabel, single_flow, small};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn ac_p5_t3_test_graph_keeps_every_block() -> TestResult {
    let kinds = vec![BlockKind::Start { next: None }, BlockKind::Team, BlockKind::Team];
    let draft = single_flow(kinds.clone())?;
    let blocks: &[Block] = &draft.graph().flows()[0].blocks;
    assert_eq!(blocks.iter().map(|b| b.id.get()).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(blocks.iter().map(|b| b.kind.clone()).collect::<Vec<_>>(), kinds);
    Ok(())
}

#[test]
fn ac_p5_t3_test_relabel_targets_named_button() -> TestResult {
    let draft = small("0190a0b0-0000-7000-8000-000000000001")?;
    let GraphOp::SetBlock { id, kind: BlockKind::Buttons { buttons, .. } } = relabel(&draft, 2, 1, "Autre sujet")?
    else {
        return Err("le geste doit viser le bloc à boutons".into());
    };
    assert_eq!(id.get(), 2);
    let fr = Locale::parse("fr")?;
    let labels: Vec<_> = buttons.iter().map(|b| b.label.entries().to_vec()).collect();
    assert_eq!(labels, [vec![(fr, Label::parse("Connexion")?)], vec![(fr, Label::parse("Autre sujet")?)]]);
    Ok(())
}

/// `signed` pose la session et sa signature ; signer de nouveau la même session remplace le jeton.
#[tokio::test]
async fn ac_p5_t3_signed_session_written() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    let agent = "0190a8f0-0000-7000-8000-00000000000a";
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(agent)
        .execute(&pool)
        .await?;
    for token in [[1_u8; 32], [2; 32]] {
        testkit::bot::signed(&pool, agent, &[9; 32], &token, 1_796_205_600_000_000).await?;
        let found: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT reauth_token_hash FROM sessions WHERE reauth_at = created_at")
                .fetch_all(&pool)
                .await?;
        assert_eq!(found, [token.to_vec()]);
    }
    Ok(())
}

/// `delay` coche le délai de sécurité et pose les deux protections demandées (P5-T17b).
#[tokio::test]
async fn ac_p5_t17_test_delay_is_ticked() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::bot::delay(&pool, 5, "always").await?;
    let found: (bool, Option<i32>, Option<String>) =
        sqlx::query_as("SELECT bot_lockout_on, bot_lockout_hours, bot_second_person FROM service_settings")
            .fetch_one(&pool)
            .await?;
    assert_eq!(found, (true, Some(5), Some("always".to_owned())));
    Ok(())
}

/// Le bot posé en base est en marche, et la marque rendue est celle de sa version.
#[tokio::test]
async fn ac_p5_t4_test_bot_runs_with_its_mark() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    runs_with(&pool, testkit::bot::raw_running(&pool).await?).await
}

/// De même pour celui qui pose des questions.
#[tokio::test]
async fn ac_p5_t15_test_bot_asks_with_its_mark() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    runs_with(&pool, testkit::bot::raw_asking(&pool).await?).await
}

/// De même pour celui qui range une idée : sa liste existe.
#[tokio::test]
async fn ac_p5_t16_test_bot_lists_with_its_mark() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    runs_with(&pool, testkit::bot::raw_listing(&pool).await?).await?;
    let lists: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_lists WHERE id = $1::uuid")
        .bind(testkit::bot::LIST)
        .fetch_one(&pool)
        .await?;
    assert_eq!(lists, 1);
    Ok(())
}

/// De même pour celui qui classe : ce qu'il pose existe, et ses blocs se lisent.
#[tokio::test]
async fn ac_p5_t15_test_bot_files_with_its_mark() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    runs_with(&pool, testkit::bot::raw_filing(&pool).await?).await?;
    let known: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM tags WHERE id = $1::uuid), (SELECT count(*) FROM catalogue_items WHERE slug = 'horloge')",
    )
    .bind(testkit::bot::FILED_TAG)
    .fetch_one(&pool)
    .await?;
    assert_eq!(known, (1, 1));
    Ok(())
}

async fn runs_with(pool: &sqlx::PgPool, mark: String) -> TestResult {
    let found: (i64, String, String) = sqlx::query_as(
        "SELECT l.version, l.state, left(encode(v.record_digest, 'hex'), 16) FROM bot_live l JOIN bot_versions v ON v.number = l.version",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(found, (1, "running".to_owned(), mark));
    Ok(())
}

/// P5-T15f : une image de test est prête, à son auteur et à sa date ; le bloc la nomme et mène où l'on dit.
#[tokio::test]
async fn ac_p5_t15_test_image_is_ready() -> TestResult {
    const IMAGE: &str = "0193b5f0-0000-7000-8000-0000000000e1";
    let (pool, _db) = testkit::db::fresh().await?;
    let agent = "0190a8f0-0000-7000-8000-00000000000a";
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(agent)
        .execute(&pool)
        .await?;
    testkit::bot::stored_image(&pool, IMAGE, agent, b"copie", 1_796_205_600_000_000).await?;
    let found: (String, Vec<u8>, String, i64) = sqlx::query_as(
        "SELECT state::text, png, author_id::text, extract(epoch FROM created_at)::bigint FROM article_images WHERE id = $1::uuid",
    )
    .bind(IMAGE)
    .fetch_one(&pool)
    .await?;
    assert_eq!(found, ("ready".to_owned(), b"copie".to_vec(), agent.to_owned(), 1_796_205_600));
    let fr = Locale::parse("fr")?;
    let kind = testkit::bot::image(&[fr], IMAGE, "Écran", 3)?;
    let (image, text) = kind.picture().ok_or("aucune image")?;
    assert_eq!((image.as_uuid().to_string().as_str(), text.get(&fr).map(|t| t.as_str())), (IMAGE, Some("Écran")));
    assert_eq!(kind.exits(), [Some(domain::bot::graph::BlockId::new(3)?)]);
    Ok(())
}
