//! Blocs déplacés à la main (P5-T7, BOT §16) : gardés à part, sans toucher au contenu du bot.

use std::error::Error;

use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::BlockId;
use domain::{AgentId, limits};
use sqlx::PgPool;
use store::bot::BotStoreError;
use store::bot_layout::{self, Offset, Offsets};

type R<T = ()> = Result<T, Box<dyn Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-000000000001";

fn at(places: &[(u32, i32, i32)]) -> R<Offsets> {
    places.iter().map(|(id, x, y)| Ok((BlockId::new(*id)?, Offset::new(*x, *y).ok_or("hors du dessin")?))).collect()
}

fn editor() -> R<CanEditBot> {
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(AGENT)?, domain::Role::Admin)?)?)
}

/// Deux blocs, les numéros 1 et 2.
async fn draft(pool: &PgPool) -> R {
    sqlx::raw_sql(
        r#"INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-000000000001', 'a@example.org', 'Aïcha', 'admin');
        INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 7, 3, 2,
        '{"format": 3, "responses": [], "flows": [{"id": 1, "name": "A", "kind": "default", "blocks": [{"id": 1, "type": "start", "next": 2}, {"id": 2, "type": "team"}]}]}',
        '0190a8f0-0000-7000-8000-000000000001', now())"#
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ac_p5_t7_layout_outside_digest() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    let who = editor()?;
    assert!(matches!(bot_layout::set(&mut conn, &who, &at(&[(1, 8, 8)])?).await, Err(BotStoreError::NoDraft)));
    draft(&pool).await?;
    let whole = "SELECT row_to_json(d)::text FROM bot_draft d";
    let before: String = sqlx::query_scalar(whole).fetch_one(&pool).await?;
    bot_layout::set(&mut conn, &who, &at(&[(1, -8, 16), (2, 0, 40)])?).await?;
    assert_eq!(bot_layout::all(&mut conn).await?, at(&[(1, -8, 16), (2, 0, 40)])?);
    // Rendu à sa place, l'autre plus loin ; rejoué, rien ne change.
    for _ in 0..2 {
        bot_layout::set(&mut conn, &who, &at(&[(1, 0, 0), (2, 8, 0)])?).await?;
        assert_eq!(bot_layout::all(&mut conn).await?, at(&[(2, 8, 0)])?);
    }
    // Un bloc retiré entre-temps est passé ; s'il n'en reste aucun, la page est périmée.
    bot_layout::set(&mut conn, &who, &at(&[(2, 0, 16), (3, 8, 8)])?).await?;
    assert_eq!(bot_layout::all(&mut conn).await?, at(&[(2, 0, 16)])?);
    assert!(matches!(bot_layout::set(&mut conn, &who, &at(&[(3, 8, 8)])?).await, Err(BotStoreError::Conflict)));
    // Ni révision, ni date, ni geste.
    let after: String = sqlx::query_scalar(whole).fetch_one(&pool).await?;
    assert_eq!(before, after);
    let gestures: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft_ops").fetch_one(&pool).await?;
    assert_eq!(gestures, 0);
    Ok(())
}

/// Les places de blocs retirés restent, pour « Annuler », puis s'en vont quand il y en a trop.
#[tokio::test]
async fn ac_p5_t7_layout_stays_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    draft(&pool).await?;
    let mut conn = pool.acquire().await?;
    let count = || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM bot_layout").fetch_one(&pool);
    let most = i64::try_from(limits::BOT_BLOCKS_MAX)?;
    sqlx::query("INSERT INTO bot_layout (block, x, y) SELECT n, 8, 8 FROM generate_series(10, 8 + $1) n")
        .bind(most)
        .execute(&pool)
        .await?;
    bot_layout::set(&mut conn, &editor()?, &at(&[(1, 8, 8)])?).await?;
    assert_eq!(count().await?, most);
    bot_layout::set(&mut conn, &editor()?, &at(&[(2, 8, 8)])?).await?;
    assert_eq!(count().await?, 2);
    let far = i32::try_from(limits::BOT_LAYOUT_OFFSET_MAX)?;
    bot_layout::set(&mut conn, &editor()?, &at(&[(1, far, -far)])?).await?;
    let kept = bot_layout::all(&mut conn).await?.get(&BlockId::new(1)?).map(|offset| (offset.x(), offset.y()));
    assert_eq!(kept, Some((far, -far)));
    assert!(Offset::new(far + 1, 0).is_none() && Offset::new(0, -far - 1).is_none());
    Ok(())
}
