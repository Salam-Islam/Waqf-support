//! P1-T11c : présence sur une demande (« X consulte », « X écrit… »). Un battement vaut 30 s ; l'agent ne se voit pas
//! lui-même ; une ligne expirée est effacée par les battements suivants. Horloge simulée, données inventées.

use domain::presence::PresenceKind;
use domain::{AgentId, ConversationId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::presence::{Present, beat, others};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;

fn at(offset_s: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + offset_s * 1_000_000)?)
}

async fn agent(pool: &PgPool, n: u8, name: &str, active: bool) -> TestResult<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, disabled_at)
         VALUES ($1, $2, 'agent', CASE WHEN $3 THEN NULL ELSE now() END) RETURNING id::text",
    )
    .bind(format!("a{n}@example.org"))
    .bind(name)
    .bind(active)
    .fetch_one(pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

async fn conversation(pool: &PgPool) -> TestResult<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', now() FROM c RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

/// Le pool tel que l'application le verra : chaque connexion agit en `app_rw`.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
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

fn present(name: &str, kind: PresenceKind) -> (String, PresenceKind) {
    (name.to_owned(), kind)
}

fn seen(list: Vec<Present>) -> Vec<(String, PresenceKind)> {
    list.into_iter().map(|p| (p.name, p.kind)).collect()
}

/// Visible 30 s après le dernier battement, plus à 30 s pile ; un nouveau battement prolonge et change le type ;
/// l'agent ne se voit pas ; un agent désactivé n'est plus nommé ; une autre demande ne voit rien.
#[tokio::test]
async fn ac_p1_t11_presence_expires_after_30s() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (me, amina) = (agent(&pool, 1, "Moi", true).await?, agent(&pool, 2, "Amina", true).await?);
    let (conv, elsewhere) = (conversation(&pool).await?, conversation(&pool).await?);

    beat(&app, conv, amina, PresenceKind::Viewing, at(0)?).await?;
    beat(&app, conv, me, PresenceKind::Composing, at(0)?).await?;
    assert_eq!(seen(others(&app, conv, me, at(29)?).await?), vec![present("Amina", PresenceKind::Viewing)]);
    assert_eq!(others(&app, conv, me, at(30)?).await?, vec![], "expirée à 30 s");
    assert_eq!(others(&app, elsewhere, me, at(1)?).await?, vec![]);
    assert_eq!(seen(others(&app, conv, amina, at(1)?).await?), vec![present("Moi", PresenceKind::Composing)]);

    beat(&app, conv, amina, PresenceKind::Composing, at(20)?).await?;
    assert_eq!(seen(others(&app, conv, me, at(49)?).await?), vec![present("Amina", PresenceKind::Composing)]);
    beat(&app, conv, amina, PresenceKind::Viewing, at(40)?).await?;
    assert_eq!(seen(others(&app, conv, me, at(41)?).await?), vec![present("Amina", PresenceKind::Viewing)]);

    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(amina.as_uuid().to_string())
        .execute(&pool)
        .await?;
    assert_eq!(others(&app, conv, me, at(41)?).await?, vec![], "agent désactivé");
    Ok(())
}

/// Ceux qui écrivent d'abord, puis par nom ; au plus `PRESENCE_SHOWN_MAX`. Un battement efface les lignes expirées
/// (au plus `PRESENCE_PURGE_MAX`), sur toutes les demandes.
#[tokio::test]
async fn ac_p1_t11_presence_ordered_bounded_and_purged() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let me = agent(&pool, 0, "Moi", true).await?;
    let conv = conversation(&pool).await?;
    let shown = usize::from(limits::PRESENCE_SHOWN_MAX);
    for n in 1..=u8::try_from(shown + 2)? {
        let kind = if n == 7 { PresenceKind::Composing } else { PresenceKind::Viewing };
        beat(&app, conv, agent(&pool, n, &format!("Agent {n:02}"), true).await?, kind, at(0)?).await?;
    }
    let names = seen(others(&app, conv, me, at(1)?).await?);
    assert_eq!(names.len(), shown);
    assert_eq!(names.first(), Some(&present("Agent 07", PresenceKind::Composing)));
    assert_eq!(names.get(1), Some(&present("Agent 01", PresenceKind::Viewing)));

    let count = || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM presence").fetch_one(&pool);
    assert_eq!(count().await?, i64::try_from(shown + 2)?);
    let other = conversation(&pool).await?;
    beat(&app, other, me, PresenceKind::Viewing, at(30)?).await?;
    assert_eq!(count().await?, 1, "les présences expirées sont effacées");

    // Au-delà de `PRESENCE_PURGE_MAX` lignes expirées, un battement n'en efface que `PRESENCE_PURGE_MAX`.
    let purge = i64::from(limits::PRESENCE_PURGE_MAX);
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    SELECT 'p' || g || '@example.org', 'P' || g, 'agent' FROM generate_series(1, $1::bigint) g
                    RETURNING id)
         INSERT INTO presence (conversation_id, agent_id, kind, expires_at)
         SELECT $2::uuid, a.id, 'viewing', to_timestamp(0) FROM a",
    )
    .bind(purge + 5)
    .bind(conv.as_uuid().to_string())
    .execute(&pool)
    .await?;
    assert_eq!(count().await?, purge + 6);
    beat(&app, other, me, PresenceKind::Viewing, at(31)?).await?;
    assert_eq!(count().await?, 6, "au plus PRESENCE_PURGE_MAX effacées par battement");
    beat(&app, other, me, PresenceKind::Viewing, at(32)?).await?;
    assert_eq!(count().await?, 1);
    Ok(())
}
