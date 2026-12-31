//! P6-T10 : sujets réservés par l'organisation (`store::ai_topics`), au rôle de l'application. Sujets inventés.

use domain::AgentId;
use domain::ai_topics::Topics;
use domain::authz::{CanChangeSettings, can_change_settings};
use domain::limits;
use domain::role::Role;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ai_topics::{TopicsSaveError, load, save};
use store::service_settings::Saved;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn as_app(pool: &PgPool) -> R<PgPool> {
    let role = PgPoolOptions::new().after_connect(|conn, _| {
        Box::pin(async move {
            sqlx::query("SET ROLE app_rw").execute(conn).await?;
            Ok(())
        })
    });
    Ok(role.connect_with((*pool.connect_options()).clone()).await?)
}

async fn admin(pool: &PgPool) -> R<CanChangeSettings> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('amina@example.org', 'Amina', 'admin') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(can_change_settings(&testkit::active_principal(AgentId::parse(&id)?, Role::Admin)?)?)
}

/// Vide au départ ; enregistrée si la page était à jour ; le journal compte les lignes sans les nommer.
#[tokio::test]
async fn ac_p6_t10_topics_saved_and_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (cap, app) = (admin(&pool).await?, as_app(&pool).await?);
    let mut conn = app.acquire().await?;
    assert_eq!(load(&mut conn).await?, (Topics::default(), 0));
    let first = Topics::parse("Dons : don\nTravaux : chantier\nabonnement")?;
    assert_eq!(save(&mut conn, &cap, &first, 0).await?, Saved::Changed);
    assert_eq!(load(&mut conn).await?, (first.clone(), 1));
    assert!(matches!(save(&mut conn, &cap, &Topics::default(), 0).await, Err(TopicsSaveError::Stale)));
    assert_eq!(save(&mut conn, &cap, &first, 1).await?, Saved::Unchanged);
    let next = Topics::parse("Dons : don, remboursement\nabonnement")?;
    assert_eq!(save(&mut conn, &cap, &next, 1).await?, Saved::Changed);
    assert_eq!(load(&mut conn).await?, (next, 2));
    let journal: Vec<String> =
        sqlx::query_scalar("SELECT details::text FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        journal,
        [
            r#"{"setting": "ai_topics", "topics_added": 3, "topics_removed": 0}"#,
            r#"{"setting": "ai_topics", "topics_added": 1, "topics_removed": 2}"#,
        ]
    );
    Ok(())
}

/// Une liste abîmée à la main arrête l'IA : jamais lue comme « rien n'est réservé ». La base borne leur nombre, comme le code.
#[tokio::test]
async fn ac_p6_t10_broken_topics_are_not_ignored() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let set = async |lines: Vec<String>| {
        sqlx::query("UPDATE service_settings SET ai_topics = $1").bind(lines).execute(&pool).await.is_ok()
    };
    assert!(set(vec!["Dons : x".to_owned()]).await);
    assert!(load(&mut *pool.acquire().await?).await.is_err());
    let many = |n: usize| (0..n).map(|k| format!("mot{k}")).collect::<Vec<_>>();
    assert!(set(many(limits::AI_TOPICS_MAX)).await);
    assert!(!set(many(limits::AI_TOPICS_MAX + 1)).await);
    assert!(!set(vec!["Dons : don\nabonnement".to_owned()]).await);
    Ok(())
}
