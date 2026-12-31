//! P2-T40a : un avis de demande qui n'a pas pu partir attend sans limite, ou le temps réglé (AC-NOTIF-7). Après une longue
//! panne, un seul email réunit ce qui sert encore. Données inventées, domaines `example.*`.

use domain::notice::Notice;
use domain::quiet_hours::{DailyDigest, QuietHours, Schedule};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::notices::{self, ClaimedNotice, Digest, Swept};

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

/// Deux agents et `requests` demandes ouvertes, assignées au premier. Rend le pool `app_rw`.
async fn fixture(pool: &PgPool, requests: i32) -> R<PgPool> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'b@example.org', 'Bilal', 'agent');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1')",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id)
         SELECT '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(), '0190a8f0-0000-7000-8000-00000000000a'
         FROM generate_series(1, $1)",
    )
    .bind(requests)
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

/// Les numéros des demandes, dans l'ordre.
async fn numbers(pool: &PgPool) -> R<Vec<i64>> {
    Ok(sqlx::query_scalar("SELECT number FROM conversations ORDER BY number").fetch_all(pool).await?)
}

/// Une annonce en file pour `agent`, à propos de la demande `number`, écrite à `utc`. Une mention a sa note, pas encore lue.
async fn queue(pool: &PgPool, notice: Notice, agent: &str, number: i64, utc: &str) -> R {
    let since = at(pool, utc).await?.as_unix_micros();
    if notice == Notice::Mentioned {
        sqlx::query(
            "WITH note AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                 SELECT id, 'internal_note', $2::uuid, 'x', 'none' FROM conversations WHERE number = $1
                 RETURNING id, conversation_id)
             INSERT INTO note_mentions (message_id, agent_id, conversation_id) SELECT id, $2::uuid, conversation_id FROM note",
        )
        .bind(number)
        .bind(agent)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $4 || ':' || $2 || ':' || $3,
                jsonb_build_object('template', $1::text, 'agent_id', $2::text, 'about', $2::text, 'at_us', $3::bigint,
                                   'conversation', $4::bigint)",
    )
    .bind(notice.as_str())
    .bind(agent)
    .bind(since)
    .bind(number)
    .execute(pool)
    .await?;
    Ok(())
}

async fn choose(app: &PgPool, agent: &str, digest: Option<(&str, &str)>, quiet: Option<(&str, &str, &str)>) -> R {
    let digest = digest.map(|(at, zone)| DailyDigest::parse(at, zone)).transpose()?;
    let quiet = quiet.map(|(from, until, zone)| QuietHours::parse(from, until, zone)).transpose()?;
    let (agent, schedule) = (AgentId::parse(agent)?, Schedule { quiet, digest });
    assert!(notices::set_schedule(app, agent, &schedule).await?);
    assert_eq!(notices::schedule(app, agent).await?, schedule);
    Ok(())
}

/// Un passage du travailleur à `utc` : balayage sans alerte, résumés, puis tout ce qui part.
async fn pass(app: &PgPool, utc: &str) -> R<Vec<ClaimedNotice>> {
    let (cap, now) = (testkit::send_worker_capability(), at(app, utc).await?);
    let swept = notices::sweep(app, &cap, now).await?;
    assert!(!swept.alert(), "{utc} : {swept:?}");
    while notices::gather(app, &cap, now).await? {}
    let mut sent = Vec::new();
    while let Some(claimed) = notices::claim(app, &cap, now).await? {
        assert!(notices::finish_sent(app, &cap, &claimed, now).await?);
        sent.push(claimed);
    }
    Ok(sent)
}

fn kinds(sent: &[ClaimedNotice]) -> Vec<Notice> {
    sent.iter().map(|claimed| claimed.notice).collect()
}

async fn waiting(pool: &PgPool) -> R<i64> {
    let sql = "SELECT count(*) FROM outbox WHERE sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL";
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

async fn keep(pool: &PgPool, hours: i32) -> R {
    sqlx::query("UPDATE service_settings SET notice_keep_hours = $1").bind(hours).execute(pool).await?;
    Ok(())
}

async fn run(pool: &PgPool, sql: &'static str) -> R {
    sqlx::raw_sql(sql).execute(pool).await?;
    Ok(())
}

/// Une réponse de la demande `number`, dans cet état.
async fn reply(pool: &PgPool, number: i64, delivery: &str) -> R {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT id, 'public_reply', $2::uuid, 'x', $3::message_delivery FROM conversations WHERE number = $1",
    )
    .bind(number)
    .bind(AGENT)
    .bind(delivery)
    .execute(pool)
    .await?;
    Ok(())
}

/// Dix jours de panne, sans réglage : rien n'est abandonné, et un seul email réunit tout ce qui sert encore.
#[tokio::test]
async fn ac_p2_t40_late_notices_leave_in_one_email() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 9).await?;
    let all = numbers(&pool).await?;
    let [mention, read, mine, resolved, closed, soon, answered, failed, resent] = all.as_slice() else {
        return Err("neuf demandes".into());
    };
    let written = "2026-12-01 12:00:00";
    queue(&pool, Notice::Mentioned, AGENT, *read, written).await?;
    run(&pool, "UPDATE note_mentions SET seen_at = now()").await?;
    queue(&pool, Notice::Mentioned, AGENT, *mention, written).await?;
    for number in [mine, resolved, closed] {
        queue(&pool, Notice::Assigned, AGENT, *number, written).await?;
    }
    // Une réponse partie après l'échec : l'agent a déjà réglé la chose.
    reply(&pool, *resent, "failed").await?;
    for number in [soon, answered] {
        queue(&pool, Notice::SlaWarning, AGENT, *number, written).await?;
    }
    for (number, delivery) in [(answered, "sent"), (failed, "failed"), (resent, "sent")] {
        reply(&pool, *number, delivery).await?;
    }
    for number in [failed, resent] {
        queue(&pool, Notice::ReplyFailed, AGENT, *number, written).await?;
    }
    for (number, status) in [(resolved, "resolved"), (closed, "closed")] {
        sqlx::query("UPDATE conversations SET status = $2::conv_status, status_by_kind = CASE WHEN $2 = 'resolved' THEN 'system' END WHERE number = $1")
            .bind(number)
            .bind(status)
            .execute(&pool)
            .await?;
    }
    // Un avis récent part avec les autres : un email, pas deux.
    queue(&pool, Notice::Assigned, AGENT, *mention, "2026-12-11 11:00:00").await?;
    let sent = pass(&app, "2026-12-11 12:00:00").await?;
    let listed: Vec<_> = sent.iter().map(|c| (c.notice, c.digest.clone())).collect();
    let digest = Digest {
        mentioned: vec![*mention],
        assigned: vec![*mention, *mine, *soon],
        failed: vec![*failed],
        more: false,
    };
    assert_eq!(listed, [(Notice::Digest, digest)]);
    assert_eq!(waiting(&pool).await?, 0);
    // Ensuite, un avis neuf part seul et tout de suite, comme avant.
    queue(&pool, Notice::Assigned, AGENT, *mine, "2026-12-11 12:01:00").await?;
    assert_eq!(kinds(&pass(&app, "2026-12-11 12:01:00").await?), [Notice::Assigned]);
    Ok(())
}

/// Deux jours, c'est la limite entre un avis seul et un avis réuni ; avant, chacun part pour lui-même.
#[tokio::test]
async fn ac_p2_t40_notice_is_late_after_two_days() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    let (cap, written) = (testkit::send_worker_capability(), "2026-12-01 12:00:00");
    for notice in [Notice::Mentioned, Notice::Assigned, Notice::SlaWarning, Notice::ReplyFailed] {
        queue(&pool, notice, AGENT, number, written).await?;
        let just = at(&pool, "2026-12-03 11:59:59").await?;
        assert!(!notices::gather(&app, &cap, just).await?, "{notice:?}");
        let late = at(&pool, "2026-12-03 12:00:00").await?;
        assert_eq!(notices::claim(&app, &cap, late).await?, None, "{notice:?} : laissé au résumé");
        let claimed = notices::claim(&app, &cap, just).await?.ok_or("part seul")?;
        assert_eq!(claimed.notice, notice);
        assert!(notices::finish_sent(&app, &cap, &claimed, just).await?);
    }
    Ok(())
}

/// Un résumé retenu par la panne est refondu avec les avis arrivés depuis, jamais suivi d'un autre ; parti en retard, il ne
/// cite que ce qui sert encore, et ne part pas s'il ne reste rien.
#[tokio::test]
async fn ac_p2_t40_one_digest_waits_at_a_time_and_stays_true() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 3).await?;
    let all = numbers(&pool).await?;
    let [one, two, three] = all.as_slice() else { return Err("trois demandes".into()) };
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    let cap = testkit::send_worker_capability();
    for (number, utc) in [(one, "2026-12-01 12:00:00"), (two, "2026-12-01 13:00:00"), (three, "2026-12-02 12:00:00")] {
        queue(&pool, Notice::Assigned, AGENT, *number, utc).await?;
        queue(&pool, Notice::Mentioned, AGENT, *number, utc).await?;
    }
    assert!(notices::gather(&app, &cap, at(&pool, "2026-12-02 08:00:00").await?).await?);
    for (later, merged) in
        [("2026-12-02 12:01:00", true), ("2026-12-03 08:00:00", false), ("2026-12-09 08:00:00", false)]
    {
        assert_eq!(notices::gather(&app, &cap, at(&pool, later).await?).await?, merged, "{later}");
        assert_eq!(waiting(&pool).await?, 1, "{later}");
    }
    sqlx::query("UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1")
        .bind(one)
        .bind(OTHER)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE note_mentions SET seen_at = now() WHERE conversation_id = (SELECT id FROM conversations WHERE number = $1)")
        .bind(two)
        .execute(&pool)
        .await?;
    let sent = pass(&app, "2026-12-09 09:00:00").await?;
    let listed: Vec<_> = sent.iter().map(|c| c.digest.clone()).collect();
    let digest = Digest { mentioned: vec![*one, *three], assigned: vec![*two, *three], failed: vec![], more: false };
    assert_eq!(listed, [digest]);

    queue(&pool, Notice::Assigned, AGENT, *three, "2026-12-10 07:00:00").await?;
    let now = at(&pool, "2026-12-10 08:00:00").await?;
    assert!(notices::gather(&app, &cap, now).await?);
    run(&pool, "UPDATE conversations SET status = 'resolved', status_by_kind = 'system'").await?;
    assert_eq!(notices::claim(&app, &cap, now).await?, None);
    assert_eq!(notices::sweep(&app, &cap, now).await?, Swept { outdated: 1, ..Swept::default() });
    Ok(())
}

/// P2-T40a6 : avec le rôle de l'application, une annonce refusée définitivement est gardée une heure de plus ; un refus compte
/// quand une autre est partie depuis le précédent, le cinquième compté la clôt, et une ligne close ne change plus.
#[tokio::test]
async fn ac_p2_t40_refused_notice_kept_then_closed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let cap = testkit::send_worker_capability();
    let alert = async |agent: &str, n: i32| {
        sqlx::query(
            "INSERT INTO outbox (kind, idempotency_key, payload) VALUES ('notify_agent', 'agent_login:' || $2,
               jsonb_build_object('template', 'agent_login', 'agent_id', $1::text, 'about', $1::text, 'at_us', $3::bigint))",
        )
        .bind(agent)
        .bind(n)
        .bind(at(&pool, "2026-12-01 08:00:00").await?.as_unix_micros())
        .execute(&pool)
        .await?;
        R::Ok(())
    };
    alert(AGENT, 0).await?;
    for (hour, end) in (8..14).zip([Some(true), Some(true), Some(true), Some(true), Some(true), Some(false)]) {
        let now = at(&pool, &format!("2026-12-01 {hour:02}:00:00")).await?;
        let claimed = notices::claim(&app, &cap, now).await?.ok_or("rien à envoyer")?;
        assert_eq!(notices::refused(&app, &cap, &claimed, "smtp_permanent:550", now).await?, end, "{hour} h");
        assert_eq!(notices::claim(&app, &cap, now).await?, None, "{hour} h : pas avant une heure");
        if end == Some(false) {
            assert_eq!(notices::refused(&app, &cap, &claimed, "smtp_permanent:550", now).await?, None);
            break;
        }
        alert(OTHER, hour).await?;
        let half = at(&pool, &format!("2026-12-01 {hour:02}:30:00")).await?;
        let other = notices::claim(&app, &cap, half).await?.ok_or("l'autre annonce")?;
        assert!(notices::finish_sent(&app, &cap, &other, half).await?);
    }
    assert_eq!(waiting(&pool).await?, 0);
    Ok(())
}

/// P2-T40a6 : un résumé refusé définitivement puis refondu garde son compte de refus et l'heure de son prochain essai ; sinon
/// chaque nouvel avis relancerait sans fin une adresse disparue. Un résumé retenu par une panne, lui, repart à neuf.
#[tokio::test]
async fn ac_p2_t40_refused_digest_keeps_its_count_when_merged() -> R {
    for (error, attempts, kept) in [("smtp_permanent:550", 3, true), ("network", 1, false)] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = fixture(&pool, 2).await?;
        let all = numbers(&pool).await?;
        let [one, two] = all.as_slice() else { return Err("deux demandes".into()) };
        choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
        let cap = testkit::send_worker_capability();
        queue(&pool, Notice::Assigned, AGENT, *one, "2026-12-01 12:00:00").await?;
        assert!(notices::gather(&app, &cap, at(&pool, "2026-12-02 08:00:00").await?).await?);
        sqlx::query(
            "UPDATE outbox SET attempts = $1, send_error = $2, next_attempt_at = '2026-12-02 12:30:00+00', created_at = '2026-12-02 08:00:00+00'
             WHERE payload->>'template' = 'conversation_digest'",
        )
        .bind(attempts)
        .bind(error)
        .execute(&pool)
        .await?;
        queue(&pool, Notice::Assigned, AGENT, *two, "2026-12-02 11:00:00").await?;
        let now = at(&pool, "2026-12-02 12:00:00").await?;
        assert!(notices::gather(&app, &cap, now).await?, "{error}");
        assert_eq!(waiting(&pool).await?, 1, "{error}");
        let row: (i32, Option<String>, bool, bool) = sqlx::query_as(
            "SELECT attempts, send_error, next_attempt_at = '2026-12-02 12:30:00+00', created_at = '2026-12-02 08:00:00+00' FROM outbox
             WHERE sent_at IS NULL AND cancelled_at IS NULL",
        )
        .fetch_one(&pool)
        .await?;
        let fresh = (0, None, false, false);
        assert_eq!(row, if kept { (attempts, Some(error.to_owned()), true, true) } else { fresh });
        assert_eq!(notices::claim(&app, &cap, now).await?.is_none(), kept, "{error}");
    }
    Ok(())
}

/// AC-NOTIF-8 : dès qu'un email est déjà parti, une alerte de sécurité n'est plus jamais abandonnée, et dit quand le fait a eu
/// lieu, à l'heure de l'organisation. Avant, l'envoi n'a jamais marché : les alertes de l'installation ne s'accumulent pas.
#[tokio::test]
async fn ac_p2_t40_security_alert_is_never_dropped() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    let cap = testkit::send_worker_capability();
    let count =
        async |now| Ok::<_, Box<dyn std::error::Error>>(store::service_settings::waiting(&pool, now).await?.notices);
    keep(&pool, 24).await?;
    // Mise en file à l'heure du fait, comme dans la vie : l'écran compte d'après elle.
    let aged = "UPDATE outbox SET created_at = 'epoch'::timestamptz + (payload->>'at_us')::bigint * interval '1 microsecond' WHERE payload ? 'at_us'";
    queue(&pool, Notice::Login, AGENT, number, "2026-07-01 12:00:00").await?;
    run(&pool, aged).await?;
    let old = at(&pool, "2026-07-02 12:00:00").await?;
    assert_eq!(count(old).await?, 0);
    assert_eq!(notices::claim(&app, &cap, old).await?, None);
    assert_eq!(notices::sweep(&app, &cap, old).await?, Swept { stale: 1, ..Swept::default() });

    queue(&pool, Notice::Login, AGENT, number, "2026-07-03 12:00:00").await?;
    let sent = pass(&app, "2026-07-03 12:00:01").await?;
    let dates: Vec<_> = sent.iter().map(|claimed| claimed.happened.as_str()).collect();
    assert_eq!(dates, ["2026-07-03 12:00 (UTC)"]);

    // Cinq mois de panne, heure d'été puis d'hiver ; sans instant dans l'annonce, celui de la mise en file.
    queue(&pool, Notice::PasskeyAdded, AGENT, number, "2026-07-04 12:00:00").await?;
    queue(&pool, Notice::Login, AGENT, number, "2026-12-01 12:00:00").await?;
    run(&pool, aged).await?;
    run(
        &pool,
        "UPDATE outbox SET payload = payload - 'at_us' WHERE payload->>'template' = 'agent_login' AND sent_at IS NULL",
    )
    .await?;
    run(&pool, "UPDATE service_settings SET time_zone = 'Europe/Paris'").await?;
    assert_eq!(count(at(&pool, "2026-12-11 12:00:00").await?).await?, 2);
    let mut sent = pass(&app, "2026-12-11 12:00:00").await?;
    sent.sort_by_key(|claimed| claimed.happened.clone());
    let dates: Vec<_> = sent.iter().map(|claimed| (claimed.notice, claimed.happened.as_str())).collect();
    let want =
        [(Notice::PasskeyAdded, "2026-07-04 14:00 (Europe/Paris)"), (Notice::Login, "2026-12-01 13:00 (Europe/Paris)")];
    assert_eq!(dates, want);

    // Une alerte d'avant l'allumage reste abandonnée, même si la première est partie avant la fin des balayages.
    queue(&pool, Notice::Login, AGENT, number, "2026-07-02 11:59:59").await?;
    // Un rappel de relecture d'hier est faux aujourd'hui : il garde ses 24 heures.
    queue(&pool, Notice::ArticlesToReview, AGENT, number, "2026-12-10 12:00:00").await?;
    run(&pool, aged).await?;
    let now = at(&pool, "2026-12-11 12:00:00").await?;
    assert_eq!(count(now).await?, 0);
    assert_eq!(notices::claim(&app, &cap, now).await?, None);
    assert_eq!(notices::sweep(&app, &cap, now).await?, Swept { stale: 2, ..Swept::default() });

    // Un fuseau que la base ne connaît plus ne retient pas l'alerte.
    run(&pool, "UPDATE service_settings SET time_zone = 'Europe/Atlantis'").await?;
    queue(&pool, Notice::Login, AGENT, number, "2026-12-12 12:00:00").await?;
    let sent = pass(&app, "2026-12-12 12:00:01").await?;
    let dates: Vec<_> = sent.iter().map(|claimed| claimed.happened.as_str()).collect();
    assert_eq!(dates, ["2026-12-12 12:00 (UTC)"]);
    Ok(())
}

/// Un passage par heure pendant dix jours de panne, des avis de toutes sortes jusqu'au bout : au retour, un seul email.
#[tokio::test]
async fn ac_p2_t40_ten_days_of_outage_end_in_one_email() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 5).await?;
    let all = numbers(&pool).await?;
    let [first, middle, last, soon, failed] = all.as_slice() else { return Err("cinq demandes".into()) };
    let cap = testkit::send_worker_capability();
    reply(&pool, *failed, "failed").await?;
    for (number, notice, utc) in [
        (first, Notice::Assigned, "2026-12-01 12:00:00"),
        (soon, Notice::SlaWarning, "2026-12-01 12:00:00"),
        (middle, Notice::Mentioned, "2026-12-08 12:00:00"),
        (last, Notice::Assigned, "2026-12-11 11:00:00"),
        (failed, Notice::ReplyFailed, "2026-12-11 11:30:00"),
    ] {
        queue(&pool, notice, AGENT, *number, utc).await?;
        let now = at(&pool, utc).await?;
        notices::sweep(&app, &cap, now).await?;
        while notices::gather(&app, &cap, now).await? {}
        if utc > "2026-12-04" {
            assert_eq!(waiting(&pool).await?, 1, "{utc}");
        }
    }
    // Tant que le résumé attend, un avis arrivé entre-temps ne part pas seul devant lui.
    queue(&pool, Notice::Mentioned, AGENT, *last, "2026-12-11 11:59:00").await?;
    let now = at(&pool, "2026-12-11 12:00:00").await?;
    let claimed = notices::claim(&app, &cap, now).await?.ok_or("le résumé")?;
    assert_eq!(claimed.notice, Notice::Digest);
    assert_eq!(notices::claim(&app, &cap, now).await?, None);
    assert!(!notices::gather(&app, &cap, now).await?, "un résumé en cours d'envoi n'est pas repris");
    assert!(notices::release(&app, &cap, &claimed, "network", std::time::Duration::from_secs(60), None, now).await?);
    // Répondue juste avant l'envoi : le délai proche n'est plus cité, même réuni depuis longtemps.
    let before = pass_digest(&app, &pool, "2026-12-11 12:01:00", None).await?;
    assert_eq!(before.assigned, [*first, *last, *soon]);
    let after = pass_digest(&app, &pool, "2026-12-11 12:01:00", Some(*soon)).await?;
    let digest =
        Digest { mentioned: vec![*middle, *last], assigned: vec![*first, *last], failed: vec![*failed], more: false };
    assert_eq!(after, digest);
    assert_eq!(waiting(&pool).await?, 0);
    Ok(())
}

/// Le seul résumé qui partirait à `utc`. Avec `answered`, cette demande reçoit d'abord une réponse, et il part.
async fn pass_digest(app: &PgPool, pool: &PgPool, utc: &str, answered: Option<i64>) -> R<Digest> {
    let (cap, now) = (testkit::send_worker_capability(), at(pool, utc).await?);
    while notices::gather(app, &cap, now).await? {}
    if let Some(number) = answered {
        reply(pool, number, "sent").await?;
    }
    let claimed = notices::claim(app, &cap, now).await?.ok_or("un résumé")?;
    assert_eq!(notices::claim(app, &cap, now).await?, None, "un seul email");
    if answered.is_some() {
        assert!(notices::finish_sent(app, &cap, &claimed, now).await?);
    } else {
        assert!(notices::release(app, &cap, &claimed, "network", std::time::Duration::ZERO, None, now).await?);
    }
    Ok(claimed.digest)
}

/// Un résumé refondu garde « il y en a d'autres », et perd les avis que l'agent a décochés depuis.
#[tokio::test]
async fn ac_p2_t40_merged_digest_follows_the_choices() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 2).await?;
    let all = numbers(&pool).await?;
    let [one, two] = all.as_slice() else { return Err("deux demandes".into()) };
    let cap = testkit::send_worker_capability();
    queue(&pool, Notice::Mentioned, AGENT, *one, "2026-12-01 12:00:00").await?;
    assert!(notices::gather(&app, &cap, at(&pool, "2026-12-04 12:00:00").await?).await?);
    run(&pool, "UPDATE outbox SET payload = payload || '{\"more\": true}' WHERE cancelled_at IS NULL").await?;
    run(&pool, "UPDATE agents SET muted_notices = '{conversation_mentioned}'").await?;
    queue(&pool, Notice::Assigned, AGENT, *two, "2026-12-04 12:01:00").await?;
    let sent = pass(&app, "2026-12-04 12:02:00").await?;
    let listed: Vec<_> = sent.iter().map(|c| c.digest.clone()).collect();
    assert_eq!(listed, [Digest { mentioned: vec![], assigned: vec![*two], failed: vec![], more: true }]);
    // Plus rien d'utile, mais « il y en a d'autres » : l'email part, il ne se perd pas dans la refonte.
    run(&pool, "UPDATE agents SET muted_notices = '{}'").await?;
    queue(&pool, Notice::Assigned, AGENT, *two, "2026-12-05 12:00:00").await?;
    assert!(notices::gather(&app, &cap, at(&pool, "2026-12-07 12:00:00").await?).await?);
    run(
        &pool,
        "UPDATE outbox SET payload = payload || '{\"more\": true}' WHERE cancelled_at IS NULL AND sent_at IS NULL",
    )
    .await?;
    queue(&pool, Notice::Assigned, AGENT, *one, "2026-12-07 12:01:00").await?;
    run(&pool, "UPDATE conversations SET status = 'resolved', status_by_kind = 'system'").await?;
    let sent = pass_digest(&app, &pool, "2026-12-07 12:02:00", None).await?;
    assert_eq!(sent, Digest { more: true, ..Digest::default() });
    Ok(())
}

/// Le rattrapage respecte les choix de l'agent : heures calmes, avis décochés, compte fermé.
#[tokio::test]
async fn ac_p2_t40_catch_up_respects_the_agent() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    let cap = testkit::send_worker_capability();
    choose(&app, AGENT, None, Some(("22:00", "07:00", "UTC"))).await?;
    queue(&pool, Notice::Mentioned, AGENT, number, "2026-12-01 12:00:00").await?;
    queue(&pool, Notice::SlaWarning, AGENT, number, "2026-12-01 12:00:00").await?;
    assert_eq!(pass(&app, "2026-12-11 23:00:00").await?, []);
    let morning = at(&pool, "2026-12-12 07:00:00").await?;
    for closed in [
        "UPDATE agents SET disabled_at = now()",
        "UPDATE agents SET disabled_at = NULL, role = 'viewer'",
        "UPDATE agents SET role = 'agent', muted_notices = '{conversation_mentioned,conversation_sla_warning}'",
    ] {
        run(&pool, closed).await?;
        assert!(!notices::gather(&app, &cap, morning).await?, "{closed}");
    }
    run(&pool, "UPDATE agents SET muted_notices = '{conversation_sla_warning}'").await?;
    let sent = pass(&app, "2026-12-12 07:00:00").await?;
    let listed: Vec<_> = sent.iter().map(|c| c.digest.clone()).collect();
    assert_eq!(listed, [Digest { mentioned: vec![number], assigned: vec![], failed: vec![], more: false }]);
    Ok(())
}

/// Le réglage borne l'attente d'un avis de demande, jamais celle d'une alerte de sécurité : ici aucun email n'est encore parti,
/// elle garde ses 24 heures.
#[tokio::test]
async fn ac_p2_t40_keep_hours_drop_request_notices_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    let (cap, written) = (testkit::send_worker_capability(), "2026-12-01 12:00:00");
    // Délai réglé, instant, et ce qui est abandonné : une mention tient 48 heures au moins.
    for (hours, utc, stale) in [
        (0, "2027-06-01 12:00:00", 1),
        (24, "2026-12-02 11:59:59", 0),
        (24, "2026-12-02 12:00:00", 2),
        (24, "2026-12-03 11:59:59", 2),
        (24, "2026-12-03 12:00:00", 3),
        (72, "2026-12-04 11:59:59", 1),
        (72, "2026-12-04 12:00:00", 3),
    ] {
        run(&pool, "DELETE FROM outbox").await?;
        keep(&pool, hours).await?;
        for notice in [Notice::Mentioned, Notice::SlaWarning, Notice::Login] {
            queue(&pool, notice, AGENT, number, written).await?;
        }
        let now = at(&pool, utc).await?;
        // Balayé ou non, `claim` ne prend pas ce qui est trop vieux.
        let mut taken = 0_u64;
        let mut alerts = 0;
        while let Some(claimed) = notices::claim(&app, &cap, now).await? {
            taken += 1;
            alerts += u64::from(claimed.notice == Notice::Login);
        }
        assert_eq!(alerts, u64::from(stale == 0), "{hours} {utc} : l'alerte tient 24 heures, quel que soit le réglage");
        assert!(taken <= 3 - stale, "{hours} {utc} : {taken}");
        run(&pool, "UPDATE outbox SET lease_until = NULL, attempts = 0").await?;
        let swept = notices::sweep(&app, &cap, now).await?;
        assert_eq!(swept, Swept { stale, ..Swept::default() }, "{hours} {utc}");
    }
    Ok(())
}
