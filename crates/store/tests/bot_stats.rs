//! P5-T8a (F-BOT-10, AC-BOT-8, BOT §11) : compteurs anonymes du bot, au rôle de l'application. Données inventées.

use std::time::Duration;

use domain::bot::count::Batch;
use domain::{Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::bot_stats::{self, Known};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 3 décembre 2026, 23 h 59 min 59 s UTC.
const NOW: i64 = 1_796_342_399_000_000;

fn at(offset: Duration) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + i64::try_from(offset.as_micros())?)?)
}

struct Room {
    app: PgPool,
    admin: PgPool,
    mark: String,
    known: Known,
    _db: testkit::db::TestDb,
}

/// Le bot de `testkit::bot::raw_running` (accueil 2, liste 3, équipe 4) en marche, en français.
async fn room() -> R<Room> {
    let (admin, db) = testkit::db::fresh().await?;
    let connect = PgPoolOptions::new().after_connect(|conn, _| {
        Box::pin(async move {
            sqlx::query("SET ROLE app_rw").execute(conn).await?;
            Ok(())
        })
    });
    let app = connect.connect_with((*admin.connect_options()).clone()).await?;
    let mark = testkit::bot::raw_running(&admin).await?;
    Ok(Room { app, admin, mark, known: Known::default(), _db: db })
}

fn batch(mark: &str, lang: &str, events: &[&str]) -> R<Batch> {
    let events: Vec<String> = events.iter().map(|e| (*e).to_owned()).collect();
    Ok(Batch::read(mark, lang, "site", &events).ok_or("lot illisible")?)
}

impl Room {
    async fn send(&self, lang: &str, events: &[&str], now: Timestamp) -> R<u64> {
        let batch = batch(&self.mark, lang, events)?;
        Ok(bot_stats::record(&mut *self.app.acquire().await?, &self.known, &batch, now).await?)
    }

    /// « jour version langue canal bloc événement nombre ».
    async fn rows(&self) -> R<Vec<String>> {
        let rows = "SELECT concat_ws(' ', day, version, lang, channel, block, event, count) FROM bot_stats_daily ORDER BY day, block, event";
        Ok(sqlx::query_scalar(rows).fetch_all(&self.admin).await?)
    }
}

/// AC-BOT-8 : toute colonne de plus demande de revoir la politique de confidentialité.
#[tokio::test]
async fn ac_p5_t8_stats_no_personal_column() -> R {
    let room = room().await?;
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text FROM information_schema.columns WHERE table_name = 'bot_stats_daily' ORDER BY ordinal_position",
    )
    .fetch_all(&room.admin)
    .await?;
    let columns: Vec<String> = columns.into_iter().map(|(name, kind)| format!("{name} {kind}")).collect();
    let allowed =
        ["day date", "version bigint", "lang text", "channel text", "block bigint", "event text", "count integer"];
    assert_eq!(columns, allowed);
    Ok(())
}

/// Un compteur par jour UTC ; les événements que la version ne peut pas produire sont laissés de côté, les autres comptés.
#[tokio::test]
async fn ac_p5_t8_counts_by_utc_day() -> R {
    let room = room().await?;
    let sent = ["2.shown", "2.next", "2.solved", "1.shown", "9.shown", "4.team"];
    assert_eq!(room.send("fr", &sent, at(Duration::ZERO)?).await?, 3);
    assert_eq!(room.send("fr", &["2.shown"], at(Duration::ZERO)?).await?, 1);
    assert_eq!(room.send("fr", &["2.shown"], at(Duration::from_secs(1))?).await?, 1);
    let day = "2026-12-03 1 fr site";
    assert_eq!(
        room.rows().await?,
        [
            format!("{day} 2 next 1"),
            format!("{day} 2 shown 2"),
            format!("{day} 4 team 1"),
            "2026-12-04 1 fr site 2 shown 1".to_owned()
        ]
    );
    Ok(())
}

/// Langue non servie, version inconnue, bot arrêté, version caviardée : rien ne se compte, et rien ne le dit.
#[tokio::test]
async fn ac_p5_t8_nothing_counted_out_of_service() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    assert_eq!(room.send("ar", &["2.shown"], now).await?, 0, "langue");
    let unknown = batch("00000000000000ff", "fr", &["2.shown"])?;
    assert_eq!(bot_stats::record(&mut *room.app.acquire().await?, &room.known, &unknown, now).await?, 0, "version");
    assert_eq!(room.send("fr", &["1.shown"], now).await?, 0, "aucun événement possible");
    // La version est désormais connue : l'arrêt et le caviardage comptent quand même.
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&room.admin).await?;
    assert_eq!(room.send("fr", &["2.shown"], now).await?, 0, "arrêté");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&room.admin).await?;
    assert_eq!(room.send("fr", &["2.shown"], now).await?, 1);
    sqlx::query("ALTER TABLE bot_versions DISABLE TRIGGER USER").execute(&room.admin).await?;
    sqlx::query("UPDATE bot_versions SET redacted_at = now(), texts = '', plan = '', note = ''")
        .execute(&room.admin)
        .await?;
    assert_eq!(room.send("fr", &["2.shown"], now).await?, 0, "caviardée");
    assert_eq!(room.rows().await?.len(), 1);
    Ok(())
}

/// Une version remplacée compte encore 24 heures : le visiteur finit sur la page déjà reçue.
#[tokio::test]
async fn ac_p5_t8_replaced_version_counts_for_a_day() -> R {
    let room = room().await?;
    sqlx::query(
        "WITH author AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'agent') RETURNING id)
         INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
         SELECT 2, 'publish', languages, texts, content_digest, sha256('suivante'), author.id,
                to_timestamp(0) + $1 * interval '1 microsecond'
         FROM bot_versions, author",
    )
    .bind(NOW)
    .execute(&room.admin)
    .await?;
    sqlx::query("UPDATE bot_live SET version = 2").execute(&room.admin).await?;
    let kept = limits::BOT_TRAIL_KEPT;
    assert_eq!(room.send("fr", &["2.shown"], at(kept - Duration::from_micros(1))?).await?, 1);
    assert_eq!(room.send("fr", &["2.shown"], at(kept)?).await?, 0);
    Ok(())
}

/// Un robot ne fait pas monter un compteur sans fin : à son plafond, il s'arrête jusqu'au lendemain.
#[tokio::test]
async fn ac_p5_t8_count_stops_at_the_daily_cap() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    room.send("fr", &["2.shown"], now).await?;
    sqlx::query("UPDATE bot_stats_daily SET count = $1 - 1")
        .bind(limits::BOT_COUNT_DAY_MAX)
        .execute(&room.admin)
        .await?;
    assert_eq!(room.send("fr", &["2.shown"], now).await?, 1);
    assert_eq!(room.send("fr", &["2.shown", "2.next"], now).await?, 1, "les autres comptent encore");
    assert_eq!(room.rows().await?, ["2026-12-03 1 fr site 2 next 1", "2026-12-03 1 fr site 2 shown 5000"]);
    assert_eq!(room.send("fr", &["2.shown"], at(Duration::from_secs(1))?).await?, 1);
    Ok(())
}

/// Des visites simultanées se comptent toutes, sans se bloquer.
#[tokio::test]
async fn ac_p5_t8_concurrent_visits_all_counted() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    let (one, two) = (["2.shown", "3.shown", "4.team"], ["4.team", "3.shown", "2.shown"]);
    let sent = tokio::try_join!(
        room.send("fr", &one, now),
        room.send("fr", &two, now),
        room.send("fr", &one, now),
        room.send("fr", &two, now)
    )?;
    assert_eq!(sent, (3, 3, 3, 3));
    let counts: Vec<i32> = sqlx::query_scalar("SELECT count FROM bot_stats_daily").fetch_all(&room.admin).await?;
    assert_eq!(counts, [4, 4, 4]);
    Ok(())
}

/// AC-BOT-8 : un compteur ne passe pas 25 mois.
#[tokio::test]
async fn ac_p5_t8_stats_purged_after_retention() -> R {
    let room = room().await?;
    room.send("fr", &["2.shown", "3.shown"], at(Duration::ZERO)?).await?;
    room.send("fr", &["2.shown"], at(Duration::from_secs(1))?).await?;
    assert_eq!(bot_stats::purge(&room.app, at(limits::BOT_COUNT_KEEP)?).await?, 0, "le jour même reste");
    // La tâche `purge_acces` s'en charge.
    let late = at(limits::BOT_COUNT_KEEP + Duration::from_secs(1))?;
    assert_eq!(store::access_purge::purge(&room.app, late).await?, 2);
    assert_eq!(room.rows().await?, ["2026-12-04 1 fr site 2 shown 1"]);
    assert_eq!(bot_stats::purge(&room.app, Timestamp::from_unix_micros(0)?).await?, 0);
    Ok(())
}
