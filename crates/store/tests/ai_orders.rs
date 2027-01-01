//! P1-T25b : dépense des phrases de « Demander » lues par le modèle, au rôle de l'application.

use domain::ai_run::Usage;
use domain::authz::can_reply;
use domain::role::Role;
use domain::{AgentId, ConversationId, Locale, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ai_orders::{language, purge, settle, start};
use store::ai_runs::spent;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 1er décembre 2026, 10 h 40 UTC.
const NOW: i64 = 1_796_121_600_000_000;
const WORST: Usage = Usage { calls: 1, input_tokens: 24_000, output_tokens: 60 };

fn at(secs: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + secs * 1_000_000)?)
}

/// La même base, au rôle de l'application.
async fn as_app(pool: &PgPool) -> R<PgPool> {
    let role = PgPoolOptions::new().after_connect(|conn, _| {
        Box::pin(async move {
            sqlx::query("SET ROLE app_rw").execute(conn).await?;
            Ok(())
        })
    });
    Ok(role.connect_with((*pool.connect_options()).clone()).await?)
}

#[tokio::test]
async fn ac_p1_t25_model_reading_counts_in_the_day_budget() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = as_app(&pool).await?;
    let mut conn = app.acquire().await?;
    let first = start(&mut conn, "modele-essai", WORST, at(0)?).await?;
    assert_eq!(spent(&mut conn, at(1)?).await?, WORST, "le pire compte dès le départ");
    let used = Usage { calls: 1, input_tokens: 900, output_tokens: 8 };
    settle(&mut conn, &first, used).await?;
    assert_eq!(spent(&mut conn, at(1)?).await?, used);
    // Une autre lecture, coupée : elle garde le pire, et n'est pas touchée par la fin de la première.
    start(&mut conn, "modele-essai", WORST, at(2)?).await?;
    settle(&mut conn, &first, used).await?;
    assert_eq!(spent(&mut conn, at(3)?).await?, Usage { calls: 2, input_tokens: 24_900, output_tokens: 68 });
    // Rien d'autre que la dépense n'est en base.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns WHERE table_name = 'ai_orders' ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(columns, ["id", "started_at", "model", "calls", "input_used", "output_used"]);
    let keep = i64::try_from(limits::AI_ORDERS_KEEP.as_secs())?;
    assert_eq!(purge(&app, at(keep)?).await?, 0);
    assert_eq!(purge(&app, at(keep + 1)?).await?, 1);
    assert_eq!(purge(&app, at(keep + 3)?).await?, 1);
    Ok(())
}

/// La réponse dictée suit la langue de la demande, sinon celle de l'organisation ; rien pour une demande close, indésirable ou absente.
#[tokio::test]
async fn ac_p1_t25_told_reply_is_in_the_language_of_the_request() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = as_app(&pool).await?;
    let agent = AgentId::parse("0190a8f0-0000-7000-8000-000000000001")?;
    let cap = can_reply(&testkit::active_principal(agent, Role::Agent)?)?;
    sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'en'").execute(&pool).await?;
    let mut conn = app.acquire().await?;
    for (status, spoken, expected) in [
        ("open", Some("ar"), Some("ar")),
        ("open", None, Some("en")),
        ("closed", Some("ar"), None),
        ("spam", Some("ar"), None),
    ] {
        let id: String = sqlx::query_scalar(
            "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
             INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind, language)
             SELECT id, 'email', $1::conv_status, now(), CASE WHEN $1 = 'spam' THEN 'system' END, $2 FROM c RETURNING id::text",
        )
        .bind(status)
        .bind(spoken)
        .fetch_one(&pool)
        .await?;
        let found = language(&mut conn, &cap, ConversationId::parse(&id)?).await?;
        assert_eq!(found, expected.map(Locale::parse).transpose()?, "{status} {spoken:?}");
    }
    let absent = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert_eq!(language(&mut conn, &cap, absent).await?, None);
    Ok(())
}
