//! P1-T10 : note interne écrite en une transaction (état, événement, message), au nom de l'agent de la capacité, en
//! `app_rw`. Jamais d'outbox, jamais d'envoi. Données inventées, domaines `example.*`.

use domain::authz::{can_assign, can_note};
use domain::decide::{Command, Event, State, decide};
use domain::note::NoteBody;
use domain::role::Role;
use domain::{AgentId, ConversationId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{Change, PgRepo, RepoError};
use store::{note, send};

/// Échéances SLA lues à l'epoch : aucune n'est atteinte, les mentions seules comptent ici.
fn sla() -> store::inbox::SlaClock {
    store::inbox::SlaClock {
        policy: domain::sla::SlaPolicy::default(),
        soon: domain::service_settings::Reminders::default().soon(),
        now: Timestamp::EPOCH,
    }
}

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

/// Une conversation ouverte d'un contact joignable, dans une boîte.
async fn fixture(pool: &PgPool) -> TestResult<ConversationId> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
         SELECT c.id, b.id, 'email', 'open', now() FROM c, b RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

/// Les connexions de l'application agissent en `app_rw`.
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

async fn add(app: &PgPool, id: ConversationId, text: &str, at: i64) -> Result<u64, RepoError> {
    let principal = testkit::active_principal(AgentId::parse(AGENT).map_err(|_| RepoError::Corrupt)?, Role::Agent)
        .map_err(|_| RepoError::Corrupt)?;
    let cap = can_note(&principal).map_err(|_| RepoError::Corrupt)?;
    let body = NoteBody::parse(text).map_err(|_| RepoError::Unsupported)?;
    let now = Timestamp::from_unix_micros(at).map_err(|_| RepoError::Corrupt)?;
    let done = note::add(app, cap, id, &body, &[], now).await?.committed;
    assert_eq!(
        done.events,
        vec![Event::InternalNoteAdded { author: AgentId::parse(AGENT).map_err(|_| RepoError::Corrupt)? }]
    );
    Ok(done.version.get())
}

async fn count(pool: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// AC-MAIL-OUT-3 côté base : la note est un message `internal_note` sans envoi (`delivery = 'none'`), écrit avec son
/// événement ; aucune ligne d'outbox, et le travailleur d'envoi n'a rien à prendre. Une note sur une version qui a
/// changé entre-temps s'écrit quand même (une note ne se heurte à rien).
#[tokio::test]
async fn ac_p1_t10_note_written_without_outbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    // Une note n'est pas une activité pour le contact : la demande garde sa place dans la file (`updated_at`).
    sqlx::query("UPDATE conversations SET updated_at = '2026-01-01T00:00:00Z'").execute(&pool).await?;
    let updated = "SELECT (extract(epoch FROM updated_at))::bigint FROM conversations";
    assert_eq!(add(&app, id, "Vu au téléphone,\n**ne pas** relancer.", NOW).await?, 1);
    assert_eq!(count(&pool, updated).await?, 1_767_225_600);
    sqlx::query("UPDATE conversations SET version = 5").execute(&pool).await?;
    assert_eq!(add(&app, id, "Deuxième note", NOW + 1).await?, 6);
    let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
        "SELECT kind::text, delivery::text, author_agent_id::text, body_text,
                (extract(epoch FROM created_at) * 1000000)::bigint FROM messages ORDER BY created_at",
    )
    .fetch_all(&pool)
    .await?;
    let note = |text: &str, at| ("internal_note".to_owned(), "none".to_owned(), AGENT.to_owned(), text.to_owned(), at);
    assert_eq!(rows, vec![note("Vu au téléphone,\n**ne pas** relancer.", NOW), note("Deuxième note", NOW + 1)]);
    assert_eq!(count(&pool, updated).await?, 1_767_225_600);
    // Une assignation non plus (F-INBOX-2, décision du 23 déc. 2026).
    let agent = AgentId::parse(AGENT)?;
    let cap = can_assign(&testkit::active_principal(agent, Role::Agent)?)?;
    let repo = PgRepo::new(app.clone());
    let state = State::Opened(Box::new(repo.load(id).await?.ok_or("absente")?));
    let at = Timestamp::from_unix_micros(NOW + 2)?;
    let assign = decide(&state, Command::Assign { cap, agent }, at)?;
    repo.commit(Change { decided: &assign, now: at, outbox: &[], audit: None }).await?;
    assert_eq!(count(&pool, updated).await?, 1_767_225_600);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    let events: Vec<String> =
        sqlx::query_scalar("SELECT type FROM conversation_events ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(events, ["InternalNoteAdded", "InternalNoteAdded", "Assigned"]);
    let claimed =
        send::claim(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 60_000_000)?).await?;
    assert!(claimed.is_none(), "{claimed:?}");
    // La base refuse d'elle-même une note à envoyer.
    let forced = sqlx::query("UPDATE messages SET delivery = 'queued'").execute(&pool).await;
    assert!(forced.is_err(), "une note ne peut pas passer en file d'envoi");
    Ok(())
}

/// Une conversation inconnue : rien n'est écrit.
#[tokio::test]
async fn ac_p1_t10_note_on_unknown_conversation() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let unknown = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert!(matches!(add(&app, unknown, "Note", NOW).await, Err(RepoError::NotFound)));
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 0);
    Ok(())
}

/// P1-T10b : les collègues nommés sont gardés avec la note, dans l'ordre du texte : seulement les comptes actifs qui
/// traitent les demandes, jamais l'auteur, au plus `NOTE_MENTIONS_MAX`.
#[tokio::test]
async fn ac_p1_t10_mentions_kept_with_note() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut agents = Vec::new();
    for (n, role, disabled) in [(1, "agent", false), (2, "admin", false), (3, "viewer", false), (4, "agent", true)] {
        let other: String = sqlx::query_scalar(
            "INSERT INTO agents (email, display_name, role, disabled_at)
             VALUES ($1, $2, $3::agent_role, CASE WHEN $4 THEN now() END) RETURNING id::text",
        )
        .bind(format!("m{n}@example.org"))
        .bind(format!("Membre {n}"))
        .bind(role)
        .bind(disabled)
        .fetch_one(&pool)
        .await?;
        agents.push(AgentId::parse(&other)?);
    }
    let me = AgentId::parse(AGENT)?;
    let cap = can_note(&testkit::active_principal(me, Role::Agent)?)?;
    let body = NoteBody::parse("@Membre 2 et @Membre 1")?;
    let named = [agents[1], me, agents[2], agents[3], agents[0], agents[1]];
    let added = note::add(&app, cap, id, &body, &named, Timestamp::from_unix_micros(NOW)?).await?;
    assert_eq!(added.mentioned, [agents[1], agents[0]]);
    let rows: Vec<(String, String, Option<i64>)> = sqlx::query_as(
        "SELECT agent_id::text, conversation_id::text, (extract(epoch FROM seen_at))::bigint FROM note_mentions
         ORDER BY agent_id",
    )
    .fetch_all(&pool)
    .await?;
    let mut want = vec![(agents[0].to_string(), id.to_string(), None), (agents[1].to_string(), id.to_string(), None)];
    want.sort();
    assert_eq!(rows, want);
    // Au plus `NOTE_MENTIONS_MAX` personnes par note, les premières nommées ; un doublon ne compte qu'une fois.
    let mut many = vec![agents[0]; 3];
    for n in 0..domain::limits::NOTE_MENTIONS_MAX {
        let other: String = sqlx::query_scalar(
            "INSERT INTO agents (email, display_name, role) VALUES ($1, $2, 'agent') RETURNING id::text",
        )
        .bind(format!("x{n}@example.org"))
        .bind(format!("Autre {n}"))
        .fetch_one(&pool)
        .await?;
        many.push(AgentId::parse(&other)?);
    }
    let cap = can_note(&testkit::active_principal(me, Role::Agent)?)?;
    let added = note::add(&app, cap, id, &body, &many, Timestamp::from_unix_micros(NOW + 1)?).await?;
    let mut want = many.clone();
    want.dedup();
    want.truncate(domain::limits::NOTE_MENTIONS_MAX);
    assert_eq!(added.mentioned, want);
    Ok(())
}

/// P1-T10c : une mention non lue compte dans la vue « Mentions » de la personne nommée, et seulement d'elle ; ouvrir la
/// demande (`mark_seen`, en `app_rw`) la marque lue pour elle seule, et la demande reste dans la vue, sans la marque.
/// Une demande résolue garde ses mentions.
#[tokio::test]
async fn ac_p1_t10_mentions_listed_then_seen() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::inbox::InboxView;
    use store::inbox::{ListFilter, counts, list};
    let id = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut named = Vec::new();
    for n in 1..=2 {
        let other: String = sqlx::query_scalar(
            "INSERT INTO agents (email, display_name, role) VALUES ($1, $2, 'agent') RETURNING id::text",
        )
        .bind(format!("m{n}@example.org"))
        .bind(format!("Membre {n}"))
        .fetch_one(&pool)
        .await?;
        named.push(AgentId::parse(&other)?);
    }
    let (b, c, me) = (named[0], named[1], AgentId::parse(AGENT)?);
    let cap = can_note(&testkit::active_principal(me, Role::Agent)?)?;
    let body = NoteBody::parse("@Membre 1 @Membre 2")?;
    note::add(&app, cap, id, &body, &named, Timestamp::from_unix_micros(NOW)?).await?;
    let cap = can_note(&testkit::active_principal(me, Role::Agent)?)?;
    note::add(&app, cap, id, &body, &named, Timestamp::from_unix_micros(NOW + 1)?).await?;
    let notes: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM messages WHERE kind = 'internal_note' ORDER BY created_at")
            .fetch_all(&pool)
            .await?;
    let mut conn = app.acquire().await?;
    let unseen = |rows: &store::inbox::InboxPage| rows.rows.iter().map(|r| r.mention_unseen).collect::<Vec<_>>();
    assert_eq!(
        counts(&mut conn, b, store::inbox::LateCounts::default()).await?.mentions,
        1,
        "deux notes dans une demande : une demande"
    );
    let page = list(&mut conn, InboxView::Mentions, b, None, ListFilter::default(), sla()).await?;
    assert_eq!(unseen(&page), [true]);
    assert_eq!(
        counts(&mut conn, me, store::inbox::LateCounts::default()).await?.mentions,
        0,
        "l'auteur n'est pas nommé"
    );
    assert!(list(&mut conn, InboxView::Mentions, me, None, ListFilter::default(), sla()).await?.rows.is_empty());
    let at = Timestamp::from_unix_micros(NOW + 2)?;
    // Seules les notes affichées deviennent lues : la seconde, hors de la page montrée, reste non lue.
    assert_eq!(note::mark_seen(&mut conn, b, id, &notes[..1], at).await?, 1);
    assert_eq!(
        counts(&mut conn, b, store::inbox::LateCounts::default()).await?.mentions,
        1,
        "une note pas encore montrée"
    );
    assert_eq!(note::mark_seen(&mut conn, b, id, &notes, at).await?, 1);
    assert_eq!(note::mark_seen(&mut conn, b, id, &notes, at).await?, 0, "déjà lue");
    assert_eq!(counts(&mut conn, b, store::inbox::LateCounts::default()).await?.mentions, 0);
    let page = list(&mut conn, InboxView::Mentions, b, None, ListFilter::default(), sla()).await?;
    assert_eq!(unseen(&page), [false], "la demande reste dans la vue");
    assert_eq!(counts(&mut conn, c, store::inbox::LateCounts::default()).await?.mentions, 1, "lue pour b seulement");
    sqlx::query("UPDATE conversations SET status = 'resolved', status_since = now(), status_by_kind = 'system' WHERE id = $1::uuid")
        .bind(id.to_string())
        .execute(&pool)
        .await?;
    assert_eq!(
        counts(&mut conn, c, store::inbox::LateCounts::default()).await?.mentions,
        1,
        "une demande résolue garde ses mentions"
    );
    let page = list(&mut conn, InboxView::Mentions, c, None, ListFilter::default(), sla()).await?;
    assert_eq!(unseen(&page), [true]);
    Ok(())
}

/// P1-T10c2 : une note met en file une annonce `notify_agent` pour chaque collègue nommé, et une assignation par un
/// autre en met une pour l'agent assigné ; jamais pour soi-même. La charge utile ne porte que le nom de l'annonce, le
/// lecteur, l'instant et le numéro de la demande : aucun texte. Elle se réserve pour son lecteur avec ce numéro ; un
/// compte désactivé ne la reçoit plus.
#[tokio::test]
async fn ac_p1_t10_mention_and_assignment_notices_queued() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::notice::{Notice, Reader};
    let id = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let other: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('m1@example.org', 'Membre 1', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let (b, me) = (AgentId::parse(&other)?, AgentId::parse(AGENT)?);
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let cap = can_note(&testkit::active_principal(me, Role::Agent)?)?;
    let body = NoteBody::parse("@Membre 1 secret du contact")?;
    note::add(&app, cap, id, &body, &[b, me], Timestamp::from_unix_micros(NOW)?).await?;
    // Assignation à soi-même : rien ; à un collègue : une annonce pour lui.
    let repo = PgRepo::new(app.clone());
    for (n, agent) in [(1, me), (2, b)] {
        let state = State::Opened(Box::new(repo.load(id).await?.ok_or("absente")?));
        let at = Timestamp::from_unix_micros(NOW + n)?;
        let cap = can_assign(&testkit::active_principal(me, Role::Agent)?)?;
        let assign = decide(&state, Command::Assign { cap, agent }, at)?;
        repo.commit(Change { decided: &assign, now: at, outbox: &[], audit: None }).await?;
    }
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT payload::text, kind::text FROM outbox ORDER BY payload->>'at_us'")
            .fetch_all(&pool)
            .await?;
    let want = |template: &str, at: i64| {
        serde_json::json!({ "template": template, "agent_id": b.to_string(), "about": b.to_string(),
                            "at_us": at, "conversation": number })
    };
    let got: Vec<(serde_json::Value, String)> = rows
        .iter()
        .map(|(p, k)| Ok((serde_json::from_str(p)?, k.clone())))
        .collect::<Result<_, serde_json::Error>>()?;
    assert_eq!(
        got,
        [
            (want("conversation_mentioned", NOW), "notify_agent".to_owned()),
            (want("conversation_assigned", NOW + 2), "notify_agent".to_owned())
        ]
    );
    let claimed =
        store::notices::claim(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 3)?)
            .await?
            .ok_or("rien à réserver")?;
    assert_eq!(
        (claimed.notice, claimed.reader, claimed.conversation),
        (Notice::Mentioned, Reader::Concerned, Some(number))
    );
    // Rétrogradé en lecteur : plus d'annonce de demande ; de nouveau agent, mais la demande repassée à un autre :
    // l'annonce « assignée à vous » ne part pas (elle tromperait) et le balayage l'annule.
    sqlx::query("UPDATE agents SET role = 'viewer' WHERE id = $1::uuid").bind(b.to_string()).execute(&pool).await?;
    let viewer =
        store::notices::claim(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 3)?).await?;
    assert!(viewer.is_none(), "lecteur : {viewer:?}");
    sqlx::query("UPDATE agents SET role = 'agent' WHERE id = $1::uuid").bind(b.to_string()).execute(&pool).await?;
    sqlx::query("UPDATE conversations SET assignee_id = $1::uuid").bind(me.to_string()).execute(&pool).await?;
    let moved =
        store::notices::claim(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 3)?).await?;
    assert!(moved.is_none(), "demande repassée à un autre : {moved:?}");
    let swept =
        store::notices::sweep(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 3)?).await?;
    assert_eq!(swept.outdated, 1, "l'annonce de l'assignation périmée est annulée");
    sqlx::query("UPDATE conversations SET assignee_id = $1::uuid").bind(b.to_string()).execute(&pool).await?;
    sqlx::query("UPDATE outbox SET cancelled_at = NULL").execute(&pool).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(b.to_string()).execute(&pool).await?;
    let left =
        store::notices::claim(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 4)?).await?;
    assert!(left.is_none(), "compte désactivé : {left:?}");
    let swept =
        store::notices::sweep(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 5)?).await?;
    assert_eq!(swept.outdated, 1, "l'annonce de l'assignation est annulée");
    Ok(())
}

/// F-NOTIF-2 : qui refuse les mentions et les assignations n'a rien en file ; la mention reste enregistrée.
#[tokio::test]
async fn ac_p2_t12_muted_mention_and_assignment_not_queued() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let b: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, muted_notices)
         VALUES ('b@example.org', 'Bilal', 'agent', '{conversation_mentioned,conversation_assigned}') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let b = AgentId::parse(&b)?;
    let me = AgentId::parse(AGENT)?;
    let principal = testkit::active_principal(me, Role::Agent)?;
    let body = NoteBody::parse("@Bilal pouvez-vous voir ?")?;
    note::add(&app, can_note(&principal)?, id, &body, &[b], Timestamp::from_unix_micros(NOW)?).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM note_mentions").await?, 1);
    let repo = PgRepo::new(app.clone());
    let state = State::Opened(Box::new(repo.load(id).await?.ok_or("absente")?));
    let at = Timestamp::from_unix_micros(NOW + 2)?;
    let assign = decide(&state, Command::Assign { cap: can_assign(&principal)?, agent: b }, at)?;
    repo.commit(Change { decided: &assign, now: at, outbox: &[], audit: None }).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    Ok(())
}

/// Le droit de traiter les demandes est relu dans la transaction (AC-RBAC-6-4) : un retrait en cours est attendu, puis vu.
#[tokio::test]
async fn ac_p2_t39_note_rechecks_the_right() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, app) = (fixture(&pool).await?, app_pool(&pool).await?);
    for lose in ["UPDATE agents SET disabled_at = now()", "UPDATE agents SET disabled_at = NULL, role = 'viewer'"] {
        sqlx::query(lose).execute(&pool).await?;
        let refused = add(&app, id, "Note", NOW).await;
        assert!(matches!(refused, Err(RepoError::Denied)), "{lose} : {refused:?}");
    }
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    let mut removal = pool.begin().await?;
    sqlx::query("UPDATE agents SET disabled_at = now()").execute(&mut *removal).await?;
    let (refused, committed) = tokio::join!(add(&app, id, "Note", NOW), release(&pool, removal));
    committed?;
    assert!(matches!(refused, Err(RepoError::Denied)), "{refused:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events").await?, 0);
    sqlx::query("UPDATE agents SET disabled_at = NULL").execute(&pool).await?;
    // Tableau des droits tenu par un changement : une gêne passagère, pas une donnée abîmée ; une panne garde son code.
    let mut held = pool.begin().await?;
    sqlx::query("UPDATE role_rights SET version = version + 1").execute(&mut *held).await?;
    let refused = add(&app, id, "Note", NOW).await;
    assert!(refused.as_ref().is_err_and(RepoError::is_contention), "{refused:?}");
    held.rollback().await?;
    sqlx::query("ALTER TABLE agent_grants RENAME TO agent_grants_x").execute(&pool).await?;
    let refused = add(&app, id, "Note", NOW).await;
    assert!(matches!(&refused, Err(RepoError::Database { sqlstate: Some(code) }) if code == "42P01"), "{refused:?}");
    sqlx::query("ALTER TABLE agent_grants_x RENAME TO agent_grants").execute(&pool).await?;
    sqlx::query("UPDATE role_rights SET agent_rights = '{}'").execute(&pool).await?;
    add(&app, id, "Note", NOW).await?;
    Ok(())
}

/// Valide `removal` quand le geste l'attend, et pas avant : la base montre l'attente.
async fn release(pool: &PgPool, removal: sqlx::Transaction<'static, sqlx::Postgres>) -> TestResult {
    testkit::db::wait_for_locks(pool, 1).await?;
    Ok(removal.commit().await?)
}
