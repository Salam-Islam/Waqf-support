//! P5-T5c1 : lecture de l'historique du bot. Les versions par pages, ce qu'une version montre, et rien d'une version
//! caviardée, réécrite en base ou illisible.

use domain::authz::{CanFollowBot, can_follow_bot};
use domain::role::Role;
use domain::{AgentId, limits};
use sqlx::PgPool;
use store::bot_history::{self, Kept, Version};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const PLAN: &str = r#"{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},{"id":2,"type":"team"}]}],"responses":[]}"#;

fn cap() -> R<CanFollowBot> {
    Ok(can_follow_bot(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?)
}

/// Les versions `first` à `last`, aux empreintes exactes ; la dernière est désignée.
async fn setup(pool: &PgPool, first: i64, last: i64, texts: &str) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Aïcha', 'agent') ON CONFLICT DO NOTHING")
        .bind(AGENT)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
         SELECT n, 'publish', '{fr}', '', t, c,
                sha256(convert_to('waqf-bot-version/1' || chr(10) || n || chr(10) || 'publish' || chr(10), 'UTF8') || c || convert_to('Note', 'UTF8')),
                'Note', $4::uuid, '2026-12-26 10:05:00Z'
         FROM generate_series($1::bigint, $2::bigint) AS n,
              (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,' || chr(10) || t, 'UTF8')) AS c
               FROM (SELECT $3::text AS t) AS texts) AS content",
    )
    .bind(first)
    .bind(last)
    .bind(texts)
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = $1").bind(last).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_versions_by_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = cap()?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let none = bot_history::versions(&mut conn, &cap, None).await?;
    assert_eq!((none.versions.len(), none.more), (0, false));
    let page = i64::try_from(limits::BOT_HISTORY_PAGE)?;
    setup(&pool, 2, page + 1, PLAN).await?;
    let full = bot_history::versions(&mut conn, &cap, None).await?;
    assert_eq!((full.versions.len(), full.more), (limits::BOT_HISTORY_PAGE, false));
    setup(&pool, page + 2, page + 2, PLAN).await?;
    let first = bot_history::versions(&mut conn, &cap, None).await?;
    assert_eq!((first.versions.len(), first.more), (limits::BOT_HISTORY_PAGE, true));
    let newest = Version {
        number: u64::try_from(page + 2)?,
        origin: "publish".into(),
        languages: vec!["fr".into()],
        note: "Note".into(),
        author: Some("Aïcha".into()),
        approver: None,
        at: "2026-12-26 10:05".into(),
        redacted: false,
        designated: true,
        intact: true,
    };
    assert_eq!(first.versions.first(), Some(&newest));
    assert_eq!(first.versions.iter().filter(|version| version.designated).count(), 1);
    let rest = bot_history::versions(&mut conn, &cap, first.versions.last().map(|last| last.number)).await?;
    assert_eq!((rest.versions.iter().map(|v| v.number).collect::<Vec<_>>(), rest.more), (vec![2], false));
    assert_eq!(bot_history::versions(&mut conn, &cap, Some(u64::MAX)).await?, first);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_only_an_intact_version_is_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = cap()?;
    let mut conn = pool.acquire().await?;
    setup(&pool, 2, 5, PLAN).await?;
    setup(&pool, 6, 6, "{}").await?;
    for absent in [0, 1, 7, u64::MAX] {
        assert_eq!(bot_history::content(&mut conn, &cap, absent).await?, None, "{absent}");
    }
    let Some(Kept::Content(content)) = bot_history::content(&mut conn, &cap, 2).await? else { return Err("2".into()) };
    assert_eq!((content.graph.flows().len(), content.languages.len()), (1, 1));
    let digest: String = sqlx::query_scalar("SELECT encode(content_digest, 'hex') FROM bot_versions WHERE number = 2")
        .fetch_one(&pool)
        .await?;
    assert_eq!(content.digest.to_hex(), digest);
    // Contenu changé, puis note seule changée : chaque empreinte compte.
    sqlx::query("UPDATE bot_versions SET texts = replace(texts, 'Accueil', 'Autre') WHERE number = 3")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE bot_versions SET note = 'Fausse' WHERE number = 4").execute(&pool).await?;
    // 6 : empreintes exactes, contenu qui ne se lit pas.
    for altered in [3, 4, 6] {
        assert_eq!(bot_history::content(&mut conn, &cap, altered).await?, Some(Kept::Unreadable), "{altered}");
    }
    sqlx::query("UPDATE bot_versions SET texts = '', plan = '', note = '', redacted_at = now() WHERE number = 5")
        .execute(&pool)
        .await?;
    assert_eq!(bot_history::content(&mut conn, &cap, 5).await?, Some(Kept::Redacted));
    let list = bot_history::versions(&mut conn, &cap, None).await?;
    let redacted: Vec<u64> =
        list.versions.iter().filter(|version| version.redacted).map(|version| version.number).collect();
    assert_eq!(redacted, [5]);
    // La liste voit une note réécrite ; un texte réécrit se voit à l'ouverture.
    let altered: Vec<u64> = list.versions.iter().filter(|version| !version.intact).map(|v| v.number).collect();
    assert_eq!(altered, [4]);
    Ok(())
}
