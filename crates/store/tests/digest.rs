//! P2-T12d : résumé quotidien d'un agent (F-NOTIF-1, AC-NOTIF-6). À son heure, ses mentions et assignations en attente
//! partent dans un seul email. Données inventées, domaines `example.*`.

use domain::notice::{MutedNotices, Notice};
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

#[tokio::test]
async fn ac_p2_t12_digest_groups_the_day_into_one_email() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 3).await?;
    let all = numbers(&pool).await?;
    let [one, two, three] = all.as_slice() else { return Err("trois demandes".into()) };
    choose(&app, AGENT, Some(("08:00", "Europe/Paris")), None).await?;
    // Deux mentions dans la même demande n'y font qu'une ligne ; la même demande peut être dans les deux listes.
    for (notice, number, utc) in [
        (Notice::Mentioned, one, "2026-12-28 09:00:00"),
        (Notice::Mentioned, one, "2026-12-28 09:30:00"),
        (Notice::Assigned, one, "2026-12-28 10:00:00"),
        (Notice::Assigned, three, "2026-12-28 11:00:00"),
        (Notice::Mentioned, two, "2026-12-29 06:59:59"),
    ] {
        queue(&pool, notice, AGENT, *number, utc).await?;
    }
    // 8 h à Paris en décembre : 7 h UTC. Avant, rien ne part, et rien n'est perdu.
    assert_eq!(pass(&app, "2026-12-29 06:59:59").await?, []);
    assert_eq!(waiting(&pool).await?, 5);
    let sent = pass(&app, "2026-12-29 07:00:00").await?;
    let [digest] = sent.as_slice() else { return Err(format!("un seul email : {sent:?}").into()) };
    assert_eq!((digest.notice, digest.to.as_str(), digest.attempts), (Notice::Digest, "a@example.org", 1));
    let listed = Digest { mentioned: vec![*one, *two], assigned: vec![*one, *three], failed: vec![], more: false };
    assert_eq!(digest.digest, listed);
    assert_eq!(waiting(&pool).await?, 0, "les avis réunis ne partent pas une seconde fois");
    // Arrivé juste après l'heure : au résumé du lendemain. Rien de nouveau ensuite : pas d'email.
    queue(&pool, Notice::Mentioned, AGENT, *three, "2026-12-29 07:00:01").await?;
    assert_eq!(pass(&app, "2026-12-29 07:00:02").await?, []);
    assert_eq!(pass(&app, "2026-12-30 06:59:59").await?, []);
    let next = pass(&app, "2026-12-30 07:00:00").await?;
    assert_eq!(kinds(&next), [Notice::Digest]);
    assert_eq!(pass(&app, "2026-12-31 07:00:00").await?, []);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_digest_spares_urgent_notices_and_colleagues() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    let noon = "2026-12-28 12:00:00";
    for notice in Notice::ALL.into_iter().filter(|n| *n != Notice::Digest) {
        queue(&pool, notice, AGENT, number, noon).await?;
    }
    queue(&pool, Notice::Mentioned, OTHER, number, noon).await?;
    let mut sent: Vec<_> = pass(&app, noon).await?.into_iter().map(|c| (c.to, c.notice.as_str())).collect();
    sent.sort_unstable();
    let now = Notice::ALL.into_iter().filter(|n| *n != Notice::Digest && !Notice::GROUPED.contains(n));
    let mut expected: Vec<_> = now.map(|n| ("a@example.org".to_owned(), n.as_str())).collect();
    expected.push(("b@example.org".to_owned(), Notice::Mentioned.as_str()));
    expected.sort_unstable();
    assert_eq!(sent, expected);
    assert_eq!(notices::schedule(&app, AgentId::parse(OTHER)?).await?, Schedule::default(), "éteint par défaut");
    // Résumé retiré : ce qui attendait part au passage suivant, un par un.
    choose(&app, AGENT, None, None).await?;
    let mut left = kinds(&pass(&app, "2026-12-28 12:01:00").await?);
    left.sort_by_key(|n| n.as_str());
    assert_eq!(left, [Notice::Assigned, Notice::Mentioned]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_digest_waits_for_the_end_of_quiet_hours() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    // Résumé à 22 h 05, juste après le début de 16 heures calmes : le plus long retard possible.
    choose(&app, AGENT, Some(("22:05", "Europe/Paris")), Some(("22:00", "14:00", "Europe/Paris"))).await?;
    queue(&pool, Notice::Assigned, AGENT, number, "2026-12-27 21:05:01").await?;
    assert_eq!(pass(&app, "2026-12-28 13:00:00").await?, [], "l'heure du résumé n'est pas encore passée");
    assert_eq!(pass(&app, "2026-12-28 21:05:01").await?, []);
    assert_eq!(pass(&app, "2026-12-29 12:59:59").await?, []);
    assert_eq!(waiting(&pool).await?, 1, "retenu près de 40 heures, pas perdu");
    assert_eq!(kinds(&pass(&app, "2026-12-29 13:00:00").await?), [Notice::Digest]);
    // Un résumé déjà écrit, mais pas parti, attend lui aussi la fin des heures calmes.
    choose(&app, AGENT, Some(("21:59", "Europe/Paris")), Some(("22:00", "07:00", "Europe/Paris"))).await?;
    queue(&pool, Notice::Assigned, AGENT, number, "2026-12-29 14:00:00").await?;
    let (cap, before) = (testkit::send_worker_capability(), at(&pool, "2026-12-29 20:59:30").await?);
    assert!(notices::gather(&app, &cap, before).await?);
    assert_eq!(notices::claim(&app, &cap, at(&pool, "2026-12-29 21:00:00").await?).await?, None);
    assert_eq!(kinds(&pass(&app, "2026-12-30 06:00:00").await?), [Notice::Digest]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_digest_follows_the_clock_of_the_zone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    // Un avis écrit à la première heure part à la seconde, pas une seconde avant.
    for (digest, written, before, due) in [
        (("08:00", "Asia/Kolkata"), "2026-12-28 12:00:00", "2026-12-29 02:29:59", "2026-12-29 02:30:00"),
        (("23:30", "America/New_York"), "2026-12-28 12:00:01", "2026-12-29 04:29:59", "2026-12-29 04:30:00"),
        (("00:00", "UTC"), "2027-01-02 12:00:00", "2027-01-02 23:59:59", "2027-01-03 00:00:00"),
        // Passage à l'heure d'été : 2 h 30 n'existe pas ce jour-là, le résumé part à 3 h 30.
        (("02:30", "Europe/Paris"), "2027-03-27 12:00:00", "2027-03-28 01:29:59", "2027-03-28 01:30:00"),
        // Passage à l'heure d'hiver : 2 h 30 existe deux fois, le résumé part une fois, à la seconde.
        (("02:30", "Europe/Paris"), "2027-10-30 12:00:00", "2027-10-31 01:29:59", "2027-10-31 01:30:00"),
        (("08:00", "Europe/Paris"), "2027-07-01 07:00:00", "2027-07-02 05:59:59", "2027-07-02 06:00:00"),
    ] {
        choose(&app, AGENT, Some(digest), None).await?;
        queue(&pool, Notice::Mentioned, AGENT, number, written).await?;
        assert_eq!(pass(&app, before).await?, [], "{digest:?} {before}");
        assert_eq!(kinds(&pass(&app, due).await?), [Notice::Digest], "{digest:?} {due}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_digest_leaves_out_what_is_already_handled() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 5).await?;
    let all = numbers(&pool).await?;
    let [read, resolved, spam, moved, kept] = all.as_slice() else { return Err("cinq demandes".into()) };
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    let written = "2026-12-28 12:00:00";
    queue(&pool, Notice::Mentioned, AGENT, *read, written).await?;
    for number in [resolved, spam, moved, kept] {
        queue(&pool, Notice::Assigned, AGENT, *number, written).await?;
    }
    sqlx::query("UPDATE note_mentions SET seen_at = now()").execute(&pool).await?;
    for (number, status) in [(resolved, "resolved"), (spam, "spam")] {
        sqlx::query("UPDATE conversations SET status = $2::conv_status, status_by_kind = 'system' WHERE number = $1")
            .bind(number)
            .bind(status)
            .execute(&pool)
            .await?;
    }
    sqlx::query("UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1")
        .bind(moved)
        .bind(OTHER)
        .execute(&pool)
        .await?;
    let sent = pass(&app, "2026-12-29 08:00:00").await?;
    let listed: Vec<_> = sent.iter().map(|c| c.digest.clone()).collect();
    assert_eq!(listed, [Digest { mentioned: vec![], assigned: vec![*kept], failed: vec![], more: false }]);
    assert_eq!(waiting(&pool).await?, 0);
    // Plus rien d'utile : aucun email, et la file est vide.
    queue(&pool, Notice::Assigned, AGENT, *resolved, "2026-12-29 12:00:00").await?;
    let (cap, now) = (testkit::send_worker_capability(), at(&pool, "2026-12-30 08:00:00").await?);
    assert!(notices::gather(&app, &cap, now).await?);
    assert_eq!(waiting(&pool).await?, 0);
    assert_eq!(pass(&app, "2026-12-30 08:00:00").await?, []);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_digest_respects_muted_and_closed_accounts() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    let cap = testkit::send_worker_capability();
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    let (written, due) = ("2026-12-28 12:00:00", at(&pool, "2026-12-29 08:00:00").await?);
    queue(&pool, Notice::Mentioned, AGENT, number, written).await?;
    queue(&pool, Notice::Assigned, AGENT, number, written).await?;
    let agent = AgentId::parse(AGENT)?;
    notices::set_muted(&app, agent, &MutedNotices::parse(["conversation_mentioned"]).ok_or("nom")?).await?;
    // Sans balayage : un avis décoché n'entre pas dans le résumé, et reste à annuler.
    assert!(notices::gather(&app, &cap, due).await?);
    assert_eq!(waiting(&pool).await?, 2);
    queue(&pool, Notice::Assigned, AGENT, number, "2026-12-29 12:00:00").await?;
    // Le compte est désactivé, ou devient lecteur, avant l'envoi : le résumé écrit ne part pas, sans alerte.
    for closed in ["disabled_at = now()", "role = 'viewer'"] {
        let sql = format!("UPDATE agents SET {closed} WHERE id = '{AGENT}'");
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
        assert_eq!(notices::claim(&app, &cap, due).await?, None, "{closed}");
        assert!(!notices::gather(&app, &cap, at(&pool, "2026-12-30 08:00:00").await?).await?, "{closed}");
        sqlx::raw_sql("UPDATE agents SET disabled_at = NULL, role = 'agent'").execute(&pool).await?;
    }
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(AGENT).execute(&pool).await?;
    let swept = notices::sweep(&app, &cap, due).await?;
    assert_eq!(swept, Swept { muted: 1, outdated: 2, ..Swept::default() });
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_digest_is_bounded_and_written_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let listed = usize::from(domain::limits::DIGEST_LISTED_MAX);
    let app = fixture(&pool, i32::from(domain::limits::DIGEST_LISTED_MAX) + 1).await?;
    let all = numbers(&pool).await?;
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    for number in all.iter().take(listed) {
        queue(&pool, Notice::Assigned, AGENT, *number, "2026-12-28 12:00:00").await?;
    }
    let sent = pass(&app, "2026-12-29 08:00:00").await?;
    let sizes =
        |sent: &[ClaimedNotice]| sent.iter().map(|c| (c.digest.assigned.len(), c.digest.more)).collect::<Vec<_>>();
    assert_eq!(sizes(&sent), [(listed, false)]);
    // Un avis enregistré en retard, après le résumé du jour : pas de second résumé, il attend le suivant.
    queue(&pool, Notice::Assigned, AGENT, *all.first().ok_or("demande")?, "2026-12-29 07:59:59").await?;
    assert_eq!(pass(&app, "2026-12-29 08:00:05").await?, []);
    assert_eq!(waiting(&pool).await?, 1);
    for number in &all {
        queue(&pool, Notice::Assigned, AGENT, *number, "2026-12-29 12:00:00").await?;
    }
    let sent = pass(&app, "2026-12-30 08:00:00").await?;
    assert_eq!(sizes(&sent), [(listed, true)]);
    assert_eq!(waiting(&pool).await?, 0);
    Ok(())
}

/// Un autre travailleur tient les avis de l'agent : celui-ci ne l'attend pas et n'écrit pas un second résumé.
#[tokio::test]
async fn ac_p2_t12_digest_in_progress_elsewhere_is_left_alone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    queue(&pool, Notice::Mentioned, AGENT, number, "2026-12-28 12:00:00").await?;
    let (cap, now) = (testkit::send_worker_capability(), at(&pool, "2026-12-29 08:00:00").await?);
    let mut other = pool.begin().await?;
    sqlx::query("SELECT id FROM outbox FOR UPDATE").execute(&mut *other).await?;
    assert!(!notices::gather(&app, &cap, now).await?);
    assert_eq!(waiting(&pool).await?, 1, "rien d'écrit, rien d'annulé");
    other.rollback().await?;
    assert_eq!(kinds(&pass(&app, "2026-12-29 08:00:00").await?), [Notice::Digest]);
    Ok(())
}

/// Au-delà de `DIGEST_NOTICES_MAX`, le résumé dit qu'il y en a d'autres, et le reste le rejoint avant l'envoi (P2-T40a).
#[tokio::test]
async fn ac_p2_t12_digest_says_when_notices_are_left() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    let written = at(&pool, "2026-12-28 12:00:00").await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', 'conversation_assigned:' || n, jsonb_build_object('template', 'conversation_assigned',
                'agent_id', $1::text, 'about', $1::text, 'at_us', $2::bigint, 'conversation', $3::bigint)
         FROM generate_series(1, $4) n",
    )
    .bind(AGENT)
    .bind(written.as_unix_micros())
    .bind(number)
    .bind(i32::from(domain::limits::DIGEST_NOTICES_MAX) + 1)
    .execute(&pool)
    .await?;
    let cap = testkit::send_worker_capability();
    assert!(notices::gather(&app, &cap, at(&pool, "2026-12-29 08:00:00").await?).await?);
    assert_eq!(waiting(&pool).await?, 2, "le résumé, et l'avis de trop");
    let sent = pass(&app, "2026-12-29 08:00:01").await?;
    let listed: Vec<_> = sent.iter().map(|c| c.digest.clone()).collect();
    assert_eq!(listed, [Digest { mentioned: vec![], assigned: vec![number], failed: vec![], more: true }]);
    assert_eq!(waiting(&pool).await?, 0);
    Ok(())
}

/// Un fuseau que PostgreSQL ne connaît plus (nouvelle version) : les avis partent un par un, rien ne se bloque.
#[tokio::test]
async fn ac_p2_t12_digest_with_a_forgotten_zone_blocks_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    choose(&app, AGENT, Some(("08:00", "UTC")), None).await?;
    choose(&app, OTHER, Some(("08:00", "UTC")), None).await?;
    sqlx::query("UPDATE agents SET digest_zone = 'Europe/Atlantis' WHERE id = $1::uuid")
        .bind(AGENT)
        .execute(&app)
        .await?;
    queue(&pool, Notice::Mentioned, AGENT, number, "2026-12-28 12:00:00").await?;
    queue(&pool, Notice::Mentioned, OTHER, number, "2026-12-28 12:00:00").await?;
    let mut sent = kinds(&pass(&app, "2026-12-29 08:00:00").await?);
    sent.sort_by_key(|n| n.as_str());
    assert_eq!(sent, [Notice::Digest, Notice::Mentioned]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_grouped_notices_expire_later_than_the_others() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let number = *numbers(&pool).await?.first().ok_or("demande")?;
    let cap = testkit::send_worker_capability();
    sqlx::query("UPDATE service_settings SET notice_keep_hours = 24").execute(&pool).await?;
    for notice in [Notice::Mentioned, Notice::Assigned, Notice::ReplyFailed] {
        queue(&pool, notice, AGENT, number, "2026-12-28 12:00:00").await?;
    }
    let late = at(&pool, "2026-12-30 11:59:59").await?;
    assert_eq!(notices::sweep(&app, &cap, late).await?, Swept { stale: 1, ..Swept::default() });
    assert!(notices::claim(&app, &cap, late).await?.is_some(), "une mention reste vraie deux jours");
    let over = at(&pool, "2026-12-30 12:00:00").await?;
    assert_eq!(notices::claim(&app, &cap, over).await?, None);
    assert_eq!(notices::sweep(&app, &cap, over).await?, Swept { stale: 1, ..Swept::default() });
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_database_bounds_the_digest() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool, 1).await?;
    let agent = AgentId::parse(AGENT)?;
    choose(&app, AGENT, Some(("08:00", "UTC")), Some(("22:00", "07:00", "Europe/Paris"))).await?;
    let kept = notices::schedule(&app, agent).await?;
    let unknown = Schedule { digest: Some(DailyDigest::parse("09:00", "Europe/Atlantis")?), quiet: None };
    assert!(!notices::set_schedule(&app, agent, &unknown).await?);
    assert_eq!(notices::schedule(&app, agent).await?, kept, "fuseau inconnu : rien n'est écrit");
    for (accepted, values) in [
        (true, "'00:00', 'UTC'"),
        (true, "NULL, NULL"),
        (false, "'08:00', NULL"),
        (false, "NULL, 'UTC'"),
        (false, "'08:00', ''"),
    ] {
        let sql = format!("UPDATE agents SET (digest_at, digest_zone) = ({values}) WHERE id = '{AGENT}'");
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&app).await;
        assert_eq!(done.is_ok(), accepted, "{values}");
    }
    Ok(())
}
