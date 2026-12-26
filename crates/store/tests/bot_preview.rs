//! P5-T5b : ce que l'aperçu du bot lit : les changements en attente, et les copies prêtes des images, dans une limite de poids.

use domain::authz::{CanFollowBot, can_follow_bot};
use domain::role::Role;
use domain::{AgentId, ArticleImageId};
use store::bot_preview::{self, Picture};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const PLAN: &str = r#"{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},{"id":2,"type":"answer","response":"0190a8f0-0000-7000-8000-0000000000f1"}]}],"responses":[]}"#;

fn cap() -> R<CanFollowBot> {
    Ok(can_follow_bot(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?)
}

#[tokio::test]
async fn ac_p5_t5_preview_reads_pending_and_ready_images() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = cap()?;
    let mut conn = pool.acquire().await?;
    assert!(bot_preview::draft(&mut conn, &cap).await?.is_none(), "aucun changement en attente");
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Aïcha', 'agent')",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ('0190a8f0-0000-7000-8000-0000000000f1', 'Accès', 'public', $1::uuid, now(), now())",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
         VALUES (1, 3, 0, 3, 2, $1, $2::uuid, now())",
    )
    .bind(PLAN)
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let ids: Vec<ArticleImageId> = (1..=3)
        .map(|n| ArticleImageId::parse(&format!("0190a8f0-0000-7000-8000-0000000000d{n}")))
        .collect::<Result<_, _>>()?;
    let [first, second, waiting] = ids.as_slice() else { return Err("trois images".into()) };
    for (id, png) in [(first, "abc"), (second, "de")] {
        sqlx::query(
            "INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
             VALUES ($1::uuid, 'ready', convert_to($2, 'UTF8'), 40, 30, $3::uuid, now(), now())",
        )
        .bind(id.as_uuid().to_string())
        .bind(png)
        .bind(AGENT)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO article_images (id, source, author_id, created_at) VALUES ($1::uuid, '\\x01', $2::uuid, now())",
    )
    .bind(waiting.as_uuid().to_string())
    .bind(AGENT)
    .execute(&pool)
    .await?;
    // Les droits de l'application suffisent.
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    // Quelqu'un écrit la réponse citée : l'aperçu n'attend pas.
    let mut writer = pool.begin().await?;
    sqlx::query("SELECT FROM responses FOR UPDATE").execute(&mut *writer).await?;
    let draft = bot_preview::draft(&mut conn, &cap).await?.ok_or("changements en attente")?;
    writer.rollback().await?;
    assert_eq!(draft.responses().len(), 1);
    assert_eq!(draft.draft().graph().flows().len(), 1);
    let picture = |id: &ArticleImageId, png: &str| Picture { id: *id, width: 40, height: 30, png: png.into() };
    for (limit, shown) in [
        (5, vec![picture(first, "abc"), picture(second, "de")]),
        (4, vec![picture(second, "de")]),
        (2, vec![picture(second, "de")]),
        (1, vec![]),
    ] {
        assert_eq!(bot_preview::pictures(&mut conn, &cap, &ids, limit).await?, shown, "{limit}");
    }
    assert_eq!(
        bot_preview::pictures(&mut conn, &cap, &[*second], 5).await?,
        [picture(second, "de")],
        "demandées seulement"
    );
    // Montrée deux fois, écrite deux fois : elle pèse le double.
    let twice = [*second, *second];
    assert_eq!(bot_preview::pictures(&mut conn, &cap, &twice, 4).await?, [picture(second, "de")]);
    assert_eq!(bot_preview::pictures(&mut conn, &cap, &twice, 3).await?, []);
    Ok(())
}
