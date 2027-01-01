//! P1-T9a : réponse publique mise en file, en une transaction (état, événement, message, outbox), au nom de l'agent de
//! la capacité, en `app_rw`. Données inventées, domaines `example.*`.

use domain::authz::{CanBulkReply, can_bulk_reply, can_reply};
use domain::decide::{Command, Decided, State, decide};
use domain::inbox::InboxView;
use domain::ports::SendFailure;
use domain::reply::ReplyBody;
use domain::rights::{Extra, Extras};
use domain::role::Role;
use domain::{AgentId, BulletinId, ConversationId, MessageId, Timestamp, Version, limits};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{Change, PgRepo, RepoError};
use store::reply::{QueuedReply, new_message_id, queue_bulletin_reply, queue_public_reply};
use store::{inbox, recipient, send};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

/// Une conversation ouverte d'un contact (`emails` : ses adresses et leur statut), dans une boîte ou non.
async fn fixture(pool: &PgPool, emails: &[(&str, &str)], mailbox: bool) -> TestResult<ConversationId> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    SELECT 'support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support'
                    WHERE $1 RETURNING id),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
         SELECT c.id, (SELECT id FROM b), 'email', 'open', now() FROM c RETURNING id::text",
    )
    .bind(mailbox)
    .fetch_one(pool)
    .await?;
    for (email, status) in emails {
        sqlx::query(
            "INSERT INTO contact_emails (email, contact_id, status)
             SELECT $1, contact_id, $2::email_status FROM conversations WHERE id = $3::uuid",
        )
        .bind(email)
        .bind(status)
        .bind(&id)
        .execute(pool)
        .await?;
    }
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

/// `SendPublicReply` décidée sur l'état lu, pour un nouveau message.
async fn reply(app: &PgPool, id: ConversationId) -> TestResult<(Decided, MessageId)> {
    let state = State::Opened(Box::new(PgRepo::new(app.clone()).load(id).await?.ok_or("absente")?));
    let State::Opened(c) = &state else { return Err("absente".into()) };
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    let message = new_message_id(app).await?;
    let command = Command::SendPublicReply { cap, expected: c.version(), message };
    Ok((decide(&state, command, Timestamp::from_unix_micros(NOW)?)?, message))
}

async fn queue(app: &PgPool, decided: &Decided, body: &str) -> Result<Version, RepoError> {
    queue_with(app, decided, body, &[]).await
}

/// Comme `queue`, avec les fichiers joints que l'agent a vus sous le champ.
async fn queue_with(app: &PgPool, decided: &Decided, body: &str, files: &[String]) -> Result<Version, RepoError> {
    let body = ReplyBody::parse(body).map_err(|_| RepoError::Unsupported)?;
    let now = Timestamp::from_unix_micros(NOW).map_err(|_| RepoError::Corrupt)?;
    Ok(queue_public_reply(
        app,
        QueuedReply {
            decided,
            body: &body,
            now,
            cancel: domain::reply::CancelWindow::default(),
            actions: &domain::response_actions::MacroActions::none(),
            files,
        },
    )
    .await?
    .version)
}

async fn count(pool: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// État, événement, message et outbox ensemble, ou rien : une panne au milieu (clé d'outbox déjà prise) n'écrit rien.
/// `PgRepo::commit` refuse une réponse : seul `queue_public_reply` écrit son message.
#[tokio::test]
async fn ac_p1_t9a_reply_queued_in_one_transaction() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let commit = PgRepo::new(app.clone()).commit(Change { decided: &decided, now, outbox: &[], audit: None }).await;
    assert!(matches!(commit, Err(RepoError::Unsupported)), "{commit:?}");
    sqlx::query("INSERT INTO outbox (kind, idempotency_key, payload) VALUES ('ack_email', $1, '{}')")
        .bind(format!("send_email:{message}"))
        .execute(&pool)
        .await?;
    assert!(matches!(queue(&app, &decided, "Salam").await, Err(RepoError::Database { .. })));
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events").await?, 0);
    assert_eq!(count(&pool, "SELECT version FROM conversations").await?, 0);
    sqlx::query("DELETE FROM outbox").execute(&pool).await?;
    assert_eq!(queue(&app, &decided, "Salam,\nc'est réglé.").await?, Version::new(1)?);
    let row: (String, String, String, String, i64) = sqlx::query_as(
        "SELECT m.id::text, m.kind::text, m.delivery::text, m.body_text, (SELECT count(*) FROM outbox) FROM messages m",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row, (message.to_string(), "public_reply".into(), "queued".into(), "Salam,\nc'est réglé.".into(), 1));
    let event: String = sqlx::query_scalar("SELECT type FROM conversation_events").fetch_one(&pool).await?;
    assert_eq!(
        (event.as_str(), count(&pool, "SELECT count(*) FROM conversations WHERE status = 'open'").await?),
        ("PublicReplyQueued", 1)
    );
    Ok(())
}

/// Audit du 9 déc. 2026 (M10) : la ligne d'outbox est liée au message par la colonne `message_id` (clé étrangère), en
/// plus de la charge utile.
#[tokio::test]
async fn ac_p1_t9a_outbox_row_linked_to_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue(&app, &decided, "Salam").await?;
    let linked: String = sqlx::query_scalar("SELECT message_id::text FROM outbox").fetch_one(&pool).await?;
    assert_eq!(linked, message.to_string());
    Ok(())
}

/// Audit du 9 déc. 2026 (G4) : le destinataire est figé à la mise en file, celui que l'agent a vu en écrivant. Si le
/// contact change d'adresse ensuite, l'envoi garde la première ; seule une ancienne ligne (sans adresse figée) retombe
/// sur le calcul du moment.
#[tokio::test]
async fn ac_p1_t9b_recipient_frozen_at_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue(&app, &decided, "Salam").await?;
    let frozen: Option<String> = sqlx::query_scalar("SELECT recipient FROM outbox").fetch_one(&pool).await?;
    assert_eq!(frozen.as_deref(), Some("nadia@example.net"));
    sqlx::query("UPDATE contact_emails SET status = 'bouncing'").execute(&pool).await?;
    sqlx::query(
        "INSERT INTO contact_emails (email, contact_id, status) SELECT 'autre@example.net', contact_id, 'verified' FROM conversations",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let outbox_id: String = sqlx::query_scalar("SELECT id::text FROM outbox").fetch_one(&pool).await?;
    let claimed = send::Claimed { outbox_id, message_id: message.to_string(), attempts: 1, due_us: 0 };
    let context = send::context(&mut conn, &claimed).await?.ok_or("contexte absent")?;
    assert_eq!(context.recipient.as_deref(), Some("nadia@example.net"));
    // Une ligne d'avant la migration n'a pas d'adresse figée. La base interdit désormais de la retirer : pour en
    // fabriquer une, le test (superutilisateur) suspend le déclencheur le temps d'une écriture.
    assert!(sqlx::query("UPDATE outbox SET recipient = NULL").execute(&app).await.is_err(), "figé par la base");
    sqlx::raw_sql(
        "ALTER TABLE outbox DISABLE TRIGGER outbox_frozen_columns;
         UPDATE outbox SET recipient = NULL;
         ALTER TABLE outbox ENABLE TRIGGER outbox_frozen_columns",
    )
    .execute(&pool)
    .await?;
    let context = send::context(&mut conn, &claimed).await?.ok_or("contexte absent")?;
    assert_eq!(context.recipient.as_deref(), Some("autre@example.net"), "ancienne ligne : calcul du moment");
    Ok(())
}

/// L'outbox ne porte que des identifiants : ni l'adresse du contact, ni le corps.
#[tokio::test]
async fn ac_p1_t9a_outbox_payload_has_no_personal_data() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue(&app, &decided, "Texte privé de la réponse").await?;
    let (key, payload): (String, Value) =
        sqlx::query_as("SELECT idempotency_key, payload FROM outbox").fetch_one(&pool).await?;
    assert_eq!(key, format!("send_email:{message}"));
    let expected = json!({
        "message_id": message.to_string(),
        "conversation_id": id.to_string(),
        "rfc_message_id": format!("<{message}@reply.example.org>"),
    });
    assert_eq!(payload, expected);
    Ok(())
}

/// Sans email utilisable du contact (aucun, ou seulement une adresse qui rebondit) : refusée, rien n'est écrit.
#[tokio::test]
async fn ac_p1_t9a_reply_refused_without_contact_email() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("ancienne@example.net", "bouncing")], true).await?;
    let app = app_pool(&pool).await?;
    let (decided, _) = reply(&app, id).await?;
    assert!(matches!(queue(&app, &decided, "Salam").await, Err(RepoError::NoRecipient)));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM messages").await? + count(&pool, "SELECT count(*) FROM outbox").await?,
        0
    );
    Ok(())
}

/// Sans boîte mail d'où partir : refusée, rien n'est écrit.
#[tokio::test]
async fn ac_p1_t9a_reply_refused_without_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], false).await?;
    let app = app_pool(&pool).await?;
    let (decided, _) = reply(&app, id).await?;
    assert!(matches!(queue(&app, &decided, "Salam").await, Err(RepoError::NoMailbox)));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM messages").await? + count(&pool, "SELECT count(*) FROM outbox").await?,
        0
    );
    Ok(())
}

/// Une réponse décidée sur une version dépassée (deux onglets) est refusée par le store aussi.
#[tokio::test]
async fn ac_p1_t9a_store_rejects_stale_version() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let (first, _) = reply(&app, id).await?;
    let (second, _) = reply(&app, id).await?;
    queue(&app, &first, "Un").await?;
    assert!(matches!(queue(&app, &second, "Deux").await, Err(RepoError::StaleVersion)));
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 1);
    Ok(())
}

/// Clé d'idempotence sans adresse ni `Message-ID` ; code d'erreur catégorisé seulement (jamais une réponse SMTP brute).
#[tokio::test]
async fn ac_p1_t9a_idempotency_key_format_enforced() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let insert = "INSERT INTO outbox (kind, idempotency_key, payload, send_error) VALUES ('ack_email', $1, '{}', $2)";
    let ok = |key: &str, code: Option<&str>| (key.to_owned(), code.map(str::to_owned), true);
    let ko = |key: &str, code: Option<&str>| (key.to_owned(), code.map(str::to_owned), false);
    let cases = [
        ok("send_email:0190a8f0-0000-7000-8000-00000000000a", None),
        ok(&format!("agent.login:{}", "ab".repeat(32)), Some("smtp_permanent:550")),
        ok(&format!("agent.passkey_removed:{}:1796205600000000", "cd".repeat(32)), Some("network")),
        ko("k1", None),
        ko("send_email:nadia@example.net", None),
        ko("send_email:<0190a8f0@example.org>", None),
        ko("Send_email:0190a8f0-0000-7000", None),
        ok("send_email:0190a8f0-0000-7000-8000-00000000000b", Some("unknown_result")),
        ko("send_email:0190a8f0-0000-7000-8000-00000000000c", Some("smtp_permanent:5501")),
        ko("send_email:0190a8f0-0000-7000-8000-00000000000d", Some("550 5.1.1 <nadia@example.net> inconnu")),
    ];
    for (key, code, accepted) in cases {
        let result = sqlx::query(insert).bind(&key).bind(&code).execute(&pool).await;
        let state =
            result.as_ref().err().and_then(|e| e.as_database_error()).and_then(|e| e.code()).map(|c| c.into_owned());
        assert_eq!(state, if accepted { None } else { Some("23514".to_owned()) }, "{key} {code:?}");
    }
    Ok(())
}

/// Demande de l'architecte (#16) : l'agent voit l'adresse à laquelle la réponse partira. La liste, la page et l'envoi
/// retiennent la même : la première adresse du contact qui ne rebondit pas.
#[tokio::test]
async fn ac_p1_t9b_recipient_rule_shared_by_display_and_send() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let emails = [
        ("a-ancienne@example.net", "bouncing"),
        ("b-bonne@example.net", "verified"),
        ("c-autre@example.net", "unverified"),
    ];
    let id = fixture(&pool, &emails, true).await?;
    let mut conn = pool.acquire().await?;
    let sent = recipient::primary(&mut conn, &id.to_string()).await?.ok_or("sans destinataire")?;
    assert_eq!((sent.email.as_str(), sent.verified), ("b-bonne@example.net", true));
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    let page = inbox::conversation(&mut conn, number, None).await?.ok_or("absente")?;
    assert_eq!(page.head.contact_email.as_deref(), Some("b-bonne@example.net"));
    assert!(page.head.contact_email_confirmed);
    let sla = inbox::SlaClock {
        policy: domain::sla::SlaPolicy::default(),
        soon: domain::service_settings::Reminders::default().soon(),
        now: domain::Timestamp::EPOCH,
    };
    let list = inbox::list(&mut conn, InboxView::Open, AgentId::parse(AGENT)?, None, inbox::ListFilter::default(), sla)
        .await?;
    assert_eq!(list.rows.first().and_then(|r| r.contact_email.as_deref()), Some("b-bonne@example.net"));
    // Si la bonne adresse se met à rebondir, tout suit la suivante.
    sqlx::query("UPDATE contact_emails SET status = 'bouncing' WHERE email = 'b-bonne@example.net'")
        .execute(&pool)
        .await?;
    let sent = recipient::primary(&mut conn, &id.to_string()).await?.ok_or("sans destinataire")?;
    assert_eq!((sent.email.as_str(), sent.verified), ("c-autre@example.net", false));
    let page = inbox::conversation(&mut conn, number, None).await?.ok_or("absente")?;
    assert_eq!(
        (page.head.contact_email.as_deref(), page.head.contact_email_confirmed),
        (Some("c-autre@example.net"), false)
    );
    Ok(())
}

/// P3-T1d3 : une demande du formulaire part à l'adresse tapée, montrée non confirmée, la même dans la liste, la page, la
/// recherche et l'envoi. Une fiche provisoire venue d'ailleurs n'a toujours pas d'adresse où répondre.
#[tokio::test]
async fn ac_p3_t1d_form_request_shows_unverified_address() -> TestResult {
    const TYPED: &str = "nadia@example.net";
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[], true).await?;
    sqlx::query("UPDATE contacts SET unverified_email = $1").bind(TYPED).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(recipient::primary(&mut conn, &id.to_string()).await?, None, "pas une demande du formulaire");
    sqlx::query("UPDATE conversations SET channel = 'widget'").execute(&pool).await?;
    let sent = recipient::primary(&mut conn, &id.to_string()).await?.ok_or("sans destinataire")?;
    assert_eq!((sent.email.as_str(), sent.verified), (TYPED, false));
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    let head = inbox::conversation(&mut conn, number, None).await?.ok_or("absente")?.head;
    assert_eq!(
        (head.contact_email.as_deref(), head.contact_email_confirmed, head.from_form),
        (Some(TYPED), false, true)
    );
    let sla = inbox::SlaClock {
        policy: domain::sla::SlaPolicy::default(),
        soon: domain::service_settings::Reminders::default().soon(),
        now: domain::Timestamp::EPOCH,
    };
    let list = inbox::list(&mut conn, InboxView::Open, AgentId::parse(AGENT)?, None, inbox::ListFilter::default(), sla)
        .await?;
    assert_eq!(list.rows.first().and_then(|r| r.contact_email.as_deref()), Some(TYPED));
    for (query, found) in [("from:Nadia@example.net", 1), ("from:omar@example.net", 0)] {
        let page = store::search::find(
            &mut conn,
            &domain::search::Query::parse(&domain::search::SearchText::parse(query)?.ok_or("vide")?)?,
            None,
        )
        .await?;
        assert_eq!(page.rows.len(), found, "{query}");
        assert!(page.rows.iter().all(|r| r.contact_email.as_deref() == Some(TYPED)));
    }
    let app = app_pool(&pool).await?;
    let (decided, _) = reply(&app, id).await?;
    queue(&app, &decided, "Bonjour").await?;
    let frozen: Option<String> = sqlx::query_scalar("SELECT recipient FROM outbox").fetch_one(&pool).await?;
    assert_eq!(frozen.as_deref(), Some(TYPED));
    // Une adresse de la fiche, si elle en a une un jour, passe avant celle qui a été tapée.
    sqlx::query("INSERT INTO contact_emails (email, contact_id) SELECT 'karim@example.net', id FROM contacts")
        .execute(&pool)
        .await?;
    let sent = recipient::primary(&mut conn, &id.to_string()).await?.ok_or("sans destinataire")?;
    assert_eq!(sent.email, "karim@example.net");
    Ok(())
}

/// P1-T22i (F-INBOX-9) : l'adresse est confirmée quand tous les emails qu'elle a écrits dans cette demande ont un DMARC
/// `pass` du serveur de confiance pour son domaine exact. Un seul email sans preuve, ou aucun email d'elle, et l'alerte
/// reste. Les emails d'une autre adresse, ou d'une autre demande, ne comptent ni pour ni contre.
#[tokio::test]
async fn ac_p1_t22_address_confirmed_by_its_authenticated_emails() -> TestResult {
    let pass = r#"{"dmarc":"pass","dmarc_from":"example.net"}"#;
    let fail = r#"{"dmarc":"fail","dmarc_from":"example.net"}"#;
    let nadia = "nadia@example.net";
    let ok = |auth| (nadia, auth, "{}", true);
    for (name, emails, confirmed) in [
        ("aucun email", vec![], false),
        ("authentifié", vec![ok(pass)], true),
        ("casse du domaine", vec![ok(r#"{"dmarc":"pass","dmarc_from":"Example.NET"}"#)], true),
        ("casse de l'adresse", vec![("Nadia@Example.net", pass, "{}", true)], true),
        ("aucun serveur de confiance", vec![ok("{}")], false),
        ("DMARC refusé", vec![ok(fail)], false),
        ("autre domaine", vec![ok(r#"{"dmarc":"pass","dmarc_from":"example.com"}"#)], false),
        ("sans domaine", vec![ok(r#"{"dmarc":"pass"}"#)], false),
        ("From ambigu", vec![(nadia, pass, "{ambiguous_from}", true)], false),
        ("un seul sans preuve", vec![ok(pass), ok("{}"), ok(pass)], false),
        ("collègue sans preuve", vec![ok(pass), ("karim@example.net", "{}", "{}", true)], true),
        ("collègue seul", vec![("karim@example.net", pass, "{}", true)], false),
        ("autre demande", vec![(nadia, pass, "{}", false)], false),
        ("doute dans une autre demande", vec![ok(pass), (nadia, "{}", "{}", false)], true),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        let id = fixture(&pool, &[(nadia, "unverified")], true).await?;
        sqlx::query("INSERT INTO conversations (contact_id, channel, status, status_since) SELECT contact_id, 'email', 'open', now() FROM conversations")
            .execute(&pool)
            .await?;
        for (i, (from, auth, suspicion, here)) in emails.iter().enumerate() {
            sqlx::query(
                "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                            SELECT id, 'inbound', contact_id, 'Salam' FROM conversations WHERE (id = $1::uuid) = $2 RETURNING id)
                 INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion, category)
                 SELECT id, sha256($3::bytea), sha256($3::bytea || 'r'::bytea), $4, $5::jsonb, $6::text[], 'human' FROM m",
            )
            .bind(id.to_string())
            .bind(here)
            .bind(vec![u8::try_from(i)?])
            .bind(from)
            .bind(auth)
            .bind(suspicion)
            .execute(&pool)
            .await?;
        }
        let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
            .bind(id.to_string())
            .fetch_one(&pool)
            .await?;
        let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
        let mut conn = pool.acquire().await?;
        let page = inbox::conversation(&mut conn, number, None).await?.ok_or("absente")?;
        assert_eq!(page.head.contact_email.as_deref(), Some(nadia), "{name}");
        assert_eq!(page.head.contact_email_confirmed, confirmed, "{name}");
    }
    Ok(())
}

/// Une adresse que l'envoi refuserait (hors `EmailAddress`, EMAIL §2bis) est refusée dès la mise en file : l'agent
/// ne voit pas « en file » pour un message qui ne partira jamais.
#[tokio::test]
async fn ac_p1_t9b_unparseable_recipient_refused_at_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("\"nadia\"@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let (decided, _) = reply(&app, id).await?;
    assert!(matches!(queue(&app, &decided, "Salam").await, Err(RepoError::NoRecipient)));
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    Ok(())
}

// ---- P1-T9b2b : file d'envoi (bail, relances, issue d'un envoi) ----

/// Instant des tests d'envoi : les lignes de l'outbox sont rendues disponibles depuis l'origine des temps.
const T0: i64 = NOW;
const SECOND: i64 = 1_000_000;

/// Une réponse mise en file par l'application, disponible dès `T0` ; renvoie son message.
async fn queued_reply(pool: &PgPool) -> TestResult<(ConversationId, MessageId)> {
    let id = fixture(pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue(&app, &decided, "Salam").await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch', next_attempt_at = 'epoch'").execute(pool).await?;
    Ok((id, message))
}

/// P1-T22f : une demande a une réponse si une réponse publique est partie, en file, ou au résultat inconnu (peut-être
/// arrivée). Un échec définitif, une réponse retenue (marche parallèle) ou annulée, une note interne ne comptent pas.
#[tokio::test]
async fn ac_p1_t22_answered_means_a_public_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, _) = queued_reply(&pool).await?;
    let other: String = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, channel, 'Autre', 'open', now() FROM conversations RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!store::reply::answered(&pool, ConversationId::parse(&other)?).await?, "la réponse d'une autre demande");
    for (kind, delivery, expected) in [
        ("public_reply", "queued", true),
        ("public_reply", "sent", true),
        ("public_reply", "failed", false),
        ("public_reply", "cancelled", false),
        ("internal_note", "none", false),
    ] {
        sqlx::query(
            "UPDATE messages SET kind = $2::text::message_kind, delivery = $3::text::message_delivery
              WHERE conversation_id = $1::uuid AND author_agent_id IS NOT NULL",
        )
        .bind(id.to_string())
        .bind(kind)
        .bind(delivery)
        .execute(&pool)
        .await?;
        assert_eq!(store::reply::answered(&pool, id).await?, expected, "{kind} {delivery}");
    }
    // Échec au résultat inconnu : le courriel est peut-être arrivé (EMAIL §4.4), la réponse compte.
    sqlx::query("UPDATE messages SET kind = 'public_reply', delivery = 'failed' WHERE author_agent_id IS NOT NULL")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE outbox SET dead_at = 'epoch', send_error = 'unknown_result' WHERE kind = 'send_email'")
        .execute(&pool)
        .await?;
    assert!(store::reply::answered(&pool, id).await?, "public_reply failed, résultat inconnu");
    // En dernier : la base interdit à une réponse retenue de changer d'état.
    sqlx::query("UPDATE messages SET delivery = 'held' WHERE author_agent_id IS NOT NULL").execute(&pool).await?;
    assert!(!store::reply::answered(&pool, id).await?, "public_reply held");
    Ok(())
}

/// Comme le travailleur d'envoi : la retenue des boîtes en marche parallèle (transaction à part), les baux échus, puis la
/// réservation.
async fn claim_at(app: &PgPool, at: i64) -> TestResult<Option<send::Claimed>> {
    let (cap, now) = (testkit::send_worker_capability(), Timestamp::from_unix_micros(at)?);
    send::hold(app, &cap, now).await?;
    for lost in send::lost(app, &cap, now).await? {
        assert!(send::finish_lost(app, testkit::send_worker_capability(), &lost, now).await?, "ligne classée");
    }
    Ok(send::claim(app, &cap, now).await?)
}

async fn outcome(pool: &PgPool) -> TestResult<(Option<String>, String, bool, bool)> {
    Ok(sqlx::query_as(
        "SELECT o.send_error, m.delivery::text, o.sent_at IS NOT NULL, o.dead_at IS NOT NULL
         FROM outbox o JOIN messages m ON m.id = o.message_id",
    )
    .fetch_one(pool)
    .await?)
}

/// Deux travailleurs en même temps : une seule réservation (`SKIP LOCKED` et bail).
#[tokio::test]
async fn ac_p1_t9b_two_workers_never_claim_same_row() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, message) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let (a, b) = tokio::join!(claim_at(&app, T0), claim_at(&app, T0));
    let claimed: Vec<_> = [a?, b?].into_iter().flatten().collect();
    assert_eq!(claimed.len(), 1);
    assert_eq!((claimed[0].message_id.as_str(), claimed[0].attempts), (message.to_string().as_str(), 1));
    // Le bail tient : personne d'autre avant son expiration.
    assert!(claim_at(&app, T0 + 60 * SECOND).await?.is_none());
    assert_eq!(outcome(&pool).await?, (None, "queued".to_owned(), false, false));
    Ok(())
}

/// Audit du 9 déc. 2026 (G3) : un travailleur a réservé la ligne puis n'a rien inscrit (arrêt, ou base injoignable
/// après l'accord du serveur SMTP). Le courriel est peut-être parti : dès la première tentative, le bail expiré met
/// fin à la ligne en `unknown_result`, sans aucun renvoi automatique (EMAIL §4.4).
#[tokio::test]
async fn ac_p1_t9b_lost_lease_never_resent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let first = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert_eq!(first.attempts, 1);
    assert!(claim_at(&app, T0 + 301 * SECOND).await?.is_none(), "aucune deuxième tentative");
    assert_eq!(outcome(&pool).await?, (Some("unknown_result".to_owned()), "failed".to_owned(), false, true));
    assert!(claim_at(&app, T0 + 86_400 * SECOND).await?.is_none());
    Ok(())
}

/// Audit du 22 déc. 2026 : entre la lecture des baux échus et leur classement, le travailleur a fini par inscrire son
/// issue (ici une relance). Elle est gardée : la ligne n'est pas classée « résultat inconnu ».
#[tokio::test]
async fn ac_p1_t9_lost_send_keeps_an_outcome_written_meanwhile() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let late = Timestamp::from_unix_micros(T0 + 301 * SECOND)?;
    assert_eq!(send::lost(&app, &testkit::send_worker_capability(), at_us(T0 + 299 * SECOND)?).await?, []);
    let lost = send::lost(&app, &testkit::send_worker_capability(), late).await?;
    assert_eq!(lost, std::slice::from_ref(&claimed));
    let retry = Some(std::time::Duration::from_secs(60));
    send::finish_failed(&app, testkit::send_worker_capability(), &claimed, "network", retry, late).await?;
    assert!(!send::finish_lost(&app, testkit::send_worker_capability(), &claimed, late).await?, "rien de classé");
    assert_eq!(outcome(&pool).await?, (Some("network".to_owned()), "queued".to_owned(), false, false));
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events WHERE type = 'PublicReplyFailed'").await?, 0);
    Ok(())
}

/// Audit du 22 déc. 2026 (constat B11) : un travailleur revenu après son bail, alors qu'un humain a déjà renvoyé la
/// réponse, n'inscrit pas d'échec : le renvoi reste en file et partira.
#[tokio::test]
async fn ac_p1_t9_late_failure_does_not_undo_a_human_resend() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, message) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let first = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert!(claim_at(&app, T0 + 301 * SECOND).await?.is_none());
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    let later = at_us(T0 + 400 * SECOND)?;
    store::reply::resend_unknown(&app, &cap, &id, &message, later).await?;
    send::finish_failed(&app, testkit::send_worker_capability(), &first, "smtp_permanent:550", None, later).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE delivery = 'queued'").await?, 1);
    let again = claim_at(&app, T0 + 401 * SECOND).await?.ok_or("le renvoi doit partir")?;
    assert_eq!(again.message_id, message.to_string());
    Ok(())
}

fn at_us(micros: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

/// Audit du 22 déc. 2026 (B5) : les pages ouvertes sont prévenues d'un bail échu, d'un renvoi, d'une annulation et d'une
/// retenue, sans attendre leur relecture périodique.
#[tokio::test]
async fn ac_p1_t8c_every_delivery_change_signals_open_pages() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, message) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await?;
    listener.listen("conv_changed").await?;
    let mut signalled = async |what: &str| -> TestResult {
        let signal = tokio::time::timeout(std::time::Duration::from_secs(5), listener.recv()).await;
        assert_eq!(signal.map_err(|_| format!("aucun signal : {what}"))??.payload(), id.to_string(), "{what}");
        Ok(())
    };
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert!(claim_at(&app, T0 + 301 * SECOND).await?.is_none());
    signalled("bail échu").await?;
    store::reply::resend_unknown(&app, &cap, &id, &message, at_us(T0 + 400 * SECOND)?).await?;
    signalled("renvoi").await?;
    sqlx::query("UPDATE outbox SET not_before = not_before + interval '1 hour' WHERE dead_at IS NULL")
        .execute(&pool)
        .await?;
    store::reply::cancel_queued(&app, &cap, &id, &message, at_us(T0 + 401 * SECOND)?).await?;
    signalled("annulation").await?;
    let (decided, _) = reply(&app, id).await?;
    queue(&app, &decided, "Salam encore").await?;
    signalled("mise en file").await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch' WHERE cancelled_at IS NULL AND dead_at IS NULL")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    assert!(claim_at(&app, T0 + 500 * SECOND).await?.is_none());
    signalled("retenue").await?;
    Ok(())
}

/// Relecture : un ajout de fichier et un échec définitif au même moment. L'échec prend la demande puis le lot de fichiers ;
/// l'ajout suit le même ordre, donc aucun n'est tué par un interblocage et les deux s'écrivent.
#[tokio::test]
async fn ac_p1_t7_file_added_during_a_final_failure_never_deadlocks() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, _) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    let name = domain::attachment::FileName::clean(Some("plan.png"), domain::attachment::FileKind::Png);
    let file = store::reply_files::NewFile {
        sha: domain::ports::RawSha256::from_bytes([7; 32]),
        name: &name,
        kind: domain::attachment::FileKind::Png,
        size: 1,
    };
    let mut failing = None;
    // Pendant le rangement, l'ajout tient son lot : l'échec arrive et attend, puis l'ajout écrit sa ligne.
    let added = store::reply_files::add(&app, &cap, id, file, at_us(T0)?, async || {
        let (app, now) = (app.clone(), Timestamp::from_unix_micros(T0).map_err(|_| RepoError::Corrupt)?);
        failing = Some(tokio::spawn(async move {
            let cap = testkit::send_worker_capability();
            send::finish_failed(&app, cap, &claimed, "smtp_permanent:550", None, now).await
        }));
        for _ in 0..150 {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&pool)
            .await?;
            if waiting == 1 {
                return Ok::<(), RepoError>(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Err(RepoError::Corrupt)
    })
    .await;
    assert!(matches!(added, Ok(store::reply_files::Added::Added { .. })), "{added:?}");
    failing.ok_or("échec non lancé")?.await??;
    assert_eq!(outcome(&pool).await?.1, "failed");
    Ok(())
}

/// Le statut demandé avec une réponse (macro) s'écrit si rien n'est entré depuis sa mise en file, et est sauté sinon.
#[tokio::test]
async fn ac_p1_t12_status_after_reply_only_when_nothing_came_since() -> TestResult {
    for crossed in [false, true] {
        let (pool, _db) = testkit::db::fresh().await?;
        let (id, message) = queued_reply(&pool).await?;
        if crossed {
            sqlx::query(
                "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind) SELECT id, 'MessageReceived', '{}', 'system' FROM conversations",
            )
            .execute(&pool)
            .await?;
        }
        let repo = PgRepo::new(app_pool(&pool).await?);
        let conversation = repo.load(id).await?.ok_or("absente")?;
        let now = at_us(T0)?;
        let cap = domain::authz::can_assign(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
        let decided = decide(&State::Opened(Box::new(conversation)), Command::Resolve { cap }, now)?;
        let change = Change { decided: &decided, now, outbox: &[], audit: None };
        assert_eq!(repo.commit_after_reply(change, &message).await?.is_some(), !crossed);
        let status: String = sqlx::query_scalar("SELECT status::text FROM conversations").fetch_one(&pool).await?;
        assert_eq!(status, if crossed { "open" } else { "resolved" });
    }
    Ok(())
}

/// Un message du fidèle entré sans rouvrir la demande (rangé en indésirable, avis de retard) depuis la mise en file : le
/// « résoudre » d'une macro le cacherait. Une réponse automatique, un accusé de lecture ou une boucle ne comptent pas, ni un
/// message d'avant la réponse. Même liste que `commit_aged`.
#[tokio::test]
async fn ac_p1_t12_macro_status_yields_to_an_unread_message() -> TestResult {
    for (category, before, written) in [
        ("spam", false, false),
        ("bounce", false, false),
        ("human", false, false),
        ("auto_reply_header", false, true),
        ("read_receipt", false, true),
        ("loop", false, true),
        ("ack_bounce", false, true),
        ("spam", true, true),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        let (id, message) = queued_reply(&pool).await?;
        sqlx::query(
            "WITH m AS (INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text)
                        SELECT CASE WHEN $2 THEN '0190a8f0-0000-7000-8000-000000000001'::uuid ELSE uuidv7() END,
                               id, 'inbound', contact_id, 'Salam' FROM conversations RETURNING id)
             INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, from_junk)
             SELECT id, sha256('a'), sha256('b'), 'contact@example.org', '{}', $1, false FROM m",
        )
        .bind(category)
        .bind(before)
        .execute(&pool)
        .await?;
        let repo = PgRepo::new(app_pool(&pool).await?);
        let conversation = repo.load(id).await?.ok_or("absente")?;
        let now = at_us(T0)?;
        let cap = domain::authz::can_assign(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
        let decided = decide(&State::Opened(Box::new(conversation)), Command::Resolve { cap }, now)?;
        let change = Change { decided: &decided, now, outbox: &[], audit: None };
        assert_eq!(repo.commit_after_reply(change, &message).await?.is_some(), written, "{category} {before}");
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (T8) : les contrôles d'« Envoyés » dus servent les boîtes tour à tour, la plus ancienne ligne
/// de chacune d'abord, dans la limite demandée.
#[tokio::test]
async fn ac_p1_t9c_due_checks_take_turns_between_mailboxes() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE mailboxes SET sent_copy = 'server', sent_folder = 'Sent';
         WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, sent_copy, sent_folder)
                    VALUES ('autre@example.org', 'autre.example.org', 'imap', 993, 'smtp', 465, 'mailbox-autre', 'server', 'Sent') RETURNING id),
              c AS (INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
                    SELECT v.contact_id, b.id, 'email', 'open', now() FROM b, conversations v RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text)
                    SELECT c.id, 'public_reply', '{AGENT}', 'Salam' FROM c, generate_series(1, 3) RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id) SELECT 'send_email', 'send_email:' || id, '{{}}', id FROM m;
         UPDATE messages SET delivery = 'failed';
         UPDATE outbox SET attempts = 1, send_error = 'unknown_result', dead_at = 'epoch'::timestamptz + {T0} * interval '1 microsecond';
         UPDATE outbox o SET dead_at = dead_at + interval '1 minute' FROM messages m JOIN conversations c ON c.id = m.conversation_id
           JOIN mailboxes b ON b.id = c.mailbox_id WHERE m.id = o.message_id AND b.secret_ref <> 'mailbox-autre'"
    )))
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let boxes = async |max: u32| -> TestResult<Vec<String>> {
        let due = send::unsettled(&app, at_us(T0 + 200 * SECOND)?, max).await?;
        let mut names = Vec::new();
        for item in due {
            let name =
                sqlx::query_scalar("SELECT secret_ref FROM mailboxes WHERE id = $1::uuid").bind(&item.mailbox_id);
            names.push(name.fetch_one(&pool).await?);
        }
        Ok(names)
    };
    let (own, other) = ("mailbox-support", "mailbox-autre");
    assert_eq!(boxes(20).await?, [other, own, other, other]);
    assert_eq!(boxes(2).await?, [other, own]);
    Ok(())
}

/// Audit du 22 déc. 2026 (T4) : les actions d'une réponse partie attendent leur exécution jusqu'à être prises, un jour au
/// plus ; une assignation d'après la mise en file se voit, pas celle d'avant.
#[tokio::test]
async fn ac_p1_t12_waiting_actions_and_later_assignment() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let assigned = "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id)
                    SELECT id, 'Assigned', '{}', 'agent', $1::uuid FROM conversations";
    let (id, message) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    sqlx::query("INSERT INTO reply_actions (message_id, agent_id, assign) VALUES ($1::uuid, $2::uuid, 'me')")
        .bind(message.to_string())
        .bind(AGENT)
        .execute(&pool)
        .await?;
    let waiting = async |at: i64| {
        store::reply::waiting_actions(&app, at_us(at)?).await.map_err(Box::<dyn std::error::Error>::from)
    };
    assert!(waiting(T0).await?.is_empty(), "pas encore partie");
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert!(send::finish_sent(&app, testkit::send_worker_capability(), &claimed, at_us(T0)?).await?);
    assert_eq!(waiting(T0 + 86_399 * SECOND).await?, [message.to_string()]);
    assert!(waiting(T0 + 86_400 * SECOND).await?.is_empty(), "plus d'un jour");
    store::reply::take_actions(&mut *app.acquire().await?, &message.to_string(), at_us(T0)?)
        .await?
        .ok_or("à prendre")?;
    assert!(waiting(T0).await?.is_empty(), "déjà prises");
    assert!(!store::reply::assigned_since(&app, id, &message).await?);
    sqlx::query(assigned).bind(AGENT).execute(&pool).await?;
    assert!(store::reply::assigned_since(&app, id, &message).await?);
    let later = store::reply::new_message_id(&app).await?;
    assert!(!store::reply::assigned_since(&app, id, &later).await?, "assignée avant cette réponse");
    Ok(())
}

/// Retrouvé dans « Envoyés » : l'appelant l'apprend une seule fois, avec le message « envoyé » et la ligne d'audit.
#[tokio::test]
async fn ac_p1_t9_settled_reply_reported_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, message) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let cap = testkit::send_worker_capability;
    send::finish_failed(&app, cap(), &claimed, "unknown_result", None, at_us(T0)?).await?;
    let (outbox_id, mailbox_id): (String, String) = sqlx::query_as(
        "SELECT o.id::text, b.id::text FROM outbox o, mailboxes b WHERE o.send_error = 'unknown_result'",
    )
    .fetch_one(&pool)
    .await?;
    let item = send::Unsettled { outbox_id, message_id: message.to_string(), mailbox_id };
    assert!(send::settle_sent(&app, cap(), &item, at_us(T0 + SECOND)?).await?);
    assert!(!send::settle_sent(&app, cap(), &item, at_us(T0 + SECOND)?).await?, "déjà réglé");
    assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE delivery = 'sent'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'reply.settled_sent'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events WHERE type = 'PublicReplySent'").await?, 1);
    Ok(())
}

/// Retrouvé dans « Envoyés », mais entre la lecture et l'écriture un avis de non-remise a donné l'issue de la ligne, ou
/// une ligne plus récente existe : rien ne change (P2-T4c2 ; l'avis lui-même : `testkit/tests/bounce.rs`).
#[tokio::test]
async fn ac_p2_t4_bounce_settle_needs_the_last_line_still_unknown() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, message) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let cap = testkit::send_worker_capability;
    send::finish_failed(&app, cap(), &claimed, "unknown_result", None, at_us(T0)?).await?;
    let mailbox_id: String = sqlx::query_scalar("SELECT id::text FROM mailboxes").fetch_one(&pool).await?;
    let item = send::Unsettled { outbox_id: claimed.outbox_id, message_id: message.to_string(), mailbox_id };
    for (change, undo) in [
        ("UPDATE outbox SET send_error = 'smtp_permanent'", "UPDATE outbox SET send_error = 'unknown_result'"),
        (
            "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, dead_at, send_error, created_at)
             SELECT kind, 'send_email:0:2', payload, message_id, recipient, now(), 'unknown_result', created_at + interval '1 minute' FROM outbox WHERE kind = 'send_email'",
            "DELETE FROM outbox WHERE idempotency_key = 'send_email:0:2'",
        ),
    ] {
        sqlx::query(change).execute(&pool).await?;
        assert!(!send::settle_sent(&app, cap(), &item, at_us(T0 + SECOND)?).await?, "{change}");
        assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE delivery = 'sent'").await?, 0);
        assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'reply.settled_sent'").await?, 0);
        sqlx::query(undo).execute(&pool).await?;
    }
    assert!(send::settle_sent(&app, cap(), &item, at_us(T0 + SECOND)?).await?, "la ligne est de nouveau inconnue");
    Ok(())
}

/// Un message annulé (ou déjà parti) ne se réserve plus.
#[tokio::test]
async fn ac_p1_t9b_claim_skips_message_no_longer_queued() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    sqlx::query("UPDATE messages SET delivery = 'cancelled' WHERE kind = 'public_reply'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    assert!(claim_at(&app, T0).await?.is_none());
    Ok(())
}

/// Envoyé : la ligne et le message sont marqués ensemble, plus de réservation, aucune erreur gardée.
#[tokio::test]
async fn ac_p1_t9b_sent_marks_message_sent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert!(
        send::finish_sent(&app, testkit::send_worker_capability(), &claimed, Timestamp::from_unix_micros(T0)?).await?
    );
    assert_eq!(outcome(&pool).await?, (None, "sent".to_owned(), true, false));
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events WHERE type = 'PublicReplySent'").await?, 1);
    assert!(claim_at(&app, T0 + 3_600 * SECOND).await?.is_none());
    Ok(())
}

/// Refus définitif : plus de relance, le message est en échec, le code est catégorisé.
#[tokio::test]
async fn ac_p1_t9b_permanent_failure_marks_failed_no_retry() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let failure = SendFailure::Permanent { code: Some(550) };
    send::finish_failed(
        &app,
        testkit::send_worker_capability(),
        &claimed,
        &failure.error_code(),
        failure.retry_after(claimed.attempts),
        Timestamp::from_unix_micros(T0)?,
    )
    .await?;
    assert_eq!(outcome(&pool).await?, (Some("smtp_permanent:550".to_owned()), "failed".to_owned(), false, true));
    assert!(claim_at(&app, T0 + 86_400 * SECOND).await?.is_none());
    Ok(())
}

/// Refus temporaire : relance après 1 min, puis 5, 15 et 60 min ; la cinquième tentative échouée met fin aux relances.
#[tokio::test]
async fn ac_p1_t9b_transient_failure_backoff_then_dead_after_max() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let failure = SendFailure::Transient { code: Some(451) };
    let mut at = T0;
    for (attempt, wait) in [(1, 60), (2, 300), (3, 900), (4, 3_600)] {
        let claimed = claim_at(&app, at).await?.ok_or("à réserver")?;
        assert_eq!(claimed.attempts, attempt);
        let retry = failure.retry_after(claimed.attempts);
        send::finish_failed(
            &app,
            testkit::send_worker_capability(),
            &claimed,
            &failure.error_code(),
            retry,
            Timestamp::from_unix_micros(at)?,
        )
        .await?;
        assert_eq!(outcome(&pool).await?, (Some("smtp_transient:451".to_owned()), "queued".to_owned(), false, false));
        assert!(claim_at(&app, at + (wait - 1) * SECOND).await?.is_none(), "trop tôt après {wait} s");
        at += wait * SECOND;
    }
    let last = claim_at(&app, at).await?.ok_or("cinquième tentative")?;
    assert_eq!(last.attempts, 5);
    send::finish_failed(
        &app,
        testkit::send_worker_capability(),
        &last,
        &failure.error_code(),
        failure.retry_after(last.attempts),
        Timestamp::from_unix_micros(at)?,
    )
    .await?;
    assert_eq!(outcome(&pool).await?, (Some("smtp_transient:451".to_owned()), "failed".to_owned(), false, true));
    assert!(claim_at(&app, at + 86_400 * SECOND).await?.is_none());
    Ok(())
}

/// Un travailleur disparu pendant la dernière tentative : le bail expiré met fin à la ligne en `unknown_result`.
#[tokio::test]
async fn ac_p1_t9b_exhausted_lease_ends_as_unknown_result() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    sqlx::query("UPDATE outbox SET attempts = 5, next_attempt_at = 'epoch'::timestamptz + interval '1 second'")
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    assert!(claim_at(&app, T0).await?.is_none());
    assert_eq!(outcome(&pool).await?, (Some("unknown_result".to_owned()), "failed".to_owned(), false, true));
    Ok(())
}

/// Un autre travailleur a déjà classé la ligne en `unknown_result` (bail expiré) : l'arrivée tardive de `finish_sent`
/// ne la déclare pas envoyée et ne touche pas le message, qui reste en échec.
#[tokio::test]
async fn ac_p1_t9b_finish_sent_after_unknown_result_keeps_failed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    sqlx::query("UPDATE outbox SET dead_at = now(), send_error = 'unknown_result'").execute(&pool).await?;
    sqlx::query("UPDATE messages SET delivery = 'failed' WHERE kind = 'public_reply'").execute(&pool).await?;
    assert!(
        !send::finish_sent(&app, testkit::send_worker_capability(), &claimed, Timestamp::from_unix_micros(T0)?).await?
    );
    assert_eq!(outcome(&pool).await?, (Some("unknown_result".to_owned()), "failed".to_owned(), false, true));
    Ok(())
}

/// Relecture de la PR #90 : la cinquième tentative, encore sous bail, n'est pas classée « résultat inconnu » par un
/// autre travailleur ; elle ne l'est qu'à l'échéance de son bail.
#[tokio::test]
async fn ac_p1_t9b_last_attempt_in_flight_keeps_its_lease() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    sqlx::query("UPDATE outbox SET attempts = 4").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let last = claim_at(&app, T0).await?.ok_or("cinquième tentative")?;
    assert_eq!(last.attempts, 5);
    assert!(claim_at(&app, T0 + SECOND).await?.is_none());
    assert_eq!(outcome(&pool).await?, (None, "queued".to_owned(), false, false));
    assert!(send::finish_sent(&app, testkit::send_worker_capability(), &last, Timestamp::from_unix_micros(T0)?).await?);
    assert_eq!(outcome(&pool).await?, (None, "sent".to_owned(), true, false));
    Ok(())
}

/// Renvoi d'un résultat inconnu (P1-T9c) au niveau du dépôt : la conversation se retrouve par son numéro, le renvoi remet
/// une ligne en file sous le verrou de la conversation ; une conversation inconnue est refusée sans rien écrire.
#[tokio::test]
async fn ac_p1_t9c_resend_unknown_requeues_once_found() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    let app = app_pool(&pool).await?;
    assert_eq!(store::reply::find(&app, number).await?, Some(id));
    let unknown = domain::ConversationNumber::new(number.get() + 1)?;
    assert_eq!(store::reply::find(&app, unknown).await?, None);
    let message = "0190a8f0-0000-7000-8000-0000000000e1";
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ($1::uuid, $2::uuid, 'public_reply', $3::uuid, 'Salam', 'failed')",
    )
    .bind(message)
    .bind(id.to_string())
    .bind(AGENT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, send_error, dead_at)
         VALUES ('send_email', 'send_email:e1', jsonb_build_object('message_id', $1::text), $1::uuid,
                 'nadia@example.net', 'unknown_result', now())",
    )
    .bind(message)
    .execute(&pool)
    .await?;
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    let (message, now) = (MessageId::parse(message)?, Timestamp::from_unix_micros(NOW)?);
    let other = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000f9")?;
    let refused = store::reply::resend_unknown(&app, &cap, &other, &message, now).await;
    assert!(matches!(refused, Err(RepoError::NotFound)), "{refused:?}");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(rows, 1, "rien de remis en file");
    store::reply::resend_unknown(&app, &cap, &id, &message, now).await?;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(rows, 2, "une ligne remise en file");
    Ok(())
}

/// P1-T19c2 : l'aperçu lit, en `app_rw` et sans rien écrire, la langue de la conversation et le texte qui serait
/// cité, avec les règles de l'envoi : le texte nouveau du dernier message du contact, sinon son texte complet ; rien
/// sans message, sans identifiant de message, ou si le message n'est pas écrit par un humain.
#[tokio::test]
async fn ac_p1_t19c_preview_context_quotes_what_the_send_would_quote() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, message) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let outbox_id: String = sqlx::query_scalar("SELECT id::text FROM outbox").fetch_one(&pool).await?;
    let claimed = send::Claimed { outbox_id, message_id: message.to_string(), attempts: 1, due_us: 0 };
    // Le texte cité par l'aperçu, après avoir vérifié que l'envoi citerait le même.
    let quoted = || async {
        let mut conn = app.acquire().await?;
        let preview = send::preview_context(&mut conn, &id).await?.ok_or("conversation absente")?;
        let sent = send::context(&mut conn, &claimed).await?.ok_or("contexte absent")?;
        assert_eq!(preview.quoted, sent.quoted, "aperçu et envoi citent la même chose");
        assert_eq!(preview.language, sent.language);
        Ok::<_, Box<dyn std::error::Error>>((preview.language, preview.quoted))
    };
    // Langue inconnue : celle réglée, l'anglais au départ (P1-T22n).
    assert_eq!(quoted().await?, (Some("en".to_owned()), None), "aucun message reçu");

    sqlx::query(
        // Écrit avant la réponse (identifiant plus petit) : l'envoi ne cite rien de ce qui est entré après elle.
        "WITH m AS (INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text)
                    SELECT '0190a8f0-0000-7000-8000-0000000000e0', id, 'inbound', contact_id, 'Texte complet'
                      FROM conversations RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category,
                                 rfc_message_id)
         SELECT id, sha256('a'), sha256('b'), 'nadia@example.net', '{}', 'human', 'c1@example.net' FROM m",
    )
    .execute(&pool)
    .await?;
    assert_eq!(quoted().await?.1.as_deref(), Some("Texte complet"));
    sqlx::query("UPDATE messages SET body_new_text = 'Texte nouveau' WHERE kind = 'inbound'").execute(&pool).await?;
    assert_eq!(quoted().await?.1.as_deref(), Some("Texte nouveau"));
    sqlx::query("UPDATE email_meta SET rfc_message_id = NULL").execute(&pool).await?;
    assert_eq!(quoted().await?.1, None, "sans identifiant de message");
    sqlx::query("UPDATE email_meta SET rfc_message_id = 'c1@example.net', category = 'bulk'").execute(&pool).await?;
    assert_eq!(quoted().await?.1, None, "envoi en masse");
    sqlx::query("UPDATE email_meta SET category = 'human'").execute(&pool).await?;
    assert_eq!(quoted().await?, (Some("en".to_owned()), Some("Texte nouveau".to_owned())));

    let unknown = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert_eq!(send::preview_context(&mut *app.acquire().await?, &unknown).await?, None);
    Ok(())
}

/// Actions d'une macro insérée (P1-T12e2) : enregistrées avec la réponse en file, dans sa transaction, au nom de
/// l'auteur ; rien n'est écrit sans action ; non exécutées à la mise en file (`applied_at` vide).
#[tokio::test]
async fn ac_p1_t12_reply_actions_queued_with_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::response_actions::MacroActions;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ('ecran', '{\"fr\":\"Écran\",\"ar\":\"شاشة\",\"en\":\"Screen\"}', '#336699')
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let (decided, _) = reply(&app, id).await?;
    let none = MacroActions::none();
    queue_public_reply(
        &app,
        QueuedReply {
            decided: &decided,
            body: &ReplyBody::parse("Salam")?,
            now,
            cancel: domain::reply::CancelWindow::default(),
            actions: &none,
            files: &[],
        },
    )
    .await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM reply_actions").await?, 0, "aucune action, aucune ligne");
    let (decided, message) = reply(&app, id).await?;
    let actions = MacroActions::parse(&[&tag], Some("me"), Some("resolve"))?;
    let body = ReplyBody::parse("C'est réglé.")?;
    queue_public_reply(
        &app,
        QueuedReply {
            decided: &decided,
            body: &body,
            now,
            cancel: domain::reply::CancelWindow::default(),
            actions: &actions,
            files: &[],
        },
    )
    .await?;
    let row: (String, String, Vec<String>, Option<String>, Option<String>, bool) = sqlx::query_as(
        "SELECT message_id::text, agent_id::text, tags::text[], assign, status, applied_at IS NULL FROM reply_actions",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row,
        (message.to_string(), AGENT.to_owned(), vec![tag], Some("me".to_owned()), Some("resolve".to_owned()), true)
    );
    Ok(())
}

/// P1-T12e3 : les actions d'une réponse se prennent une seule fois, avec leur auteur et leur demande ; le compte de
/// l'auteur se relit en base (rôle, état), inconnu = `None`.
#[tokio::test]
async fn ac_p1_t12_reply_actions_taken_once_with_author_account() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::authz::AccountState;
    use domain::response_actions::MacroActions;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let (decided, message) = reply(&app, id).await?;
    let actions = MacroActions::parse(&[], Some("me"), Some("resolve"))?;
    let body = ReplyBody::parse("C'est réglé.")?;
    queue_public_reply(
        &app,
        QueuedReply {
            decided: &decided,
            body: &body,
            now,
            cancel: domain::reply::CancelWindow::default(),
            actions: &actions,
            files: &[],
        },
    )
    .await?;
    assert_eq!(
        store::reply::take_actions(&mut *app.acquire().await?, &message.to_string(), now).await?,
        None,
        "pas encore partie"
    );
    sqlx::query("UPDATE messages SET delivery = 'cancelled' WHERE id = $1::uuid")
        .bind(message.to_string())
        .execute(&pool)
        .await?;
    assert_eq!(
        store::reply::take_actions(&mut *app.acquire().await?, &message.to_string(), now).await?,
        None,
        "annulée"
    );
    sqlx::query("UPDATE messages SET delivery = 'sent' WHERE id = $1::uuid")
        .bind(message.to_string())
        .execute(&pool)
        .await?;
    let taken = store::reply::take_actions(&mut *app.acquire().await?, &message.to_string(), now).await?;
    let expected =
        store::reply::TakenActions { author: AgentId::parse(AGENT)?, conversation: id, actions: actions.clone() };
    assert_eq!(taken, Some(expected));
    assert_eq!(
        store::reply::take_actions(&mut *app.acquire().await?, &message.to_string(), now).await?,
        None,
        "une seule fois"
    );
    let applied: bool = sqlx::query_scalar("SELECT applied_at IS NOT NULL FROM reply_actions").fetch_one(&pool).await?;
    assert!(applied);
    let mut conn = app.acquire().await?;
    let agent = AgentId::parse(AGENT)?;
    assert_eq!(store::agents::account(&mut conn, agent).await?, Some((Role::Agent, AccountState::Active)));
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(AGENT).execute(&pool).await?;
    assert_eq!(store::agents::account(&mut conn, agent).await?, Some((Role::Agent, AccountState::Disabled)));
    let unknown = AgentId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert_eq!(store::agents::account(&mut conn, unknown).await?, None);
    Ok(())
}

/// Un fichier joint inséré tel que `reply_files::add` l'écrit : `(agent, demande, premier octet de l'empreinte, nom)`.
async fn draft_file(pool: &PgPool, agent: &str, conversation: &str, byte: u8, name: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
         VALUES ($1::uuid, $2::uuid, $3, $4, 'image/png', 1, clock_timestamp()) RETURNING id::text",
    )
    .bind(conversation)
    .bind(agent)
    .bind(vec![byte; 32])
    .bind(name)
    .fetch_one(pool)
    .await?)
}

/// P1-T7d2 : à la mise en file, les fichiers joints par l'auteur sur cette demande partent avec la réponse (même
/// transaction) ; ceux d'un collègue ou d'une autre demande restent des brouillons. Le contexte d'envoi les relit
/// dans l'ordre d'ajout : empreinte, nom et type.
#[tokio::test]
async fn ac_p1_t7_reply_files_leave_with_the_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    const BILAL: &str = "0190a8f0-0000-7000-8000-00000000000b";
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'b@example.org', 'B', 'agent')")
        .bind(BILAL)
        .execute(&pool)
        .await?;
    let other: String = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
         SELECT contact_id, mailbox_id, 'email', 'open', now() FROM conversations RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let conversation = id.to_string();
    let first = draft_file(&pool, AGENT, &conversation, 1, "capture.png").await?;
    let second = draft_file(&pool, AGENT, &conversation, 2, "plan.png").await?;
    let theirs = draft_file(&pool, BILAL, &conversation, 3, "autre.png").await?;
    let elsewhere = draft_file(&pool, AGENT, &other, 4, "ailleurs.png").await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue_with(&app, &decided, "Salam", &[second.clone(), first.clone()]).await?;
    let attached: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT id::text, message_id::text FROM reply_files ORDER BY created_at")
            .fetch_all(&pool)
            .await?;
    let to = Some(message.to_string());
    assert_eq!(attached, [(first, to.clone()), (second, to), (theirs, None), (elsewhere, None)]);
    sqlx::query("UPDATE outbox SET not_before = 'epoch', next_attempt_at = 'epoch'").execute(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let mut conn = app.acquire().await?;
    let context = send::context(&mut conn, &claimed).await?.ok_or("pas de contexte")?;
    let files: Vec<(u8, &str, &str)> =
        context.files.iter().map(|f| (f.sha.as_bytes()[0], f.name.as_str(), f.mime.as_str())).collect();
    assert_eq!(files, [(1, "capture.png", "image/png"), (2, "plan.png", "image/png")]);
    Ok(())
}

/// P1-T7d2 : une réponse sans fichier joint a un contexte d'envoi sans fichier.
#[tokio::test]
async fn ac_p1_t7_reply_without_files_has_none() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let mut conn = app.acquire().await?;
    let context = send::context(&mut conn, &claimed).await?.ok_or("pas de contexte")?;
    assert!(context.files.is_empty());
    Ok(())
}

/// P1-T7d2 : `REPLY_FILES_MAX` fichiers partent ; un de plus (impossible par l'ajout, écrit ici à la main) et le
/// contexte d'envoi est refusé (`Corrupt`) : jamais une réponse avec une partie seulement de ses fichiers.
#[tokio::test]
async fn ac_p1_t7_send_context_refuses_more_files_than_allowed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (conversation, message) = queued_reply(&pool).await?;
    let max = u8::try_from(domain::limits::REPLY_FILES_MAX)?;
    for byte in 1..=max {
        draft_file(&pool, AGENT, &conversation.to_string(), byte, "x.png").await?;
    }
    sqlx::query("UPDATE reply_files SET message_id = $1::uuid").bind(message.to_string()).execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let mut conn = app.acquire().await?;
    let context = send::context(&mut conn, &claimed).await?.ok_or("pas de contexte")?;
    assert_eq!(context.files.len(), domain::limits::REPLY_FILES_MAX);
    draft_file(&pool, AGENT, &conversation.to_string(), max + 1, "x.png").await?;
    sqlx::query("UPDATE reply_files SET message_id = $1::uuid").bind(message.to_string()).execute(&pool).await?;
    assert!(matches!(send::context(&mut conn, &claimed).await, Err(RepoError::Corrupt)));
    Ok(())
}

/// Une réponse avec les fichiers `seen`, sur une demande où l'auteur a joint `files` (premier octet, taille).
async fn files_fixture(pool: &PgPool, files: &[(u8, i64)]) -> TestResult<(ConversationId, Vec<String>)> {
    let id = fixture(pool, &[("nadia@example.net", "unverified")], true).await?;
    let mut ids = Vec::new();
    for (byte, size) in files {
        let file = draft_file(pool, AGENT, &id.to_string(), *byte, "x.png").await?;
        sqlx::query("UPDATE reply_files SET size_bytes = $2 WHERE id = $1::uuid")
            .bind(&file)
            .bind(size)
            .execute(pool)
            .await?;
        ids.push(file);
    }
    Ok((id, ids))
}

async fn attached(pool: &PgPool) -> TestResult<Vec<Option<String>>> {
    Ok(sqlx::query_scalar("SELECT message_id::text FROM reply_files ORDER BY created_at").fetch_all(pool).await?)
}

/// P1-T7d2 : l'envoi dit quels fichiers l'agent a vus ; si le lot trouvé sous le verrou diffère (un fichier en plus,
/// en moins, ou inconnu), rien n'est écrit (`FilesChanged`).
#[tokio::test]
async fn ac_p1_t7_reply_refused_when_files_changed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, files) = files_fixture(&pool, &[(1, 1), (2, 1)]).await?;
    let app = app_pool(&pool).await?;
    let (decided, _) = reply(&app, id).await?;
    let unknown = "0190a8f0-0000-7000-8000-0000000000ff".to_owned();
    let seen: [Vec<String>; 4] = [
        vec![],
        files[..1].to_vec(),
        vec![files[0].clone(), files[1].clone(), unknown.clone()],
        vec![files[0].clone(), unknown],
    ];
    for seen in seen {
        let refused = queue_with(&app, &decided, "Salam", &seen).await;
        assert!(matches!(refused, Err(RepoError::FilesChanged)), "{seen:?} : {refused:?}");
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE kind = 'public_reply'").await?, 0);
    assert_eq!(attached(&pool).await?, [None, None]);
    // Sans fichier vu ni joint : la réponse part.
    sqlx::query("DELETE FROM reply_files").execute(&pool).await?;
    queue_with(&app, &decided, "Salam", &[]).await?;
    Ok(())
}

/// P1-T7d2 : un lot au-delà des bornes (fichiers rendus au brouillon par une annulation pendant que l'agent en joignait
/// d'autres) n'est jamais mis en file : `FilesTooLarge`, rien n'est écrit.
#[tokio::test]
async fn ac_p1_t7_reply_refused_when_files_over_bounds() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let max = i64::try_from(domain::limits::REPLY_FILE_MAX_BYTES)?;
    let total = i64::try_from(domain::limits::REPLY_FILES_TOTAL_MAX_BYTES)?;
    let (id, files) = files_fixture(&pool, &[(1, max), (2, total - max + 1)]).await?;
    let app = app_pool(&pool).await?;
    let (decided, _) = reply(&app, id).await?;
    assert!(matches!(queue_with(&app, &decided, "Salam", &files).await, Err(RepoError::FilesTooLarge)));
    sqlx::query("UPDATE reply_files SET size_bytes = $1 WHERE size_bytes <> $2")
        .bind(total - max)
        .bind(max)
        .execute(&pool)
        .await?;
    assert_eq!(queue_with(&app, &decided, "Salam", &files).await?, Version::new(1)?, "à la borne exacte");
    Ok(())
}

/// P1-T7d2 : plus de `REPLY_FILES_MAX` fichiers, même petits : `FilesTooLarge`.
#[tokio::test]
async fn ac_p1_t7_reply_refused_when_too_many_files() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let many: Vec<(u8, i64)> = (1..=u8::try_from(domain::limits::REPLY_FILES_MAX)? + 1).map(|b| (b, 1)).collect();
    let (id, files) = files_fixture(&pool, &many).await?;
    let app = app_pool(&pool).await?;
    let (decided, _) = reply(&app, id).await?;
    assert!(matches!(queue_with(&app, &decided, "Salam", &files).await, Err(RepoError::FilesTooLarge)));
    // La page n'en montre que `REPLY_FILES_MAX` : la borne passe avant la comparaison (« retirez-en », pas une boucle
    // « fichiers changés »).
    let shown = &files[..domain::limits::REPLY_FILES_MAX];
    assert!(matches!(queue_with(&app, &decided, "Salam", shown).await, Err(RepoError::FilesTooLarge)));
    sqlx::query("DELETE FROM reply_files WHERE id = $1::uuid").bind(&files[0]).execute(&pool).await?;
    queue_with(&app, &decided, "Salam", &files[1..]).await?;
    Ok(())
}

/// P1-T7d2 : « Annuler l'envoi » rend les fichiers au brouillon de l'auteur (même transaction que l'annulation).
#[tokio::test]
async fn ac_p1_t7_cancel_returns_files_to_draft() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, files) = files_fixture(&pool, &[(1, 1), (2, 1)]).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue_with(&app, &decided, "Salam", &files).await?;
    assert_eq!(attached(&pool).await?, [Some(message.to_string()), Some(message.to_string())]);
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    // Fichiers joints il y a longtemps : rendus, ils repartent pour un délai de conservation entier.
    sqlx::query("UPDATE reply_files SET created_at = 'epoch'").execute(&pool).await?;
    store::reply::cancel_queued(&app, &cap, &id, &message, Timestamp::from_unix_micros(NOW)?).await?;
    assert_eq!(attached(&pool).await?, [None, None]);
    let ages: Vec<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM created_at) * 1000000)::bigint FROM reply_files ORDER BY created_at",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(ages, [NOW, NOW], "rendus à l'instant de l'annulation");
    let later = Timestamp::from_unix_micros(NOW + 3_600 * SECOND)?;
    assert_eq!(store::reply_files::expire_drafts(&app, later).await?, 0, "pas purgés aussitôt");
    Ok(())
}

/// P1-T7d2 : une réponse retenue (marche parallèle, P2-T10a) garde ses fichiers : rien ne revient au brouillon.
#[tokio::test]
async fn ac_p1_t7_held_reply_keeps_its_files() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, files) = files_fixture(&pool, &[(1, 1)]).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue_with(&app, &decided, "Salam", &files).await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch', next_attempt_at = 'epoch'").execute(&pool).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    assert!(claim_at(&app, T0).await?.is_none(), "retenue, pas envoyée");
    assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE delivery = 'held'").await?, 1);
    assert_eq!(attached(&pool).await?, [Some(message.to_string())]);
    Ok(())
}

/// P1-T7d2 : échec `attachment_missing` (un contenu absent ou altéré) : les fichiers restent avec la réponse en échec,
/// jamais rendus au brouillon où le fichier cassé repartirait.
#[tokio::test]
async fn ac_p1_t7_missing_file_failure_keeps_files() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, files) = files_fixture(&pool, &[(1, 1)]).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue_with(&app, &decided, "Salam", &files).await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch', next_attempt_at = 'epoch'").execute(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    send::finish_failed(
        &app,
        testkit::send_worker_capability(),
        &claimed,
        "attachment_missing",
        None,
        Timestamp::from_unix_micros(T0)?,
    )
    .await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE delivery = 'failed'").await?, 1);
    assert_eq!(attached(&pool).await?, [Some(message.to_string())]);
    Ok(())
}

/// P1-T7d2 : échec définitif d'une réponse : ses fichiers reviennent au brouillon de l'auteur ; un échec temporaire ou
/// un résultat inconnu (qu'un renvoi humain refait avec le même message) les laisse à la réponse.
#[tokio::test]
async fn ac_p1_t7_failed_reply_returns_files_to_draft() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, files) = files_fixture(&pool, &[(1, 1)]).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue_with(&app, &decided, "Salam", &files).await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch', next_attempt_at = 'epoch'").execute(&pool).await?;
    let now = Timestamp::from_unix_micros(T0)?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    send::finish_failed(
        &app,
        testkit::send_worker_capability(),
        &claimed,
        "smtp_transient:451",
        Some(std::time::Duration::from_secs(60)),
        now,
    )
    .await?;
    assert_eq!(attached(&pool).await?, [Some(message.to_string())], "nouvel essai prévu");
    let claimed = claim_at(&app, T0 + 61 * SECOND).await?.ok_or("rien à envoyer")?;
    send::finish_failed(&app, testkit::send_worker_capability(), &claimed, "unknown_result", None, now).await?;
    assert_eq!(attached(&pool).await?, [Some(message.to_string())], "renvoi humain possible");
    // Issue tardive d'un travailleur après le résultat inconnu : le message n'est plus en file, rien ne revient.
    send::finish_failed(&app, testkit::send_worker_capability(), &claimed, "smtp_permanent:550", None, now).await?;
    assert_eq!(attached(&pool).await?, [Some(message.to_string())], "résultat inconnu gardé");
    // Renvoi refusé : la première tentative est peut-être arrivée avec eux, ils restent à la réponse.
    let resent =
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
                  SELECT kind, 'send_email:0:9', payload, message_id, recipient, 'epoch', 'epoch' FROM outbox WHERE kind = 'send_email'";
    sqlx::query(resent).execute(&pool).await?;
    sqlx::query("UPDATE messages SET delivery = 'queued' WHERE kind = 'public_reply'").execute(&pool).await?;
    let claimed = claim_at(&app, T0 + 1_800 * SECOND).await?.ok_or("rien à envoyer")?;
    send::finish_failed(&app, testkit::send_worker_capability(), &claimed, "smtp_permanent:550", None, now).await?;
    assert_eq!(attached(&pool).await?, [Some(message.to_string())], "renvoi refusé");
    sqlx::query("DELETE FROM outbox WHERE idempotency_key = 'send_email:0:9'").execute(&pool).await?;
    sqlx::query("UPDATE messages SET delivery = 'queued' WHERE kind = 'public_reply'").execute(&pool).await?;
    sqlx::query("UPDATE outbox SET dead_at = NULL, send_error = NULL, next_attempt_at = 'epoch'")
        .execute(&pool)
        .await?;
    let claimed = claim_at(&app, T0 + 3_600 * SECOND).await?.ok_or("rien à envoyer")?;
    send::finish_failed(&app, testkit::send_worker_capability(), &claimed, "smtp_permanent:550", None, now).await?;
    assert_eq!(attached(&pool).await?, [None], "rendus au brouillon");
    Ok(())
}

/// Un message au résultat inconnu, dont la dernière ligne d'outbox s'est terminée en `unknown_result`.
async fn unknown_result(pool: &PgPool, id: ConversationId) -> TestResult<MessageId> {
    let message = "0190a8f0-0000-7000-8000-0000000000e1";
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ($1::uuid, $2::uuid, 'public_reply', $3::uuid, 'Salam', 'failed')",
    )
    .bind(message)
    .bind(id.to_string())
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, send_error, dead_at)
         VALUES ('send_email', 'send_email:e1', jsonb_build_object('message_id', $1::text), $1::uuid,
                 'nadia@example.net', 'unknown_result', now())",
    )
    .bind(message)
    .execute(pool)
    .await?;
    Ok(MessageId::parse(message)?)
}

/// P2-T10a : boîte en marche parallèle, le renvoi d'un résultat inconnu est refusé sans rien écrire (il serait retenu
/// aussitôt, ou partirait au rallumage).
#[tokio::test]
async fn ac_p2_t10_resend_refused_for_a_parallel_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let message = unknown_result(&pool, id).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    let refused = store::reply::resend_unknown(&app, &cap, &id, &message, Timestamp::from_unix_micros(NOW)?).await;
    assert!(matches!(refused, Err(RepoError::NotResendable)), "{refused:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 1);
    Ok(())
}

/// Relecture de la PR 277 : le renvoi prend la boîte en partage, comme la mise en file. Pendant un passage en marche
/// parallèle pas encore validé, il attend la fin du changement, puis voit la marche parallèle et refuse.
#[tokio::test]
async fn ac_p2_t10_resend_waits_for_a_mode_change_in_progress() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let message = unknown_result(&pool, id).await?;
    let app = app_pool(&pool).await?;
    let mut change = pool.begin().await?;
    sqlx::query("SELECT 1 FROM mailboxes FOR UPDATE").execute(&mut *change).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&mut *change).await?;
    let resend = tokio::spawn({
        let app = app.clone();
        async move {
            let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
            let now = Timestamp::from_unix_micros(NOW)?;
            let done = store::reply::resend_unknown(&app, &cap, &id, &message, now).await;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(done)
        }
    });
    testkit::db::wait_for_locks(&pool, 1).await?;
    assert!(!resend.is_finished(), "le renvoi doit attendre le changement de mode");
    change.commit().await?;
    let refused = resend.await?.map_err(|e| e.to_string())?;
    assert!(matches!(refused, Err(RepoError::NotResendable)), "{refused:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 1);
    Ok(())
}

/// P2-T10a : une réponse retenue ne s'annule pas et ne se renvoie pas.
#[tokio::test]
async fn ac_p2_t10_held_reply_cannot_be_cancelled_or_resent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, message) = queued_reply(&pool).await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + interval '10 seconds'")
        .bind(NOW)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let support = domain::EmailAddress::parse("support@example.org")?;
    let now = Timestamp::from_unix_micros(NOW)?;
    store::send_mode::set(&mut conn, &support, domain::mailbox::SendMode::Live, store::send_mode::Waiting::Refuse, now)
        .await?;
    assert_eq!(outcome(&pool).await?.1, "held");
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    let cancel = store::reply::cancel_queued(&app, &cap, &id, &message, now).await;
    assert!(matches!(cancel, Err(RepoError::NotCancellable)), "{cancel:?}");
    let resend = store::reply::resend_unknown(&app, &cap, &id, &message, now).await;
    assert!(matches!(resend, Err(RepoError::NotResendable)), "{resend:?}");
    assert_eq!(outcome(&pool).await?.1, "held");
    Ok(())
}

/// P2-T10a, course inverse : une réponse écrite pendant qu'un changement de mode n'est pas encore validé attend la fin
/// du changement. Le changement vers l'envoi normal retient d'abord ce qui attendait ; la réponse écrite ensuite part.
#[tokio::test]
async fn ac_p2_t10_reply_queued_during_a_mode_change_waits_for_it() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    // Une réponse attend déjà dans une boîte en marche parallèle.
    let (id, before) = queued_reply(&pool).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let (decided, after) = reply(&app, id).await?;
    let mut change = pool.begin().await?;
    let (support, live) = (domain::EmailAddress::parse("support@example.org")?, domain::mailbox::SendMode::Live);
    let now = Timestamp::from_unix_micros(NOW)?;
    store::send_mode::set(&mut change, &support, live, store::send_mode::Waiting::Refuse, now).await?;
    let writer = tokio::spawn({
        let app = app.clone();
        async move { queue(&app, &decided, "Salam").await }
    });
    testkit::db::wait_for_locks(&pool, 1).await?;
    assert!(!writer.is_finished(), "la mise en file doit attendre le changement de mode");
    change.commit().await?;
    writer.await??;
    let states: Vec<(String, String)> = sqlx::query_as(
        "SELECT id::text, delivery::text FROM messages WHERE kind = 'public_reply' ORDER BY delivery::text",
    )
    .fetch_all(&pool)
    .await?;
    let held = (before.to_string(), "held".to_owned());
    assert_eq!(states, [held, (after.to_string(), "queued".to_owned())], "retenue avant, en file après");
    Ok(())
}

/// Prochain `NOTIFY conv_changed` en moins de 5 s ; `None` : aucun.
async fn signalled(listener: &mut sqlx::postgres::PgListener) -> TestResult<Option<String>> {
    match tokio::time::timeout(std::time::Duration::from_secs(5), listener.recv()).await {
        Ok(notice) => Ok(Some(notice?.payload().to_owned())),
        Err(_) => Ok(None),
    }
}

/// Audit du 22 déc. 2026 (E11) : un échec définitif signale les pages ouvertes sur la demande (`conv_changed`), qui
/// montraient encore « en file d'envoi » ; un échec suivi d'un nouvel essai ne change rien à l'écran, donc ne dit rien.
#[tokio::test]
async fn ac_p1_t8c_failed_send_signals_open_pages() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, _) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let cap = testkit::send_worker_capability;
    let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await?;
    listener.listen("conv_changed").await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let (now, retry) = (Timestamp::from_unix_micros(T0)?, Some(std::time::Duration::from_secs(60)));
    send::finish_failed(&app, cap(), &claimed, "smtp_transient:451", retry, now).await?;
    sqlx::query("SELECT pg_notify('conv_changed', 'repère')").execute(&pool).await?;
    assert_eq!(signalled(&mut listener).await?.as_deref(), Some("repère"), "nouvel essai prévu : aucun signal");
    let claimed = claim_at(&app, T0 + 61 * SECOND).await?.ok_or("rien à envoyer")?;
    send::finish_failed(&app, cap(), &claimed, "smtp_permanent:550", None, now).await?;
    assert_eq!(signalled(&mut listener).await?, Some(id.to_string()));
    Ok(())
}

/// Audit du 22 déc. 2026 (E11) : un travailleur disparu (bail échu) laisse un résultat inconnu, signalé lui aussi.
#[tokio::test]
async fn ac_p1_t8c_unknown_send_result_signals_open_pages() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, _) = queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await?;
    listener.listen("conv_changed").await?;
    claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert!(claim_at(&app, T0 + 86_400 * SECOND).await?.is_none());
    assert_eq!(outcome(&pool).await?.1, "failed");
    assert_eq!(signalled(&mut listener).await?, Some(id.to_string()));
    Ok(())
}

/// Audit du 22 déc. 2026 (E4) : une reprise accordée après la dernière tentative laisse la ligne réservable, avec sa trace
/// de remise. La boîte est dite bloquée au deuxième refus, pas au premier ni pour un échec ordinaire.
#[tokio::test]
async fn ac_p1_t9c_retry_after_the_last_attempt_stays_claimable() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let hour = Some(std::time::Duration::from_hours(1));
    let due: i64 = sqlx::query_scalar("SELECT (extract(epoch FROM not_before) * 1000000)::bigint FROM outbox")
        .fetch_one(&pool)
        .await?;
    for (rank, attempts) in [(1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 5), (7, 5)] {
        let at = T0 + i64::from(rank) * 3_600 * SECOND;
        let claimed = claim_at(&app, at).await?.ok_or("la ligne doit rester réservable")?;
        assert_eq!((claimed.attempts, claimed.due_us), (attempts, due), "essai {rank}");
        let (cap, sha) = (testkit::send_worker_capability(), domain::ports::RawSha256::from_bytes([7; 32]));
        send::record_handover(&app, &cap, &claimed, "nadia@example.net", &sha, 1, at_us(at)?).await?;
        // Une panne du serveur n'alerte qu'au quatrième essai : une coupure de quelques minutes se répare seule.
        let codes =
            [("smtp_transient:451", false), ("network", rank > 3), ("smtp_transient:421", rank > 3), ("tls", rank > 1)];
        for (code, blocked) in codes {
            sqlx::query("UPDATE outbox SET send_error = $1").bind(code).execute(&pool).await?;
            assert_eq!(
                send::blocked_by_mailbox(&app, domain::outgoing::Sending::Replies, at_us(at)?).await?,
                blocked,
                "essai {rank}, {code}"
            );
        }
        send::finish_failed(&app, cap, &claimed, "smtp_transient:535", hour, at_us(at)?).await?;
        assert_eq!(
            send::blocked_by_mailbox(&app, domain::outgoing::Sending::Replies, at_us(at)?).await?,
            rank > 1,
            "essai {rank}"
        );
        // « Rien » aux personnes : une réponse qui attend n'est pas en panne (P2-T40a6).
        assert!(!send::blocked_by_mailbox(&app, domain::outgoing::Sending::Off, at_us(at)?).await?);
    }
    let ranks: Vec<i32> =
        sqlx::query_scalar("SELECT attempt FROM outbound_emails ORDER BY attempt").fetch_all(&pool).await?;
    assert_eq!(ranks, (1..=7).collect::<Vec<_>>());
    assert_eq!(outcome(&pool).await?, (Some("smtp_transient:535".to_owned()), "queued".to_owned(), false, false));
    Ok(())
}

/// Audit du 22 déc. 2026 (E4) : pendant qu'une réponse réessaie un mot de passe refusé, les autres de sa boîte attendent
/// encore ; l'essai réussi, elles partent.
#[tokio::test]
async fn ac_p1_t9c_replies_wait_while_a_refused_password_is_retried() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let (app, cap) = (app_pool(&pool).await?, testkit::send_worker_capability());
    let refused = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let hour = Some(std::time::Duration::from_hours(1));
    send::finish_failed(&app, testkit::send_worker_capability(), &refused, "smtp_transient:535", hour, at_us(T0)?)
        .await?;
    // Ce refus vaut pour sa boîte seulement ; la ligne qui vient d'essayer ne se compte pas elle-même.
    let (ours, soon) = ("support@example.org", at_us(T0 + SECOND)?);
    let held = send::Refusal { address: ours.to_owned(), tries: 1, waiting: true };
    assert_eq!(send::refusal(&app, ours, None, soon).await?, Some(held));
    assert_eq!(send::refusal(&app, "autre@example.org", None, soon).await?, None);
    assert_eq!(send::refusal(&app, ours, Some(&refused.outbox_id), soon).await?, None);
    sqlx::raw_sql(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
           SELECT conversation_id, 'public_reply', author_agent_id, 'Suite', 'queued' FROM messages
            WHERE delivery = 'queued' RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
           SELECT 'send_email', 'send_email:' || id, jsonb_build_object('message_id', id), id, 'epoch', 'epoch' FROM m",
    )
    .execute(&pool)
    .await?;
    assert!(send::claim(&app, &cap, at_us(T0 + SECOND)?).await?.is_none(), "avant l'essai");
    let later = at_us(T0 + 3_601 * SECOND)?;
    let retried = send::claim(&app, &cap, later).await?.ok_or("essai de l'heure")?;
    assert_eq!(retried.outbox_id, refused.outbox_id);
    assert!(send::claim(&app, &cap, later).await?.is_none(), "pendant l'essai");
    sqlx::query("UPDATE outbox SET sent_at = now(), lease_until = NULL WHERE id::text = $1")
        .bind(&retried.outbox_id)
        .execute(&pool)
        .await?;
    assert!(send::claim(&app, &cap, later).await?.is_some(), "mot de passe accepté");
    Ok(())
}

/// Audit du 22 déc. 2026 (T6) : mot de passe refusé, les réponses de cette boîte qui attendent depuis 24 h sont réservées
/// pour finir en échec ; ni plus tôt, ni celles d'une autre boîte, ni deux fois.
#[tokio::test]
async fn ac_p1_t9c_overdue_replies_claimed_once_for_their_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, message) = queued_reply(&pool).await?;
    let (app, cap) = (app_pool(&pool).await?, testkit::send_worker_capability());
    let day = i64::try_from(limits::OUTBOX_HOLD_MAX.as_micros())?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
        .bind(T0)
        .execute(&pool)
        .await?;
    let ours = "support@example.org";
    assert!(send::claim_overdue(&app, &cap, ours, at_us(T0 + day - SECOND)?).await?.is_empty(), "avant 24 h");
    assert!(send::claim_overdue(&app, &cap, "autre@example.org", at_us(T0 + day)?).await?.is_empty(), "autre boîte");
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    assert!(
        send::claim_overdue(&app, &cap, ours, at_us(T0 + day)?).await?.is_empty(),
        "envoi coupé : retenue, pas en échec"
    );
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&pool).await?;
    let claimed = send::claim_overdue(&app, &cap, ours, at_us(T0 + day)?).await?;
    assert_eq!(claimed.iter().map(|c| c.message_id.clone()).collect::<Vec<_>>(), [message.to_string()]);
    assert!(send::claim_overdue(&app, &cap, ours, at_us(T0 + day)?).await?.is_empty(), "déjà réservée");
    Ok(())
}

/// Audit du 22 déc. 2026 (E10) : les messages qui précèdent un repère, avec le nombre de ceux qui restent ; rien avant le
/// premier, ni avec le repère d'une autre demande. Une demande sans message s'ouvre toujours.
#[tokio::test]
async fn ac_p1_t8b_messages_before_a_mark() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "verified")], true).await?;
    sqlx::query("DELETE FROM messages").execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    let empty = inbox::conversation(&mut conn, number, None).await?.ok_or("absente")?;
    assert_eq!((empty.messages.len(), empty.older), (0, 0));
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT c.id, 'inbound', c.contact_id, g::text, 'epoch'::timestamptz + g * interval '1 second'
         FROM conversations c, generate_series(1, 203) g",
    )
    .execute(&pool)
    .await?;
    let last = inbox::conversation(&mut conn, number, None).await?.ok_or("absente")?;
    assert_eq!((last.messages.len(), last.older), (200, 3));
    let mark = MessageId::parse(&last.messages.first().ok_or("vide")?.id)?;
    let before = inbox::conversation(&mut conn, number, Some(&mark)).await?.ok_or("absente")?;
    let bodies: Vec<_> = before.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!((bodies, before.older), (vec!["1", "2", "3"], 0));
    let first = MessageId::parse(&before.messages.first().ok_or("vide")?.id)?;
    assert!(inbox::conversation(&mut conn, number, Some(&first)).await?.is_none());
    Ok(())
}

/// P2-T32b : la signature en vigueur est figée à la mise en file. Un réglage changé ensuite ne change pas la réponse
/// qui attend, et la base refuse qu'on la retouche.
#[tokio::test]
async fn ac_p2_t32_signature_frozen_at_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    sqlx::query("UPDATE service_settings SET signature_fr = 'Équipe du Waqf', signature_en = 'Waqf team'")
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue(&app, &decided, "Salam").await?;
    sqlx::query("UPDATE service_settings SET signature_fr = 'Autre', signature_en = NULL").execute(&pool).await?;
    let outbox_id: String = sqlx::query_scalar("SELECT id::text FROM outbox").fetch_one(&pool).await?;
    let claimed = send::Claimed { outbox_id, message_id: message.to_string(), attempts: 1, due_us: 0 };
    let context = send::context(&mut *app.acquire().await?, &claimed).await?.ok_or("contexte absent")?;
    assert_eq!(context.signatures.texts(), [Some("Équipe du Waqf"), None, Some("Waqf team")]);
    for change in ["UPDATE outbox SET signatures = NULL", "UPDATE outbox SET signatures = ARRAY['x', 'y', 'z']"] {
        assert!(sqlx::query(change).execute(&app).await.is_err(), "figée par la base : {change}");
    }
    Ok(())
}

/// Réponse groupée (P4-T4c) sur la demande `id`, telle que l'écran la met en file.
async fn announce(app: &PgPool, id: ConversationId, cap: &CanBulkReply, to: BulletinId) -> TestResult<MessageId> {
    let (decided, message) = reply(app, id).await?;
    let body = ReplyBody::parse("C'est réglé.")?;
    let actions = domain::response_actions::MacroActions::none();
    let cancel = domain::reply::CancelWindow::default();
    let now = Timestamp::from_unix_micros(NOW)?;
    let queued = QueuedReply { decided: &decided, body: &body, now, cancel, actions: &actions, files: &[] };
    queue_bulletin_reply(app, queued, cap, to).await?;
    Ok(message)
}

/// F-BULLETIN-3 : sous le verrou, le droit D24 est relu, le bulletin est clos, la demande lui est liée et n'a pas déjà eu
/// sa réponse (une réponse annulée ne compte pas). Le brouillon de l'auteur reste ; une ligne d'audit par réponse.
#[tokio::test]
async fn ac_p4_t4_group_reply_checked_under_lock() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let text: String = sqlx::query_scalar(
            "INSERT INTO bulletins (severity, created_by, created_at, published_at) VALUES (1, $1::uuid, now(), now())
             RETURNING id::text",
        )
        .bind(AGENT)
        .fetch_one(&pool)
        .await?;
        sqlx::query("INSERT INTO bulletin_texts VALUES ($1::uuid, 'fr', 'Panne', 'Message', NULL)")
            .bind(&text)
            .execute(&pool)
            .await?;
        ids.push(BulletinId::parse(&text)?);
    }
    let [ours, other] = ids[..] else { return Err("deux bulletins".into()) };
    sqlx::query("UPDATE conversations SET bulletin_id = $1::uuid")
        .bind(ours.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let who = |n| testkit::active_principal_with(n, Role::Agent, Extras::from_list(&[Extra::BulkReply]));
    let cap = can_bulk_reply(&who(AgentId::parse(AGENT)?)?)?;
    let mut conn = app.acquire().await?;
    let refused = async |cap: &CanBulkReply, to: BulletinId, why: &str| -> TestResult {
        let error = announce(&app, id, cap, to).await.err().ok_or("acceptée")?;
        assert!(error.to_string().contains(why), "{error}");
        assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 0, "{why}");
        Ok(())
    };

    refused(&cap, ours, "droit de répondre en groupe perdu").await?;
    sqlx::query("WITH chief AS (INSERT INTO agents (email, display_name, role) VALUES ('chief@example.org', 'C', 'owner') RETURNING id)
         INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT $1::uuid, 'bulk_reply', id, now() FROM chief",)
        .bind(AGENT)
        .execute(&pool)
        .await?;
    refused(&cap, ours, "sans réponse de bulletin").await?;
    assert!(store::bulletin_reply::to_answer(&mut conn).await?.is_empty(), "pas encore clos");
    sqlx::query("UPDATE bulletins SET status = 'resolved', resolved_at = now()").execute(&pool).await?;
    assert_eq!(store::bulletin_reply::to_answer(&mut conn).await?, [ours]);
    refused(&cap, other, "sans réponse de bulletin").await?;
    let stranger = can_bulk_reply(&who(AgentId::parse("0190a8f0-0000-7000-8000-00000000000c")?)?)?;
    refused(&stranger, ours, "auteur").await?;
    // Relire le droit échoue : compte verrouillé ailleurs (une gêne, les autres demandes passent) ou base qui refuse (une
    // panne, l'envoi s'arrête). Le code de la base reste, rien n'est mis en file.
    let mut elsewhere = pool.begin().await?;
    sqlx::query("SELECT 1 FROM agents WHERE id = $1::uuid FOR UPDATE").bind(AGENT).execute(&mut *elsewhere).await?;
    let error = announce(&app, id, &cap, ours).await.err().ok_or("acceptée")?;
    assert!(error.to_string().contains("55P03"), "{error}");
    elsewhere.rollback().await?;
    sqlx::query("REVOKE SELECT ON agents FROM app_rw").execute(&pool).await?;
    let error = announce(&app, id, &cap, ours).await.err().ok_or("acceptée")?;
    assert!(error.to_string().contains("42501"), "{error}");
    sqlx::query("GRANT SELECT ON agents TO app_rw").execute(&pool).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 0);
    let waiting = store::bulletin_reply::waiting(&mut conn, ours).await?;
    assert_eq!((waiting.rows.len(), waiting.total, waiting.left_out), (1, 1, 0));
    let shown = waiting.rows.first().map(|r| (r.email.as_str(), r.twin, r.busy));
    assert_eq!(shown, Some(("nadia@example.net", false, false)));
    // Une boîte qui n'envoie pas (marche parallèle) ou une adresse qui rebondit : rien n'est mis en file.
    for (breaks, mends) in [
        ("UPDATE mailboxes SET send_mode = 'parallel'", "UPDATE mailboxes SET send_mode = 'live'"),
        ("UPDATE contact_emails SET status = 'bouncing'", "UPDATE contact_emails SET status = 'unverified'"),
    ] {
        sqlx::query(breaks).execute(&pool).await?;
        refused(&cap, ours, "sans réponse de bulletin").await?;
        let waiting = store::bulletin_reply::waiting(&mut conn, ours).await?;
        assert_eq!((waiting.rows.len(), waiting.total, waiting.left_out), (0, 0, 1), "{breaks}");
        assert!(store::bulletin_reply::to_answer(&mut conn).await?.is_empty(), "{breaks}");
        sqlx::query(mends).execute(&pool).await?;
    }
    assert_eq!(store::bulletin_reply::waiting(&mut conn, other).await?.total, 0);

    sqlx::query("INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at) VALUES ($1::uuid, $2::uuid, 'À moi', 0, now())")
        .bind(id.to_string())
        .bind(AGENT)
        .execute(&pool)
        .await?;
    let message = announce(&app, id, &cap, ours).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM drafts WHERE body = 'À moi'").await?, 1);
    let row: (Option<String>, String, String) = sqlx::query_as(
        "SELECT m.bulletin_id::text, o.recipient, o.idempotency_key FROM messages m JOIN outbox o ON o.message_id = m.id",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row, (Some(ours.as_uuid().to_string()), "nadia@example.net".into(), format!("send_email:{message}")));
    let audited = "SELECT count(*) FROM audit.audit_log WHERE action = 'bulletin.replied'";
    assert_eq!(count(&pool, audited).await?, 1);
    let again = announce(&app, id, &cap, ours).await.err().ok_or("deux réponses")?;
    assert!(again.to_string().contains("sans réponse de bulletin"), "{again}");
    assert!(store::bulletin_reply::to_answer(&mut conn).await?.is_empty());
    // La base refuse aussi une deuxième réponse, sans passer par ce code.
    let twice = sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, bulletin_id, delivery)
         SELECT conversation_id, kind, author_agent_id, body_text, bulletin_id, delivery FROM messages",
    );
    assert!(twice.execute(&pool).await.is_err());

    // Annulée dans le délai : la demande attend de nouveau, et peut recevoir la réponse.
    let agent = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    store::reply::cancel_queued(&app, &agent, &id, &message, Timestamp::from_unix_micros(NOW)?).await?;
    assert_eq!(store::bulletin_reply::waiting(&mut conn, ours).await?.total, 1);
    announce(&app, id, &cap, ours).await?;
    // Peut-être arrivée (résultat inconnu) : jamais deux fois. Échec certain ou retenue : rien n'est arrivé, on peut refaire.
    for (delivery, error, waits) in [
        ("failed", Some("unknown_result"), 0),
        ("failed", Some("smtp_permanent"), 1),
        ("sent", None, 0),
        ("held", None, 1),
    ] {
        sqlx::query("UPDATE messages SET delivery = $1::message_delivery WHERE delivery <> 'cancelled'")
            .bind(delivery)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE outbox SET send_error = $1").bind(error).execute(&pool).await?;
        assert_eq!(store::bulletin_reply::waiting(&mut conn, ours).await?.total, waits, "{delivery} {error:?}");
    }
    sqlx::query("UPDATE conversations SET status = 'closed'").execute(&pool).await?;
    let waiting = store::bulletin_reply::waiting(&mut conn, ours).await?;
    assert_eq!((waiting.rows.len(), waiting.total, waiting.left_out), (0, 0, 1));
    Ok(())
}

/// P2-T35a : le nom en vigueur est figé à la mise en file, comme la signature ; un renvoi décidé par un humain prend ceux
/// du moment.
#[tokio::test]
async fn ac_p2_t35_name_frozen_at_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("UPDATE service_settings SET tool_name = 'Premier', signature_fr = 'Un'").execute(&pool).await?;
    let (id, message) = queued_reply(&pool).await?;
    sqlx::query("UPDATE service_settings SET tool_name = 'Second', signature_fr = 'Deux'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    let context = send::context(&mut *app.acquire().await?, &claimed).await?.ok_or("contexte absent")?;
    assert_eq!((context.tool.chosen(), context.signatures.texts()[0]), (Some("Premier"), Some("Un")));
    for change in ["UPDATE outbox SET tool_name = NULL", "UPDATE outbox SET tool_name = 'x'"] {
        assert!(sqlx::query(change).execute(&app).await.is_err(), "figé par la base : {change}");
    }

    assert!(claim_at(&app, T0 + 301 * SECOND).await?.is_none(), "résultat inconnu");
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    store::reply::resend_unknown(&app, &cap, &id, &message, at_us(T0 + 400 * SECOND)?).await?;
    let again = claim_at(&app, T0 + 401 * SECOND).await?.ok_or("le renvoi doit partir")?;
    let context = send::context(&mut *app.acquire().await?, &again).await?.ok_or("contexte absent")?;
    assert_eq!((context.tool.chosen(), context.signatures.texts()[0]), (Some("Second"), Some("Deux")));
    Ok(())
}

/// Une réponse garde le brouillon de l'IA dont vient son texte (P6-T5b2c), le plus récent d'abord ; pas celui d'une autre demande,
/// ni pour une réponse écrite à la main.
#[tokio::test]
async fn ac_p6_t5_reply_keeps_the_draft_it_comes_from() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    let app = app_pool(&pool).await?;
    let run = async |body: &str, minutes: i32, here: bool| -> TestResult<String> {
        Ok(sqlx::query_scalar(
            "WITH c AS (SELECT id, contact_id FROM conversations WHERE id = $1::uuid),
                  o AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                        SELECT contact_id, 'email', 'open', now() FROM c WHERE NOT $5 RETURNING id, contact_id),
                  m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                        SELECT id, 'inbound', contact_id, 'Bonjour' FROM (SELECT * FROM c WHERE $5 UNION ALL SELECT * FROM o) t
                        RETURNING id, conversation_id),
                  r AS (INSERT INTO ai_runs (conversation_id, message_id, requested_by, requested_at, lang, started_at, finished_at,
                                             model, rules_version, proposal)
                        SELECT conversation_id, id, $2::uuid, now() - $4 * interval '1 minute', 'fr', now(), now(), 'essai', 1, 'answer'
                        FROM m RETURNING id)
             INSERT INTO ai_drafts (run_id, body) SELECT id, $3 FROM r RETURNING run_id::text",
        )
        .bind(id.to_string())
        .bind(AGENT)
        .bind(body)
        .bind(minutes)
        .bind(here)
        .fetch_one(&pool)
        .await?)
    };
    let old = run("Débranchez l'écran, attendez une minute, puis rebranchez-le doucement.", 2, true).await?;
    let new = run("Débranchez l'écran, attendez une minute, puis rebranchez-le vite.", 1, true).await?;
    run("Envoyez-nous une photo du voyant qui se trouve sous l'écran.", 0, false).await?;
    let trace = async |body: &str| -> TestResult<Option<String>> {
        let (decided, message) = reply(&app, id).await?;
        queue(&app, &decided, body).await?;
        let kept = sqlx::query_scalar("SELECT ai_draft_run_id::text FROM messages WHERE id = $1::uuid");
        Ok(kept.bind(message.to_string()).fetch_one(&pool).await?)
    };
    let sent = "Salam. Débranchez l'écran, attendez une minute, puis rebranchez-le";
    for (body, from) in [
        (format!("{sent} doucement."), Some(&new)),
        ("Bonjour, attendez une minute, puis rebranchez-le doucement, merci d'avance.".to_owned(), None),
        ("Attendez une minute, puis rebranchez-le doucement, écran attendez.".to_owned(), None),
        ("Écran : attendez une minute, puis rebranchez-le doucement !".to_owned(), Some(&old)),
        ("Envoyez-nous une photo du voyant qui se trouve sous l'écran.".to_owned(), None),
    ] {
        assert_eq!(trace(&body).await?.as_ref(), from, "{body}");
    }
    Ok(())
}

/// Langue de l'email de la réponse en file, relue comme à l'envoi.
async fn email_language(app: &PgPool, claimed: &send::Claimed) -> TestResult<Option<String>> {
    Ok(send::context(&mut *app.acquire().await?, claimed).await?.ok_or("contexte absent")?.language)
}

/// P1-T22n : sans langue connue, la réponse prend la langue réglée, figée à la mise en file ; un renvoi décidé par un
/// humain prend celle du moment.
#[tokio::test]
async fn ac_p1_t22_reply_language_frozen_at_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'ar'").execute(&pool).await?;
    let (id, message) = queued_reply(&pool).await?;
    sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'fr'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert_eq!(email_language(&app, &claimed).await?.as_deref(), Some("ar"));
    // La langue apprise ensuite ne change pas non plus un email peut-être déjà parti.
    sqlx::query("UPDATE conversations SET language = 'en'").execute(&pool).await?;
    assert_eq!(email_language(&app, &claimed).await?.as_deref(), Some("ar"));
    for change in ["UPDATE outbox SET language = NULL", "UPDATE outbox SET language = 'en'"] {
        assert!(sqlx::query(change).execute(&app).await.is_err(), "figée par la base : {change}");
    }
    sqlx::query("UPDATE conversations SET language = NULL").execute(&pool).await?;

    assert!(claim_at(&app, T0 + 301 * SECOND).await?.is_none(), "résultat inconnu");
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    store::reply::resend_unknown(&app, &cap, &id, &message, at_us(T0 + 400 * SECOND)?).await?;
    let again = claim_at(&app, T0 + 401 * SECOND).await?.ok_or("le renvoi doit partir")?;
    assert_eq!(email_language(&app, &again).await?.as_deref(), Some("fr"));
    Ok(())
}

/// P1-T22n : une langue connue passe avant le réglage, à la mise en file comme au renvoi ; une ligne d'avant la migration
/// garde la langue de la demande.
#[tokio::test]
async fn ac_p1_t22_known_language_wins_over_the_setting() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'ar'").execute(&pool).await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    sqlx::query("UPDATE conversations SET language = 'de'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let (decided, message) = reply(&app, id).await?;
    queue(&app, &decided, "Salam").await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch', next_attempt_at = 'epoch'").execute(&pool).await?;
    let claimed = claim_at(&app, T0).await?.ok_or("rien à envoyer")?;
    assert_eq!(email_language(&app, &claimed).await?.as_deref(), Some("de"));

    assert!(claim_at(&app, T0 + 301 * SECOND).await?.is_none(), "résultat inconnu");
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    store::reply::resend_unknown(&app, &cap, &id, &message, at_us(T0 + 400 * SECOND)?).await?;
    let again = claim_at(&app, T0 + 401 * SECOND).await?.ok_or("le renvoi doit partir")?;
    assert_eq!(email_language(&app, &again).await?.as_deref(), Some("de"));

    sqlx::raw_sql(
        "ALTER TABLE outbox DISABLE TRIGGER outbox_frozen_columns; UPDATE outbox SET language = NULL;
         ALTER TABLE outbox ENABLE TRIGGER outbox_frozen_columns; UPDATE conversations SET language = 'tr'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(email_language(&app, &again).await?.as_deref(), Some("tr"));
    Ok(())
}

/// P1-T22n : l'aperçu lit la langue que la mise en file figera.
#[tokio::test]
async fn ac_p1_t22_preview_context_follows_the_setting() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?;
    sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'ar'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let read = send::preview_context(&mut conn, &id).await?.ok_or("demande absente")?;
    assert_eq!(read.language.as_deref(), Some("ar"));
    sqlx::query("UPDATE conversations SET language = 'fr'").execute(&pool).await?;
    let read = send::preview_context(&mut conn, &id).await?.ok_or("demande absente")?;
    assert_eq!(read.language.as_deref(), Some("fr"));
    Ok(())
}

/// Un autre travailleur est en train de réserver la ligne, sa transaction encore ouverte. Celui-ci passe son chemin : s'il la
/// réservait à son tour après l'autre, la même réponse partirait deux fois. `tokio::join!` ne force pas ce croisement.
#[tokio::test]
async fn ac_p1_t9b_row_being_claimed_is_never_claimed_again() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    queued_reply(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut other = app.begin().await?;
    let taken = sqlx::query(
        "UPDATE outbox SET attempts = attempts + 1, lease_until = 'epoch'::timestamptz + $1 * interval '1 microsecond'",
    )
    .bind(T0 + 300 * SECOND)
    .execute(&mut *other)
    .await?;
    assert_eq!(taken.rows_affected(), 1);
    let mut second = {
        let (app, now) = (app.clone(), at_us(T0)?);
        tokio::spawn(async move { send::claim(&app, &testkit::send_worker_capability(), now).await })
    };
    let released = async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        other.commit().await
    };
    // Code sain : la ligne prise est sautée, sans attendre. Sinon la réservation attend l'autre, puis reprend la ligne.
    let claimed = tokio::select! {
        claimed = &mut second => claimed,
        done = released => { done?; second.await }
    };
    assert_eq!(claimed??, None, "réservée deux fois");
    Ok(())
}

/// Une réponse automatique authentifiée (« absent du bureau ») ne confirme pas l'adresse : personne n'a répondu.
#[tokio::test]
async fn ac_p1_t22_autoreply_alone_never_confirms_the_address() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool, &[("nadia@example.net", "unverified")], true).await?.to_string();
    let mut conn = pool.acquire().await?;
    for (category, confirmed) in [("auto_reply_header", false), ("human", true)] {
        sqlx::query(
            "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                        SELECT id, 'inbound', contact_id, 'Salam' FROM conversations RETURNING id)
             INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
             SELECT id, sha256($1::bytea), sha256($1::bytea || 'r'::bytea), 'nadia@example.net',
                    '{\"dmarc\":\"pass\",\"dmarc_from\":\"example.net\"}', $2 FROM m",
        )
        .bind(category.as_bytes())
        .bind(category)
        .execute(&pool)
        .await?;
        assert_eq!(store::recipient::proven(&mut conn, &id, "nadia@example.net").await?, confirmed, "{category}");
    }
    Ok(())
}
