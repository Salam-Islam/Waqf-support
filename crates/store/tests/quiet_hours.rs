//! P2-T12f2 : heures calmes d'un agent (F-NOTIF-2). Ses avis de demande attendent leur fin, à l'heure de son fuseau ;
//! les alertes de sécurité partent toujours. Données inventées, domaines `example.*`.

use domain::notice::Notice;
use domain::quiet_hours::{QuietHours, Schedule};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::notices::{self, Swept};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";

/// Un instant écrit en UTC (`2026-12-28 21:00:00`).
async fn at(pool: &PgPool, utc: &str) -> R<Timestamp> {
    let micros: i64 = sqlx::query_scalar("SELECT (extract(epoch FROM ($1 || '+00')::timestamptz) * 1000000)::bigint")
        .bind(utc)
        .fetch_one(pool)
        .await?;
    Ok(Timestamp::from_unix_micros(micros)?)
}

/// Deux agents, une demande ouverte assignée au premier. Rend le pool `app_rw`.
async fn fixture(pool: &PgPool) -> R<PgPool> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'b@example.org', 'Bilal', 'agent');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, contact_id, channel, status, status_since, assignee_id)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open',
                   now(), '0190a8f0-0000-7000-8000-00000000000a')",
    )
    .execute(pool)
    .await?;
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?)
}

/// Une annonce en file pour `agent`, à propos de sa demande, écrite à l'instant `since`.
async fn queue(pool: &PgPool, notice: Notice, agent: &str, since: Timestamp) -> R {
    // Une mention a sa note, pas encore lue par l'agent : lue, elle ne part plus.
    if notice == Notice::Mentioned {
        sqlx::query(
            "WITH note AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                 SELECT id, 'internal_note', $1::uuid, 'x', 'none' FROM conversations RETURNING id, conversation_id)
             INSERT INTO note_mentions (message_id, agent_id, conversation_id) SELECT id, $1::uuid, conversation_id FROM note",
        )
        .bind(agent)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $2 || ':' || $3,
                jsonb_build_object('template', $1::text, 'agent_id', $2::text, 'about', $2::text, 'at_us', $3::bigint,
                                   'conversation', number) FROM conversations",
    )
    .bind(notice.as_str())
    .bind(agent)
    .bind(since.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

async fn choose(app: &PgPool, hours: Option<(&str, &str, &str)>) -> R {
    let hours = hours.map(|(from, until, zone)| QuietHours::parse(from, until, zone)).transpose()?;
    let agent = AgentId::parse(AGENT)?;
    let schedule = Schedule { quiet: hours, digest: None };
    assert!(notices::set_schedule(app, agent, &schedule).await?);
    assert_eq!(notices::schedule(app, agent).await?, schedule);
    Ok(())
}

/// Une mention écrite à l'instant même part-elle ? Rien ne reste en file ensuite.
async fn leaves(pool: &PgPool, app: &PgPool, utc: &str) -> R<bool> {
    let now = at(pool, utc).await?;
    queue(pool, Notice::Mentioned, AGENT, now).await?;
    let claimed = notices::claim(app, &testkit::send_worker_capability(), now).await?;
    sqlx::query("DELETE FROM outbox").execute(pool).await?;
    Ok(claimed.is_some())
}

#[tokio::test]
async fn ac_p2_t12_quiet_hours_delay_request_notices_until_their_end() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let cap = testkit::send_worker_capability();
    choose(&app, Some(("22:00", "07:00", "Europe/Paris"))).await?;
    // Paris est à UTC+1 en décembre : 23 h UTC y est minuit.
    let night = at(&pool, "2026-12-28 23:00:00").await?;
    for notice in Notice::ABOUT_CONVERSATION {
        queue(&pool, notice, AGENT, night).await?;
    }
    assert_eq!(notices::claim(&app, &cap, night).await?, None);
    let before = at(&pool, "2026-12-29 05:59:59").await?;
    assert_eq!(notices::claim(&app, &cap, before).await?, None);
    assert_eq!(notices::sweep(&app, &cap, before).await?, Swept::default(), "retenu, pas perdu");
    let morning = at(&pool, "2026-12-29 06:00:00").await?;
    let mut sent = Vec::new();
    while let Some(claimed) = notices::claim(&app, &cap, morning).await? {
        assert_eq!(claimed.attempts, 1, "l'attente ne compte pas de tentative");
        sent.push(claimed.notice.as_str());
    }
    sent.sort_unstable();
    let mut every = Notice::ABOUT_CONVERSATION.map(Notice::as_str);
    every.sort_unstable();
    assert_eq!(sent, every);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_quiet_hours_spare_security_notices_and_colleagues() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let cap = testkit::send_worker_capability();
    choose(&app, Some(("22:00", "07:00", "Europe/Paris"))).await?;
    let night = at(&pool, "2026-12-28 23:00:00").await?;
    let personal = |n: &Notice| !Notice::FOR_AGENT.contains(n);
    let always: Vec<Notice> = Notice::ALL.into_iter().filter(personal).collect();
    for notice in &always {
        queue(&pool, *notice, AGENT, night).await?;
    }
    queue(&pool, Notice::Mentioned, AGENT, night).await?;
    queue(&pool, Notice::Mentioned, OTHER, night).await?;
    let mut sent = Vec::new();
    while let Some(claimed) = notices::claim(&app, &cap, night).await? {
        sent.push((claimed.to, claimed.notice.as_str()));
    }
    sent.sort_unstable();
    let mut expected: Vec<_> = always.iter().map(|n| ("a@example.org".to_owned(), n.as_str())).collect();
    expected.push(("b@example.org".to_owned(), Notice::Mentioned.as_str()));
    expected.sort_unstable();
    assert_eq!(sent, expected);
    assert_eq!(
        notices::schedule(&app, AgentId::parse(OTHER)?).await?,
        Schedule::default(),
        "personne n'en a par défaut"
    );
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_quiet_hours_follow_the_clock_of_the_zone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    // La même heure du mur, été comme hiver : 07:00 à Paris vaut 06:00 UTC puis 05:00 UTC.
    choose(&app, Some(("22:00", "07:00", "Europe/Paris"))).await?;
    for (utc, expected) in [
        ("2026-12-28 20:59:59", true),
        ("2026-12-28 21:00:00", false),
        // La nuit du passage à l'heure d'été, puis à l'heure d'hiver : 7 h du matin, à l'heure du mur.
        ("2027-03-28 04:59:59", false),
        ("2027-03-28 05:00:00", true),
        ("2027-10-31 05:59:59", false),
        ("2027-10-31 06:00:00", true),
        ("2027-07-01 04:59:59", false),
        ("2027-07-01 05:00:00", true),
    ] {
        assert_eq!(leaves(&pool, &app, utc).await?, expected, "Paris, {utc}");
    }
    // Sans passer minuit, et dans un fuseau à la demi-heure (UTC+5:30).
    choose(&app, Some(("12:00", "14:30", "Asia/Kolkata"))).await?;
    for (utc, expected) in [
        ("2026-12-28 06:29:59", true),
        ("2026-12-28 06:30:00", false),
        ("2026-12-28 08:59:59", false),
        ("2026-12-28 09:00:00", true),
        ("2026-12-28 22:00:00", true),
    ] {
        assert_eq!(leaves(&pool, &app, utc).await?, expected, "Kolkata, {utc}");
    }
    // Retirées, elles ne retiennent plus rien.
    choose(&app, None).await?;
    assert!(leaves(&pool, &app, "2026-12-28 07:00:00").await?);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_deadline_warning_dropped_when_answered_during_quiet_hours() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let cap = testkit::send_worker_capability();
    choose(&app, Some(("22:00", "07:00", "Europe/Paris"))).await?;
    let night = at(&pool, "2026-12-28 23:00:00").await?;
    let morning = at(&pool, "2026-12-29 06:00:00").await?;
    // Réponse d'un collègue pendant la nuit (le contact a pu réécrire : la demande est ouverte) : l'avis part-il au matin,
    // et sinon est-il annulé ? En file, elle peut encore échouer ou être annulée : l'avis attend.
    for (delivery, leaves, dropped) in [
        ("queued", false, false),
        ("sent", false, true),
        ("held", false, true),
        ("failed", true, false),
        ("cancelled", true, false),
    ] {
        sqlx::query("DELETE FROM outbox").execute(&pool).await?;
        sqlx::query("DELETE FROM messages").execute(&pool).await?;
        queue(&pool, Notice::SlaWarning, AGENT, night).await?;
        queue(&pool, Notice::Assigned, AGENT, night).await?;
        assert_eq!(notices::claim(&app, &cap, night).await?, None, "{delivery}");
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
             VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'public_reply', $1::uuid, 'x', $2::message_delivery)",
        )
        .bind(OTHER)
        .bind(delivery)
        .execute(&pool)
        .await?;
        let swept = notices::sweep(&app, &cap, night).await?;
        assert_eq!(swept, Swept { outdated: u64::from(dropped), ..Swept::default() }, "{delivery}");
        assert!(!swept.alert(), "un avis devenu inutile n'est pas une panne");
        let mut sent = Vec::new();
        while let Some(claimed) = notices::claim(&app, &cap, morning).await? {
            sent.push(claimed.notice);
        }
        assert_eq!(sent.contains(&Notice::SlaWarning), leaves, "{delivery}");
        assert!(sent.contains(&Notice::Assigned), "{delivery}");
    }
    Ok(())
}

/// Un nom de fuseau que PostgreSQL ne connaît plus (nouvelle version) : ni la file, ni le compte ne se bloquent.
#[tokio::test]
async fn ac_p2_t12_forgotten_time_zone_blocks_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let cap = testkit::send_worker_capability();
    choose(&app, Some(("22:00", "07:00", "Europe/Paris"))).await?;
    sqlx::query("UPDATE agents SET quiet_zone = 'Europe/Atlantis' WHERE quiet_zone IS NOT NULL").execute(&app).await?;
    let night = at(&pool, "2026-12-28 23:00:00").await?;
    queue(&pool, Notice::Mentioned, AGENT, night).await?;
    queue(&pool, Notice::Login, AGENT, night).await?;
    let mut sent = 0;
    while notices::claim(&app, &cap, night).await?.is_some() {
        sent += 1;
    }
    assert_eq!(sent, 2);
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE quiet_zone IS NOT NULL").execute(&app).await?;
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_database_bounds_quiet_hours() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let agent = AgentId::parse(AGENT)?;
    // Une forme correcte, mais un fuseau que la base ne connaît pas : rien n'est écrit.
    choose(&app, Some(("22:00", "07:00", "Europe/Paris"))).await?;
    let quiet =
        |from, until, zone| QuietHours::parse(from, until, zone).map(|q| Schedule { quiet: Some(q), digest: None });
    assert!(!notices::set_schedule(&app, agent, &quiet("20:00", "06:00", "Europe/Atlantis")?).await?);
    assert_eq!(notices::schedule(&app, agent).await?, quiet("22:00", "07:00", "Europe/Paris")?);
    for (accepted, values) in [
        (true, "'08:00', '00:00', 'UTC'"),
        (true, "'00:00', '16:00', 'UTC'"),
        (false, "'00:00', '16:01', 'UTC'"),
        (false, "'08:00', '00:01', 'UTC'"),
        (false, "'09:00', '09:00', 'UTC'"),
        (false, "'22:00', '07:00', NULL"),
        (false, "NULL, NULL, 'UTC'"),
        (false, "'22:00', NULL, 'UTC'"),
        (false, "'22:00', '07:00', ''"),
    ] {
        let sql = format!("UPDATE agents SET (quiet_from, quiet_until, quiet_zone) = ({values}) WHERE id = '{AGENT}'");
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&app).await;
        assert_eq!(done.is_ok(), accepted, "{values}");
    }
    let zones = notices::time_zones(&app).await?;
    for zone in ["Europe/Paris", "Africa/Casablanca", "Asia/Kolkata", "America/Argentina/Buenos_Aires", "UTC"] {
        assert!(zones.iter().any(|z| z == zone), "{zone}");
    }
    assert!(zones.iter().all(|z| QuietHours::parse("22:00", "07:00", z).is_ok()), "tout fuseau proposé s'enregistre");
    assert!(!zones.iter().any(|z| z.starts_with("Etc/") || z.starts_with("posix")), "{zones:?}");
    Ok(())
}
