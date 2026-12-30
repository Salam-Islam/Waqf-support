//! P2-T35b : le logo de l'organisation en base : envoyé, copié, choisi, retiré. Images inventées.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::article_image::{ArticleImageFile, Refusal};
use domain::authz::{CanChangeSettings, can_change_settings};
use domain::service_settings::ServiceSettings;
use domain::{AgentId, ArticleImageId, Role, Timestamp, limits};
use sqlx::PgPool;
use store::service_settings::logo::{Candidate, add_logo, logo, logo_candidate, logo_png, save_logo};
use store::service_settings::{Live, SaveError, Saved};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ONE: &str = "0190a8f0-0000-7000-8000-00000000000a";
const TWO: &str = "0190a8f0-0000-7000-8000-00000000000b";

async fn admin(pool: &PgPool, id: &str) -> R<CanChangeSettings> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', 'admin')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(can_change_settings(&testkit::active_principal(AgentId::parse(id)?, Role::Admin)?)?)
}

/// Un logo envoyé, puis copié en `png`.
async fn copied(pool: &PgPool, cap: &CanChangeSettings, png: &[u8]) -> R<ArticleImageId> {
    let id = sent(pool, cap).await?;
    sqlx::query(
        "UPDATE article_images SET state = 'ready', source = NULL, png = $2, width = 3, height = 2, settled_at = now()
         WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(png)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn sent(pool: &PgPool, cap: &CanChangeSettings) -> R<ArticleImageId> {
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    let mut conn = pool.acquire().await?;
    Ok(add_logo(&mut conn, cap, &file, Timestamp::from_unix_micros(1_798_000_000_000_001)?).await?)
}

/// AC-ADMIN-3-3 : seule la copie est gardée, et seulement une fois choisie ; page périmée refusée ; le journal dit le changement.
#[tokio::test]
async fn ac_p2_t35_logo_chosen_replaced_and_removed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = admin(&pool, ONE).await?;
    let (live, other) = (Live::new(ServiceSettings::default()), Live::new(ServiceSettings::default()));
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let first = copied(&pool, &cap, b"un").await?;
    assert_eq!(logo_candidate(&mut *conn, &cap, first).await?, Some(Candidate::Ready(b"un".to_vec())));
    assert_eq!((logo(&mut *conn).await?, live.logo()), ((false, 0), None), "envoyé, pas choisi");
    assert_eq!(logo_png(&mut *conn, 0).await?, None);
    assert_eq!(save_logo(&mut conn, &cap, &live, None, 0).await?, Saved::Unchanged);

    assert_eq!(save_logo(&mut conn, &cap, &live, Some(first), 0).await?, Saved::Changed);
    assert_eq!((logo(&mut *conn).await?, live.logo(), other.logo()), ((true, 1), Some(1), None));
    other.reload(&pool).await?;
    assert_eq!(other.logo(), Some(1));
    assert_eq!(logo_png(&mut *conn, 1).await?.as_deref(), Some(&b"un"[..]));
    // La file peut l'effacer : le logo reste.
    sqlx::query("DELETE FROM article_images").execute(&pool).await?;

    let second = copied(&pool, &cap, b"deux").await?;
    for (new, seen) in [(Some(second), 0), (None, 0)] {
        let stale = save_logo(&mut conn, &cap, &live, new, seen).await;
        assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    }
    save_logo(&mut conn, &cap, &live, Some(second), 1).await?;
    assert_eq!(logo_png(&mut *conn, 1).await?, None, "l'ancienne adresse ne mène plus à rien");
    assert_eq!(logo_png(&mut *conn, 2).await?.as_deref(), Some(&b"deux"[..]));
    assert_eq!(save_logo(&mut conn, &cap, &live, None, 2).await?, Saved::Changed);
    assert_eq!((logo(&mut *conn).await?, live.logo()), ((false, 3), None));
    let entries: Vec<String> =
        sqlx::query_scalar("SELECT details::text FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert_eq!(entries, vec![r#"{"setting": "logo"}"#.to_owned(); 3]);
    Ok(())
}

/// Un envoi pas prêt, refusé, trop lourd ou d'une autre personne ne devient pas le logo.
#[tokio::test]
async fn ac_p2_t35_logo_only_from_a_ready_own_image() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (cap, other) = (admin(&pool, ONE).await?, admin(&pool, TWO).await?);
    let live = Live::new(ServiceSettings::default());
    let mut conn = pool.acquire().await?;
    let theirs = copied(&pool, &other, b"un").await?;
    let heavy = copied(&pool, &cap, &vec![1; limits::LOGO_MAX_BYTES + 1]).await?;
    let unreadable = sent(&pool, &cap).await?;
    sqlx::query("UPDATE article_images SET state = 'refused', source = NULL, refusal = 'unreadable', settled_at = now() WHERE state = 'pending'")
        .execute(&pool)
        .await?;
    let pending = sent(&pool, &cap).await?;
    let unknown = ArticleImageId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    for (id, expected) in [
        (theirs, None),
        (unknown, None),
        (heavy, Some(Candidate::Refused(Refusal::TooHeavy))),
        (unreadable, Some(Candidate::Refused(Refusal::Unreadable))),
        (pending, Some(Candidate::Pending)),
    ] {
        assert_eq!(logo_candidate(&mut *conn, &cap, id).await?, expected);
        let refused = save_logo(&mut conn, &cap, &live, Some(id), 0).await;
        assert!(matches!(refused, Err(SaveError::Stale)), "{refused:?}");
    }
    assert_eq!((logo(&mut *conn).await?, live.logo()), ((false, 0), None));
    // Au plus lourd permis, il passe ; la base tient la même borne.
    let fits = copied(&pool, &cap, &vec![1; limits::LOGO_MAX_BYTES]).await?;
    assert_eq!(save_logo(&mut conn, &cap, &live, Some(fits), 0).await?, Saved::Changed);
    for bad in [Vec::new(), vec![1_u8; limits::LOGO_MAX_BYTES + 1]] {
        let written = sqlx::query("UPDATE service_settings SET logo = $1").bind(bad).execute(&pool).await;
        assert_eq!(sqlstate(written)?.as_deref(), Some(CHECK_VIOLATION));
    }
    // Le rôle de lecture ne le change pas.
    let write = "UPDATE service_settings SET logo = NULL";
    for (role, expected) in [("app_ro", Some(INSUFFICIENT_PRIVILEGE)), ("app_rw", None)] {
        assert_eq!(as_role(&mut conn, role, write).await?.as_deref(), expected, "{role}");
    }
    Ok(())
}
