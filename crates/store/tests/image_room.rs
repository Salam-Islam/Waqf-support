//! P2-T58 (F-ADMIN-1) : place des images gardées, réglée par l'équipe. Données inventées.

use domain::authz::{CanChangeSettings, can_change_settings};
use domain::service_settings::ImageRoom;
use domain::{AgentId, Role};
use sqlx::PgPool;
use store::service_settings::{SaveError, Saved, image_room, save_image_room};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn admin(pool: &PgPool) -> R<CanChangeSettings> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'admin') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(can_change_settings(&testkit::active_principal(AgentId::parse(&id)?, Role::Admin)?)?)
}

#[tokio::test]
async fn ac_p2_t58_image_room_saved_once_and_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = admin(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    assert_eq!(image_room(&mut *conn).await?, (ImageRoom::default(), 0));
    let new = ImageRoom::from_values([2_000, 100])?;
    assert_eq!(save_image_room(&mut conn, &cap, new, 0).await?, Saved::Changed);
    assert_eq!(image_room(&mut *conn).await?, (new, 1));
    assert!(matches!(save_image_room(&mut conn, &cap, ImageRoom::default(), 0).await, Err(SaveError::Stale)));
    assert_eq!(save_image_room(&mut conn, &cap, new, 1).await?, Saved::Unchanged);
    assert_eq!(image_room(&mut *conn).await?, (new, 1));
    let lines: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'settings.changed'")
            .fetch_all(&pool)
            .await?;
    assert_eq!(lines, [serde_json::json!({ "setting": "library_images", "from": 1_000, "to": 2_000 })]);
    for wrong in ["library_images = 99", "library_images = 3001", "person_images = 9", "person_images = 3001"] {
        let sql = format!("UPDATE service_settings SET {wrong}");
        let refused = sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await;
        assert!(refused.is_err(), "{wrong}");
    }
    Ok(())
}
