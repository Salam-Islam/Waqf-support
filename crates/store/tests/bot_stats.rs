//! P5-T8a (F-BOT-10, AC-BOT-8, BOT §11) : compteurs anonymes du bot, au rôle de l'application. Données inventées.

use std::time::Duration;

use domain::authz::{can_follow_bot, can_see_bot};
use domain::bot::count::{Batch, Event};
use domain::report::Period;
use domain::service_settings::Kept;
use domain::{AgentId, Role, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::bot_stats::{self, Known, Of};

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
    assert_eq!(store::access_purge::purge(&room.app, Kept::default(), late).await?, 2);
    assert_eq!(room.rows().await?, ["2026-12-04 1 fr site 2 shown 1"]);
    assert_eq!(bot_stats::purge(&room.app, Timestamp::from_unix_micros(0)?).await?, 0);
    Ok(())
}

impl Room {
    /// Une autre version, du jour `at` (texte SQL) ; son contenu diffère de toute autre.
    async fn version(&self, number: i64, origin: &str, at: &str) -> R {
        sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-0000000000ee', 'v@example.org', 'V', 'agent') ON CONFLICT DO NOTHING")
            .execute(&self.admin)
            .await?;
        let sql = format!(
            "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
             SELECT $1, $2, languages, texts, sha256($1::text::bytea), sha256($1::text::bytea), '0190a8f0-0000-7000-8000-0000000000ee', {at}
             FROM bot_versions WHERE number = 1"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql)).bind(number).bind(origin).execute(&self.admin).await?;
        Ok(())
    }

    async fn counter(&self, day: &str, version: i64, event: &str, count: i32) -> R {
        sqlx::query("INSERT INTO bot_stats_daily VALUES ($1::date, $2, 'fr', 'site', 2, $3, $4)")
            .bind(day)
            .bind(version)
            .bind(event)
            .bind(count)
            .execute(&self.admin)
            .await?;
        Ok(())
    }

    /// Les chiffres des quatre semaines d'avant `NOW` (2 au 29 novembre 2026), aux rôles de l'application : « semaine: bloc événement
    /// nombre plafonné », puis « bloc demandes ».
    async fn figures(&self) -> R<Vec<String>> {
        let read = self.read().await?;
        let counts = read.weeks.iter().enumerate().flat_map(|(week, read)| read.counts.iter().map(move |c| (week, c)));
        let mut told: Vec<String> = counts
            .map(|(week, c)| format!("{week}: {} {} {} {}", c.block.get(), Event::code(c.event), c.count, c.capped))
            .collect();
        told.sort();
        told.extend(read.requests.iter().map(|(block, n)| format!("{} {n}", block.get())));
        Ok(told)
    }

    /// Aux rôles de l'application.
    async fn read(&self) -> R<bot_stats::Read> {
        self.read_of(Of::Online).await
    }

    /// Le lecteur du journal d'audit.
    async fn journal(&self) -> R<PgPool> {
        let connect = PgPoolOptions::new().after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_ro").execute(conn).await?;
                Ok(())
            })
        });
        Ok(connect.connect_with((*self.admin.connect_options()).clone()).await?)
    }

    async fn read_of(&self, of: Of) -> R<bot_stats::Read> {
        let journal = self.journal().await?;
        let agent = AgentId::parse("0190a8f0-0000-7000-8000-0000000000ee")?;
        let sees = can_see_bot(&testkit::active_principal(agent, Role::Viewer)?)?;
        let period = Period::ending_before(at(Duration::ZERO)?, 4)?;
        let (mut conn, mut journal) = (self.app.acquire().await?, journal.acquire().await?);
        Ok(bot_stats::figures(&mut conn, &mut journal, &self.known, &sees, &period, of).await?)
    }
}

/// Des semaines entières seulement, langues et versions du même bot confondues ; un seul jour au plafond se dit.
#[tokio::test]
async fn ac_p5_t8_figures_of_whole_weeks() -> R {
    let room = room().await?;
    room.version(2, "publish", "now()").await?;
    let full = limits::BOT_COUNT_DAY_MAX;
    for (day, version, event, count) in [
        ("2026-11-01", 1, "shown", 1_000),
        ("2026-11-02", 1, "shown", 10),
        ("2026-11-29", 1, "shown", 20),
        ("2026-11-29", 2, "shown", 5),
        ("2026-11-30", 2, "shown", 1_000),
        ("2026-11-10", 1, "team", full - 1),
        ("2026-11-11", 1, "next", full),
        ("2026-11-12", 1, "next", 1),
    ] {
        room.counter(day, version, event, count).await?;
    }
    assert_eq!(
        room.figures().await?,
        ["0: 2 shown 10 false", "1: 2 next 5001 true", "1: 2 team 4999 false", "3: 2 shown 25 false"]
    );
    Ok(())
}

/// Les demandes créées depuis un bloc pendant ces semaines, quelle que soit la façon dont on y est venu.
#[tokio::test]
async fn ac_p5_t8_requests_counted_by_block() -> R {
    let room = room().await?;
    for (at, version, from) in [
        ("2026-11-01 23:59:59.999999+00", Some(1), Some("1.2.0.b")),
        ("2026-11-02 00:00:00+00", Some(1), Some("1.2.0.b")),
        ("2026-11-29 23:59:59.999999+00", Some(1), Some("1.2.0.w")),
        ("2026-11-15 12:00:00+00", Some(1), Some("1.3.0.d")),
        ("2026-11-15 12:00:00+00", None, None),
        ("2026-11-30 00:00:00+00", Some(1), Some("1.3.0.d")),
    ] {
        sqlx::query(
            "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
             INSERT INTO conversations (contact_id, channel, status, status_since, created_at, bot_version, bot_from)
             SELECT id, 'widget', 'open', now(), $1::timestamptz, $2, $3 FROM c",
        )
        .bind(at)
        .bind(version)
        .bind(from)
        .execute(&room.admin)
        .await?;
    }
    assert_eq!(room.figures().await?, ["2 2", "3 1"]);
    Ok(())
}

/// Après un import mis en ligne, les compteurs d'avant désignent d'autres blocs : ils n'entrent plus.
#[tokio::test]
async fn ac_p5_t8_figures_restart_after_an_import() -> R {
    let room = room().await?;
    room.version(2, "publish", "now() - interval '1 hour'").await?;
    room.counter("2026-11-10", 1, "shown", 10).await?;
    room.counter("2026-11-10", 2, "shown", 20).await?;
    sqlx::query("SELECT audit.audit_append('system', NULL, 'bot.imported', NULL, NULL, '{}')")
        .execute(&room.app)
        .await?;
    assert_eq!(room.figures().await?, ["1: 2 shown 30 false"], "importé, pas encore en ligne");
    room.version(3, "publish", "now() + interval '1 hour'").await?;
    room.counter("2026-11-20", 3, "shown", 7).await?;
    assert_eq!(room.figures().await?, ["2: 2 shown 7 false"]);
    Ok(())
}

/// Une correction, un retrait et un retour gardent la numérotation : leurs compteurs s'ajoutent.
#[tokio::test]
async fn ac_p5_t8_figures_of_every_kind_of_version() -> R {
    let room = room().await?;
    for (number, origin) in [(2, "publish"), (3, "fix"), (4, "withdraw"), (5, "rollback")] {
        room.version(number, origin, "now()").await?;
        room.counter("2026-11-10", number, "shown", 10).await?;
    }
    assert_eq!(room.figures().await?, ["1: 2 shown 40 false"]);
    Ok(())
}

/// Une visite commence au premier écran de sa version : en ajouter un devant ne change pas les semaines passées. Une version caviardée
/// ne se lit plus : celle d'après dit où elle commençait.
#[tokio::test]
async fn ac_p5_t8_visits_begin_where_their_version_did() -> R {
    let room = room().await?;
    room.version(2, "publish", "now()").await?;
    // La version 2 commence au bloc 3.
    sqlx::query(
        "UPDATE bot_versions SET texts = replace(texts::text, '\"next\":2}', '\"next\":3}')::jsonb WHERE number = 2",
    )
    .execute(&room.admin)
    .await?;
    for (day, version, event, count) in [
        ("2026-11-03", 1, "shown", 10),
        ("2026-11-10", 2, "shown", 20),
        ("2026-11-10", 1, "shown", 7),
        ("2026-11-10", 1, "next", 5),
    ] {
        room.counter(day, version, event, count).await?;
    }
    let begun = async || {
        Ok::<Vec<u64>, Box<dyn std::error::Error>>(room.read().await?.weeks.iter().map(|week| week.begun).collect())
    };
    assert_eq!(begun().await?, [10, 7, 0, 0]);
    let flows: Vec<_> = room.read().await?.flows.into_iter().map(|(flow, f)| (flow.get(), f.count, f.capped)).collect();
    assert_eq!(flows, [(1, 17, false)], "le même parcours, toutes versions confondues");
    room.counter("2026-11-11", 1, "shown", limits::BOT_COUNT_DAY_MAX).await?;
    assert!(room.read().await?.flows.into_values().all(|f| f.capped), "un jour au plafond");
    Ok(())
}

/// Les blocs en préparation gardent leurs compteurs, jusqu'à un import : il n'y en a alors aucun, et cela se dit.
#[tokio::test]
async fn ac_p5_t8_draft_reads_the_figures_of_its_blocks() -> R {
    let room = room().await?;
    let later = Timestamp::from_unix_micros(i64::from(u32::MAX) * 1_000_000)?;
    room.counter("2026-11-10", 1, "shown", 10).await?;
    let read = room.read_of(Of::Draft(later)).await?;
    assert_eq!((read.weeks.iter().map(|week| week.begun).sum::<u64>(), read.renumbered), (10, false));
    sqlx::query("SELECT audit.audit_append('system', NULL, 'bot.imported', NULL, NULL, '{}')")
        .execute(&room.app)
        .await?;
    let read = room.read_of(Of::Draft(later)).await?;
    assert!(read.renumbered && read.flows.is_empty() && read.weeks.iter().all(|week| week.counts.is_empty()));
    let read = room.read().await?;
    assert_eq!((read.flows.len(), read.renumbered), (1, false), "la version en ligne garde les siens");
    Ok(())
}

/// Chaque visite va au parcours où elle commence ; deux parcours qui commencent dans le même sous-parcours la comptent chacun, le bot
/// une seule fois.
#[tokio::test]
async fn ac_p5_t8_visits_counted_by_flow() -> R {
    let room = room().await?;
    let texts = r#"{"format":3,"responses":[],"flows":[
        {"id":1,"name":"App","kind":"main","trigger":{"channels":["app"],"paths":[],"locales":[]},"blocks":[{"id":1,"type":"start","next":5},{"id":5,"type":"go_to","flow":3,"exits":[6]},{"id":6,"type":"team"}]},
        {"id":2,"name":"Site","kind":"main","trigger":{"channels":["site"],"paths":[],"locales":[]},"blocks":[{"id":7,"type":"start","next":8},{"id":8,"type":"go_to","flow":3,"exits":[9]},{"id":9,"type":"team"}]},
        {"id":3,"name":"Commun","kind":"sub","exits":["Fin"],"blocks":[{"id":3,"type":"start","next":2},{"id":2,"type":"question","text":{"fr":"Quoi ?"},"name":"Quoi","answer":"short_text","fallback":{},"received":10},{"id":10,"type":"sub_end","exit":0}]},
        {"id":4,"name":"Tous","kind":"default","blocks":[{"id":11,"type":"start","next":12},{"id":12,"type":"team"}]}]}"#;
    sqlx::query("UPDATE bot_versions SET texts = $1").bind(texts).execute(&room.admin).await?;
    for (block, count) in [(2, 10), (12, 6), (9, 50)] {
        sqlx::query("INSERT INTO bot_stats_daily VALUES ('2026-11-10', 1, 'fr', 'site', $1, 'shown', $2)")
            .bind(block)
            .bind(count)
            .execute(&room.admin)
            .await?;
    }
    let read = room.read().await?;
    let flows: Vec<_> = read.flows.into_iter().map(|(flow, begun)| (flow.get(), begun.count)).collect();
    assert_eq!(flows, [(1, 10), (2, 10), (4, 6)]);
    assert_eq!(read.weeks.iter().map(|week| week.begun).sum::<u64>(), 16);
    Ok(())
}

impl Room {
    /// Une demande venue du bot, son message `said` ; `tagged` : qui lui a posé une étiquette (`system` : le bot).
    async fn request(
        &self,
        at: &str,
        version: i64,
        from: &str,
        status: &str,
        (said, tagged): (&str, Option<&str>),
    ) -> R {
        sqlx::query(
            "WITH p AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
                  c AS (INSERT INTO conversations (contact_id, channel, status, status_by_kind, status_since, created_at, bot_version, bot_from)
                        SELECT id, 'widget', $4::conv_status, CASE WHEN $4 = 'spam' THEN 'system' END, now(), $1::timestamptz, $2, $3 FROM p RETURNING id, contact_id),
                  opened AS (INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
                             SELECT id, 'ConversationOpened', '{}', 'system', now() FROM c),
                  auto AS (INSERT INTO messages (conversation_id, kind, body_text, created_at)
                           SELECT id, 'system', 'Accusé', $1::timestamptz FROM c),
                  m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                        SELECT id, 'inbound', contact_id, said, $1::timestamptz + rank * interval '1 hour'
                        FROM c, unnest(ARRAY[$5, 'La suite']) WITH ORDINALITY AS s (said, rank))
             INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id, at)
             SELECT id, 'Tagged', '{}', $6, CASE WHEN $6 = 'agent' THEN '0190a8f0-0000-7000-8000-0000000000ee'::uuid END, now()
             FROM c WHERE $6 IS NOT NULL",
        )
        .bind(at)
        .bind(version)
        .bind(from)
        .bind(status)
        .bind(said)
        .bind(tagged)
        .execute(&self.admin)
        .await?;
        Ok(())
    }

    /// Les passages à l'équipe des quatre semaines d'avant `NOW` : « origine classée nombre: derniers messages ».
    async fn handed(&self) -> R<Vec<String>> {
        let agent = AgentId::parse("0190a8f0-0000-7000-8000-0000000000ee")?;
        let follows = can_follow_bot(&testkit::active_principal(agent, Role::Agent)?)?;
        let now = at(Duration::ZERO)?;
        let since = now.checked_sub(Duration::from_secs(28 * 86_400))?;
        let (mut conn, journal) = (self.app.acquire().await?, self.journal().await?);
        let handed = bot_stats::handed(&mut conn, &mut *journal.acquire().await?, &follows, (since, now)).await?;
        let told = |h: bot_stats::Handed| {
            let latest: Vec<_> = h.latest.iter().map(|s| format!("{} {}", s.day, s.said)).collect();
            format!("{} {} {}: {}", h.origin.code(), h.filed, h.count, latest.join(" | "))
        };
        Ok(handed.into_iter().map(told).collect())
    }
}

/// P6-T8 : les demandes de la période, regroupées par l'endroit d'où elles ont quitté le bot, les dernières d'abord ; ni indésirable,
/// ni demande sans bot. Seule l'étiquette posée par le bot dit que l'équipe attendait ce sujet, pas celle d'un collègue.
#[tokio::test]
async fn ac_p6_t8_handoffs_grouped_by_where_they_left() -> R {
    let room = room().await?;
    room.version(2, "publish", "now()").await?;
    assert_eq!(room.handed().await?, Vec::<String>::new());
    let long = "é".repeat(200);
    for (at, version, from, status, said) in [
        ("2026-11-05 23:59:58.999999+00", 1, "1.2.0.d", "open", ("Trop vieux", None)),
        ("2026-11-05 23:59:59+00", 1, "1.2.0.d", "pending", ("Un", None)),
        ("2026-11-11 00:00:00+00", 2, "1.2.0.d", "open", ("Deux", Some("agent"))),
        ("2026-11-12 00:00:00+00", 2, "1.2.0.d", "open", ("Trois", None)),
        ("2026-11-13 00:00:00+00", 2, "1.2.0.d", "open", (long.as_str(), None)),
        ("2026-11-14 00:00:00+00", 2, "1.2.0.d", "spam", ("Indésirable", None)),
        ("2026-11-15 00:00:00+00", 2, "1.3.0.b", "open", ("Reçu fiscal", Some("system"))),
        ("2026-11-16 00:00:00+00", 2, "1.3.0.b", "open", ("Autre", None)),
        ("2026-12-03 23:59:59+00", 2, "1.3.0.b", "open", ("Pas encore", None)),
    ] {
        room.request(at, version, from, status, said).await?;
    }
    // Une personne effacée compte encore, mais ne prend pas la place d'un message lisible.
    room.request("2026-11-17 00:00:00+00", 2, "1.3.0.b", "open", ("À effacer", None)).await?;
    sqlx::query(
        "SELECT erase_contact(contact_id, now()) FROM conversations WHERE created_at = '2026-11-17 00:00:00+00'",
    )
    .execute(&room.admin)
    .await?;
    let cut = "é".repeat(usize::from(limits::INBOX_PREVIEW_CHARS));
    assert_eq!(
        room.handed().await?,
        [
            format!("1.2.0.d false 4: 2026-11-13 {cut} | 2026-11-12 Trois | 2026-11-11 Deux"),
            "1.3.0.b false 2: 2026-11-16 Autre | 2026-11-17 ".to_owned(),
            "1.3.0.b true 1: 2026-11-15 Reçu fiscal".to_owned(),
        ]
    );
    Ok(())
}

/// Après un import mis en ligne, les demandes d'avant désignent d'autres blocs : elles n'entrent plus.
#[tokio::test]
async fn ac_p6_t8_handoffs_restart_after_an_import() -> R {
    let room = room().await?;
    room.request("2026-11-10 00:00:00+00", 1, "1.2.0.d", "open", ("Un", None)).await?;
    sqlx::query("SELECT audit.audit_append('system', NULL, 'bot.imported', NULL, NULL, '{}')")
        .execute(&room.app)
        .await?;
    room.version(2, "publish", "now() + interval '1 hour'").await?;
    room.request("2026-11-11 00:00:00+00", 2, "1.3.0.d", "open", ("Deux", None)).await?;
    assert_eq!(room.handed().await?, ["1.3.0.d false 1: 2026-11-11 Deux"]);
    Ok(())
}
