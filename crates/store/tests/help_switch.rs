//! P2-T37a et P2-T37d : le centre d'aide et le bot montré au public, enregistrés à l'écran, côté base.

use domain::authz::{can_change_sensitive_settings, can_change_settings};
use domain::public_site::{HelpCenter, PublicBot};
use domain::service_settings::ServiceSettings;
use domain::{AgentId, Role};
use store::service_settings::{self, Live, SaveError, Saved};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";

/// P2-T37a : le centre d'aide a sa propre version ; un premier choix compte même à valeur égale, l'ouvrir à tous est au
/// propriétaire, et une lecture tardive ne défait rien.
#[tokio::test]
async fn ac_p2_t37_help_center_saved_stale_and_opened_by_the_owner() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'o@example.org', 'O', 'owner')")
        .bind(OWNER)
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    let who = testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?;
    let (cap, owner) = (can_change_settings(&who)?, can_change_sensitive_settings(&who)?);
    let (live, other) = (Live::new(ServiceSettings::default()), Live::new(ServiceSettings::default()));
    let (off, preview, public) = (HelpCenter::Off, HelpCenter::Preview, HelpCenter::Public);

    let refused = service_settings::save_help_center(&mut conn, (&cap, None), &live, (off, public), 0).await;
    assert!(matches!(refused, Err(SaveError::OwnerOnly)), "{refused:?}");
    // Le fichier l'ouvre déjà : l'enregistrer tel quel n'ouvre rien de plus.
    let same = service_settings::save_help_center(&mut conn, (&cap, None), &live, (public, public), 0).await?;
    assert_eq!((same, live.site().help, live.site().help_version), (Saved::Changed, Some(public), 1));
    let again = service_settings::save_help_center(&mut conn, (&cap, None), &live, (off, public), 1).await?;
    assert_eq!(again, Saved::Unchanged);
    let stale = service_settings::save_help_center(&mut conn, (&cap, None), &live, (off, preview), 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    service_settings::save_help_center(&mut conn, (&cap, None), &live, (off, preview), 1).await?;
    service_settings::save_help_center(&mut conn, (&cap, Some(&owner)), &live, (off, public), 2).await?;
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["help_center public public", "help_center public preview", "help_center preview public"]);

    assert_eq!(other.site().help, None);
    other.hold();
    assert!(other.site().unread, "base muette au démarrage : le public attend la première lecture");
    other.reload(&pool).await?;
    assert!(!other.site().unread);
    assert_eq!((other.site().help, other.site().help_version), (Some(public), 3));
    sqlx::query("UPDATE service_settings SET help_center = 'off', help_version = 2").execute(&pool).await?;
    other.reload(&pool).await?;
    assert_eq!(other.site().help, Some(public), "plus ancienne que la mémoire : ignorée");
    Ok(())
}

/// P2-T37d : le bot montré au public a sa propre version ; l'ouvrir est au propriétaire, le fermer à un administrateur aussi,
/// et une base muette au démarrage n'ouvre rien.
#[tokio::test]
async fn ac_p2_t37_public_bot_saved_stale_and_opened_by_the_owner() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'o@example.org', 'O', 'owner')")
        .bind(OWNER)
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let who = testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?;
    let (cap, owner) = (can_change_settings(&who)?, can_change_sensitive_settings(&who)?);
    let (live, other) = (Live::new(ServiceSettings::default()), Live::new(ServiceSettings::default()));
    let (off, shown) = (PublicBot::Off, PublicBot::Live);

    let refused = service_settings::save_public_bot(&mut conn, (&cap, None), &live, (off, shown), 0).await;
    assert!(matches!(refused, Err(SaveError::OwnerOnly)), "{refused:?}");
    // Le fichier le montre déjà : l'enregistrer tel quel n'ouvre rien de plus.
    let same = service_settings::save_public_bot(&mut conn, (&cap, None), &live, (shown, shown), 0).await?;
    assert_eq!((same, live.site().bot, live.site().bot_version), (Saved::Changed, Some(shown), 1));
    let again = service_settings::save_public_bot(&mut conn, (&cap, None), &live, (off, shown), 1).await?;
    assert_eq!(again, Saved::Unchanged);
    let stale = service_settings::save_public_bot(&mut conn, (&cap, None), &live, (off, off), 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    service_settings::save_public_bot(&mut conn, (&cap, None), &live, (off, off), 1).await?;
    // Enregistré éteint, le fichier du serveur ne compte plus.
    let refused = service_settings::save_public_bot(&mut conn, (&cap, None), &live, (shown, shown), 2).await;
    assert!(matches!(refused, Err(SaveError::OwnerOnly)), "{refused:?}");
    service_settings::save_public_bot(&mut conn, (&cap, Some(&owner)), &live, (off, shown), 2).await?;
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["public_bot live live", "public_bot live off", "public_bot off live"]);

    other.reload(&pool).await?;
    assert_eq!((other.site().bot, other.site().bot_version), (Some(shown), 3));
    sqlx::query("UPDATE service_settings SET public_bot = 'off', public_bot_version = 2").execute(&pool).await?;
    other.reload(&pool).await?;
    assert_eq!(other.site().bot, Some(shown), "plus ancienne que la mémoire : ignorée");
    for bad in ["public_bot = 'example'", "public_bot = NULL", "public_bot_version = 0"] {
        let sql = format!("UPDATE service_settings SET {bad}");
        assert!(sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.is_err(), "{bad}");
    }
    Ok(())
}
