//! P2-T4c (F-SLA-1, F-INBOX-1) : échéances de première réponse et de résolution par priorité, vues « En retard » et
//! « Bientôt en retard ». Résoudre, rouvrir, classer en spam et répondre passent par `decide` et le dépôt, comme dans
//! l'application. Écrits à la main : le message reçu (daté par l'horloge de l'application), l'annulation d'une réponse, les
//! statuts « en attente » et « fermée », et l'événement d'ouverture ou la date de création des tests de repli. Données inventées.

use domain::authz::{CanAssign, can_assign, can_reply};
use domain::conversation::Priority;
use domain::decide::{Command, State, decide};
use domain::inbox::InboxView;
use domain::reply::ReplyBody;
use domain::role::Role;
use domain::sla::{SlaPolicy, SlaTargets};
use domain::{AgentId, ConversationId, Timestamp};
use sqlx::PgPool;
use store::conversation::{Change, PgRepo};
use store::inbox::{self, ListFilter, SlaClock, SlaMark};
use store::reply::{QueuedReply, new_message_id, queue_public_reply};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ME: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW_S: i64 = 1_796_205_600;
const HOUR_S: i64 = 3_600;

fn at(offset_s: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros((NOW_S + offset_s) * 1_000_000)?)
}

fn clock(policy: SlaPolicy) -> TestResult<SlaClock> {
    Ok(SlaClock { policy, soon: domain::service_settings::Reminders::default().soon(), now: at(0)? })
}

fn me() -> TestResult<AgentId> {
    Ok(AgentId::parse(ME)?)
}

fn assign_cap() -> TestResult<CanAssign> {
    Ok(can_assign(&testkit::active_principal(me()?, Role::Agent)?)?)
}

/// L'agent et une boîte de réception, au mode d'envoi donné (`live` ou `parallel`).
async fn setup(pool: &PgPool, send_mode: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'moi@example.org', 'Agent', 'agent')",
    )
    .bind(ME)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, send_mode)
         VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', $1)",
    )
    .bind(send_mode)
    .execute(pool)
    .await?;
    Ok(())
}

/// Une demande ouverte de priorité `priority` dont le premier message a été reçu `age_s` secondes avant l'instant de
/// lecture. La ligne elle-même est créée maintenant (`created_at` par défaut, bien après) : seule la réception compte.
async fn request(pool: &PgPool, priority: &str, age_s: i64) -> TestResult<(ConversationId, i64)> {
    let (id, number): (String, i64) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id, status)
                    SELECT 'contact-' || gen_random_uuid() || '@example.net', id, 'verified' FROM c),
              v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since, priority)
                    SELECT c.id, (SELECT id FROM mailboxes), 'email', 'open', now(), $1::conv_priority FROM c
                    RETURNING id, number, contact_id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                    SELECT id, 'inbound', contact_id, 'Salam', to_timestamp($2::bigint) FROM v)
         SELECT id::text, number FROM v",
    )
    .bind(priority)
    .bind(NOW_S - age_s)
    .fetch_one(pool)
    .await?;
    Ok((ConversationId::parse(&id)?, number))
}

/// Décide `command` sur l'état lu et l'écrit, à l'instant `offset_s` secondes après l'instant de lecture.
async fn act(pool: &PgPool, id: ConversationId, command: Command, offset_s: i64) -> TestResult {
    let repo = PgRepo::new(pool.clone());
    let state = State::Opened(Box::new(repo.load(id).await?.ok_or("absente")?));
    let decided = decide(&state, command, at(offset_s)?)?;
    repo.commit(Change { decided: &decided, now: at(offset_s)?, outbox: &[], audit: None }).await?;
    Ok(())
}

/// Une réponse publique mise en file par l'agent, `offset_s` secondes après l'instant de lecture.
async fn reply(pool: &PgPool, id: ConversationId, offset_s: i64) -> TestResult {
    let repo = PgRepo::new(pool.clone());
    let state = State::Opened(Box::new(repo.load(id).await?.ok_or("absente")?));
    let State::Opened(c) = &state else { return Err("absente".into()) };
    let cap = can_reply(&testkit::active_principal(me()?, Role::Agent)?)?;
    let message = new_message_id(pool).await?;
    let decided = decide(&state, Command::SendPublicReply { cap, expected: c.version(), message }, at(offset_s)?)?;
    let body = ReplyBody::parse("Wa alaykum salam").map_err(|_| "corps refusé")?;
    let queued = QueuedReply {
        decided: &decided,
        body: &body,
        now: at(offset_s)?,
        cancel: domain::reply::CancelWindow::default(),
        actions: &domain::response_actions::MacroActions::none(),
        files: &[],
    };
    queue_public_reply(pool, queued).await?;
    Ok(())
}

async fn listed(pool: &PgPool, view: InboxView, sla: SlaClock) -> TestResult<Vec<(i64, SlaMark)>> {
    let mut conn = pool.acquire().await?;
    let page = inbox::list(&mut conn, view, me()?, None, ListFilter::default(), sla).await?;
    let mut rows: Vec<(i64, SlaMark)> = page.rows.into_iter().map(|row| (row.number, row.sla)).collect();
    rows.sort_unstable_by_key(|(number, _)| *number);
    Ok(rows)
}

fn numbers(rows: &[(i64, SlaMark)]) -> Vec<i64> {
    rows.iter().map(|(number, _)| *number).collect()
}

/// F-SLA-1 : sans réponse, 24 h après la réception la demande est en retard (l'instant exact compris) ; dans les 4 h
/// qui précèdent, bientôt en retard ; avant, ni l'un ni l'autre. La création de la ligne (maintenant) ne compte pas.
#[tokio::test]
async fn ac_p2_t4_first_response_deadline_marks_late_and_soon() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let (_, late) = request(&pool, "normal", 24 * HOUR_S).await?;
    let (_, soon) = request(&pool, "normal", 20 * HOUR_S).await?;
    let (_, fresh) = request(&pool, "normal", 20 * HOUR_S - 1).await?;
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [late]);
    assert_eq!(numbers(&listed(&pool, InboxView::Soon, sla).await?), [soon]);
    let marks = listed(&pool, InboxView::Open, sla).await?;
    let expected = [(late, SlaMark::Late), (soon, SlaMark::Soon), (fresh, SlaMark::OnTime)];
    assert_eq!(marks, expected, "la marque suit la demande dans toutes les vues");
    Ok(())
}

/// Une réponse mise en file met fin à l'échéance de première réponse, et une réponse retenue en marche parallèle aussi.
#[tokio::test]
async fn ac_p2_t4_first_reply_ends_first_response_deadline() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "parallel").await?;
    let (answered, _) = request(&pool, "normal", 25 * HOUR_S).await?;
    reply(&pool, answered, -HOUR_S).await?;
    let (held, _) = request(&pool, "normal", 25 * HOUR_S).await?;
    reply(&pool, held, -HOUR_S).await?;
    store::send::hold(&pool, &testkit::send_worker_capability(), at(0)?).await?;
    let delivery: Vec<String> =
        sqlx::query_scalar("SELECT delivery::text FROM messages WHERE kind = 'public_reply'").fetch_all(&pool).await?;
    assert_eq!(delivery, ["held", "held"], "marche parallèle : les deux réponses sont retenues");
    let (_, silent) = request(&pool, "normal", 25 * HOUR_S).await?;
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [silent]);
    Ok(())
}

/// Une réponse annulée n'a pas atteint le contact : l'échéance de première réponse court toujours.
#[tokio::test]
async fn ac_p2_t4_cancelled_reply_keeps_first_response_deadline() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let (id, number) = request(&pool, "normal", 25 * HOUR_S).await?;
    reply(&pool, id, -HOUR_S).await?;
    sqlx::query("UPDATE outbox SET cancelled_at = now()").execute(&pool).await?;
    sqlx::query("UPDATE messages SET delivery = 'cancelled' WHERE kind = 'public_reply'").execute(&pool).await?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, clock(SlaPolicy::default())?).await?), [number]);
    Ok(())
}

/// L'échéance de résolution (72 h) court depuis la réception ; résolue puis rouverte, la demande retrouve une échéance,
/// comptée depuis la réouverture.
#[tokio::test]
async fn ac_p2_t4_resolution_deadline_restarts_at_reopening() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let (late_id, late) = request(&pool, "normal", 72 * HOUR_S).await?;
    reply(&pool, late_id, -71 * HOUR_S).await?;
    let (soon_id, soon) = request(&pool, "normal", 68 * HOUR_S).await?;
    reply(&pool, soon_id, -67 * HOUR_S).await?;
    let (reopened_id, reopened) = request(&pool, "normal", 200 * HOUR_S).await?;
    reply(&pool, reopened_id, -199 * HOUR_S).await?;
    act(&pool, reopened_id, Command::Resolve { cap: assign_cap()? }, -198 * HOUR_S).await?;
    act(&pool, reopened_id, Command::Reopen { cap: assign_cap()? }, -69 * HOUR_S).await?;
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [late]);
    assert_eq!(numbers(&listed(&pool, InboxView::Soon, sla).await?), [soon, reopened], "rouverte il y a 69 h");
    // P2-T40a : le seuil est celui de l'équipe, borne comprise.
    let hours = |hours| SlaClock { soon: std::time::Duration::from_hours(hours), ..sla };
    assert_eq!(numbers(&listed(&pool, InboxView::Soon, hours(2)).await?), [0_i64; 0]);
    assert_eq!(numbers(&listed(&pool, InboxView::Soon, hours(3)).await?), [reopened]);
    let later = SlaClock { now: at(3 * HOUR_S)?, ..sla };
    assert!(numbers(&listed(&pool, InboxView::Late, later).await?).contains(&reopened), "72 h après la réouverture");
    Ok(())
}

/// Seules les demandes ouvertes (au tour de l'équipe) sont en retard : en attente du contact, en pause, résolues,
/// fermées ou spam, jamais.
#[tokio::test]
async fn ac_p2_t4_late_only_for_open_requests() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let (_, open) = request(&pool, "normal", 100 * HOUR_S).await?;
    let (resolved, _) = request(&pool, "normal", 100 * HOUR_S).await?;
    act(&pool, resolved, Command::Resolve { cap: assign_cap()? }, -HOUR_S).await?;
    let (spam, _) = request(&pool, "normal", 100 * HOUR_S).await?;
    act(&pool, spam, Command::MarkSpam { cap: assign_cap()? }, -HOUR_S).await?;
    let (snoozed, _) = request(&pool, "normal", 100 * HOUR_S).await?;
    act(&pool, snoozed, Command::Snooze { cap: assign_cap()?, until: at(HOUR_S)? }, -HOUR_S).await?;
    for status in ["pending", "closed"] {
        let (id, _) = request(&pool, "normal", 100 * HOUR_S).await?;
        sqlx::query("UPDATE conversations SET status = $1::conv_status WHERE id = $2::uuid")
            .bind(status)
            .bind(id.to_string())
            .execute(&pool)
            .await?;
    }
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [open]);
    let marks = listed(&pool, InboxView::Resolved, sla).await?;
    assert!(marks.iter().all(|(_, mark)| *mark == SlaMark::OnTime), "{marks:?}");
    Ok(())
}

/// Chaque priorité a ses objectifs : avec 4 h pour les urgentes, une urgente reçue il y a 5 h est en retard, une
/// normale du même âge non.
#[tokio::test]
async fn ac_p2_t4_sla_follows_priority_targets() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let (_, urgent) = request(&pool, "urgent", 5 * HOUR_S).await?;
    request(&pool, "normal", 5 * HOUR_S).await?;
    let policy = SlaPolicy::default().with(Priority::Urgent, SlaTargets::from_hours(4, 24)?);
    assert_eq!(numbers(&listed(&pool, InboxView::Late, clock(policy)?).await?), [urgent]);
    Ok(())
}

/// Les compteurs des deux vues comptent exactement ce que les listes montrent : réponse en file, réponse retenue,
/// demande résolue puis rouverte, priorité urgente, et une demande en attente du contact.
#[tokio::test]
async fn ac_p2_t4_sla_counts_match_lists() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "parallel").await?;
    for age in [100, 30, 25, 22, 21, 5] {
        request(&pool, "normal", age * HOUR_S).await?;
    }
    let (answered, _) = request(&pool, "normal", 30 * HOUR_S).await?;
    reply(&pool, answered, -29 * HOUR_S).await?;
    let (held, _) = request(&pool, "normal", 70 * HOUR_S).await?;
    reply(&pool, held, -69 * HOUR_S).await?;
    store::send::hold(&pool, &testkit::send_worker_capability(), at(0)?).await?;
    let (reopened, _) = request(&pool, "normal", 300 * HOUR_S).await?;
    reply(&pool, reopened, -298 * HOUR_S).await?;
    act(&pool, reopened, Command::Resolve { cap: assign_cap()? }, -297 * HOUR_S).await?;
    act(&pool, reopened, Command::Reopen { cap: assign_cap()? }, -69 * HOUR_S).await?;
    request(&pool, "urgent", 5 * HOUR_S).await?;
    let (pending, _) = request(&pool, "normal", 100 * HOUR_S).await?;
    sqlx::query("UPDATE conversations SET status = 'pending' WHERE id = $1::uuid")
        .bind(pending.to_string())
        .execute(&pool)
        .await?;
    let policy = SlaPolicy::default().with(Priority::Urgent, SlaTargets::from_hours(4, 24)?);
    let sla = clock(policy)?;
    let mut conn = pool.acquire().await?;
    let late = inbox::late_counts(&mut conn, sla).await?;
    let counts = inbox::counts(&mut conn, me()?, late).await?;
    drop(conn);
    // En retard : 100 h, 30 h, 25 h, l'urgente ; bientôt : 22 h, 21 h, la retenue (70 h), la rouverte (69 h depuis la réouverture).
    assert_eq!((counts.late, counts.soon), (4, 4));
    assert_eq!(counts.late, i64::try_from(listed(&pool, InboxView::Late, sla).await?.len())?);
    assert_eq!(counts.soon, i64::try_from(listed(&pool, InboxView::Soon, sla).await?.len())?);
    Ok(())
}

/// Résolue sans réponse puis rouverte : l'échéance de première réponse repart elle aussi de la réouverture, au lieu de
/// marquer la demande en retard dès qu'elle est rouverte (relecture de la PR 291).
#[tokio::test]
async fn ac_p2_t4_reopened_without_reply_restarts_first_response_deadline() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let (id, number) = request(&pool, "normal", 200 * HOUR_S).await?;
    act(&pool, id, Command::Resolve { cap: assign_cap()? }, -190 * HOUR_S).await?;
    act(&pool, id, Command::Reopen { cap: assign_cap()? }, -HOUR_S).await?;
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(listed(&pool, InboxView::Open, sla).await?, [(number, SlaMark::OnTime)], "rouverte il y a 1 h");
    let later = SlaClock { now: at(23 * HOUR_S)?, ..sla };
    assert_eq!(listed(&pool, InboxView::Open, later).await?, [(number, SlaMark::Late)], "24 h après la réouverture");
    Ok(())
}

/// Une demande ouverte sans message reçu, créée `created_s` secondes avant l'instant de lecture, avec un événement
/// d'ouverture daté `opened_s` secondes avant s'il est donné.
async fn without_message(pool: &PgPool, created_s: i64, opened_s: Option<i64>) -> TestResult<i64> {
    let (id, number): (String, i64) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since, created_at)
         SELECT c.id, (SELECT id FROM mailboxes), 'email', 'open', now(), to_timestamp($1::bigint) FROM c
         RETURNING id::text, number",
    )
    .bind(NOW_S - created_s)
    .fetch_one(pool)
    .await?;
    if let Some(opened_s) = opened_s {
        sqlx::query(
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             VALUES ($1::uuid, 'ConversationOpened', '{}', 'system', to_timestamp($2::bigint))",
        )
        .bind(id)
        .bind(NOW_S - opened_s)
        .execute(pool)
        .await?;
    }
    Ok(number)
}

/// Sans message reçu, le départ est l'événement d'ouverture ; sans lui, la création de la ligne.
#[tokio::test]
async fn ac_p2_t4_deadline_start_falls_back_to_opening_then_creation() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let opened_long_ago = without_message(&pool, HOUR_S, Some(25 * HOUR_S)).await?;
    let opened_just_now = without_message(&pool, 25 * HOUR_S, Some(HOUR_S)).await?;
    let created_long_ago = without_message(&pool, 25 * HOUR_S, None).await?;
    let created_just_now = without_message(&pool, HOUR_S, None).await?;
    let marks = listed(&pool, InboxView::Open, clock(SlaPolicy::default())?).await?;
    let expected = [
        (opened_long_ago, SlaMark::Late),
        (opened_just_now, SlaMark::OnTime),
        (created_long_ago, SlaMark::Late),
        (created_just_now, SlaMark::OnTime),
    ];
    assert_eq!(marks, expected, "l'événement d'ouverture passe avant la création de la ligne");
    Ok(())
}

/// La règle SLA est écrite une seule fois, dans une fonction SQL lue par la liste et par les compteurs : STABLE,
/// `search_path` figé, exécutable par le seul `app_rw` (en plus de son propriétaire).
#[tokio::test]
async fn ac_p2_t4_sla_rule_in_one_sql_function() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (volatility, config, grants): (String, Vec<String>, Vec<String>) = sqlx::query_as(
        "SELECT p.provolatile::text, coalesce(p.proconfig, '{}'),
                ARRAY(SELECT CASE WHEN g.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(g.grantee) END || ' ' || g.privilege_type
                      FROM aclexplode(p.proacl) g WHERE g.grantee <> p.proowner ORDER BY 1)
         FROM pg_proc p WHERE p.proname = 'conversation_sla'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(volatility, "s");
    assert_eq!(config, ["search_path=pg_catalog, pg_temp"]);
    assert_eq!(grants, ["app_rw EXECUTE"]);
    let source = include_str!("../src/inbox.rs");
    assert!(!source.contains("'public_reply' AND m.delivery IN ('queued', 'sent', 'held')"), "règle recopiée hors SQL");
    assert_eq!(source.matches("FROM conversation_sla(").count(), 2, "la liste et les compteurs lisent la règle");
    // `conversation_due`, qui porte la règle (P2-T56a), n'a pas de réglage propre : PostgreSQL ne la fondrait plus dans la requête.
    let (config, definer, grants): (Vec<String>, bool, Vec<String>) = sqlx::query_as(
        "SELECT coalesce(p.proconfig, '{}'), p.prosecdef,
                ARRAY(SELECT CASE WHEN g.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(g.grantee) END || ' ' || g.privilege_type
                      FROM aclexplode(p.proacl) g WHERE g.grantee <> p.proowner ORDER BY 1)
         FROM pg_proc p WHERE p.proname = 'conversation_due'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((config, definer, grants), (vec![], false, vec!["app_rw EXECUTE".to_owned()]));
    Ok(())
}

/// P2-T56a : la liste ne calcule les échéances de **toutes** les demandes ouvertes que pour les vues « En retard » et
/// « Bientôt en retard » ; ailleurs, seulement celles de sa page. PostgreSQL compte les appels de fonctions : fondue dans
/// la requête, `conversation_due` n'en est jamais un.
#[tokio::test]
async fn ac_p2_t56_deadlines_of_every_open_request_only_for_the_late_views() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let (_, late) = request(&pool, "normal", 100 * HOUR_S).await?;
    let sla = clock(SlaPolicy::default())?;
    for (view, expected) in
        [(InboxView::Open, 0), (InboxView::Unassigned, 0), (InboxView::Late, 1), (InboxView::Soon, 1)]
    {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL track_functions = 'all'").execute(&mut *tx).await?;
        let page = inbox::list(&mut tx, view, me()?, None, inbox::ListFilter::default(), sla).await?;
        let calls: Vec<(String, i64)> = sqlx::query_as(
            "SELECT funcname::text, calls FROM pg_stat_xact_user_functions WHERE funcname LIKE 'conversation%'",
        )
        .fetch_all(&mut *tx)
        .await?;
        let all: i64 = calls.iter().filter(|(name, _)| name == "conversation_sla").map(|(_, calls)| calls).sum();
        assert_eq!(all, expected, "{view:?} : {calls:?}");
        assert!(calls.iter().all(|(name, _)| name != "conversation_due"), "{view:?} : pas fondue dans la requête");
        let marks: Vec<_> = page.rows.iter().map(|row| (row.number, row.sla)).collect();
        let seen = if view == InboxView::Soon { vec![] } else { vec![(late, SlaMark::Late)] };
        assert_eq!(marks, seen, "{view:?} : la marque de la ligne ne change pas");
    }
    Ok(())
}

/// Une requête nommée peut recevoir après cinq exécutions un plan « générique », qui ignore la vue et relit toute la table.
#[tokio::test]
async fn ac_p2_t56_the_list_is_planned_for_the_view_it_shows() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, "live").await?;
    let mut conn = pool.acquire().await?;
    let sla = clock(SlaPolicy::default())?;
    let named = "SELECT count(*) FROM pg_prepared_statements";
    let before: i64 = sqlx::query_scalar(named).persistent(false).fetch_one(&mut *conn).await?;
    inbox::list(&mut conn, InboxView::Open, me()?, None, inbox::ListFilter::default(), sla).await?;
    let after: i64 = sqlx::query_scalar(named).persistent(false).fetch_one(&mut *conn).await?;
    assert_eq!(after, before, "aucun plan gardé d'une vue à l'autre");
    inbox::counts(&mut conn, me()?, inbox::LateCounts::default()).await?;
    let witness: i64 = sqlx::query_scalar(named).persistent(false).fetch_one(&mut *conn).await?;
    assert_eq!(witness, before + 1, "témoin : une requête nommée se voit");
    Ok(())
}
