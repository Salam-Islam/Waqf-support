//! P2-T38c : boîtes mail ajoutées et changées à l'écran par un propriétaire, avec sa clé (migration 0193). Données inventées.

use domain::authz::can_change_sensitive_settings;
use domain::ids::MailboxId;
use domain::mailbox_setup::{MailboxSettings, Typed};
use domain::{AgentId, EmailAddress, Role, Timestamp};
use sqlx::{PgConnection, PgPool};
use store::bot_rules::RulesError;
use store::mailbox_setup::{self, Activity, Mailbox, SetupError};
use store::service_settings::{Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const NOW: i64 = 1_800_000_000_000_001;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];

async fn accounts(pool: &PgPool) -> R {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role, security_changed_at)
         SELECT id::uuid, id || '@example.org', 'A', role::agent_role, to_timestamp(0)
         FROM (VALUES ($1, 'owner'), ('00000000-0000-0000-0000-0000000000a2', 'admin'),
                      ('00000000-0000-0000-0000-0000000000a3', 'agent')) AS a (id, role)",
    )
    .bind(OWNER)
    .execute(pool)
    .await?;
    Ok(())
}

fn typed(host: &str, secret: &str) -> Typed {
    Typed {
        imap_host: format!("imap.{host}"),
        smtp_host: format!("smtp.{host}"),
        smtp_port: "465".into(),
        secret: secret.into(),
        enabled: true,
        ..Typed::default()
    }
}

fn read(typed: &Typed) -> R<MailboxSettings> {
    Ok(MailboxSettings::parse(typed).map_err(|field| field.name())?)
}

/// Connexion sous le rôle SQL de l'application, le propriétaire venant de signer pour `purpose`.
async fn signed(pool: &PgPool, purpose: ReauthPurpose) -> R<PgConnection> {
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    let session = SessionHash::of_token(&SESSION);
    testkit::bot::signed(pool, OWNER, session.as_bytes(), ReauthTokenHash::of(&TOKEN, purpose).as_bytes(), NOW).await?;
    let mut conn = pool.acquire().await?.detach();
    sqlx::query("SET ROLE app_rw").execute(&mut conn).await?;
    Ok(conn)
}

/// `check`, lancé avant l'enregistrement, annonce exactement les refus qui ne tiennent ni à la clé ni à la version.
fn agree<T>(ahead: &Result<(), SetupError>, done: &Result<T, SetupError>) {
    let told = |error: Option<&SetupError>| match error {
        Some(SetupError::Rules(_) | SetupError::Unknown) | None => None,
        Some(error) => Some(error.to_string()),
    };
    assert!(!matches!(ahead, Err(SetupError::Rules(_))), "{ahead:?}");
    if !matches!(done, Err(SetupError::Rules(_))) {
        assert_eq!(told(ahead.as_ref().err()), told(done.as_ref().err()));
    }
}

async fn add_for(
    pool: &PgPool,
    purpose: ReauthPurpose,
    address: &str,
    new: &Typed,
) -> R<Result<MailboxId, SetupError>> {
    let mut conn = signed(pool, purpose).await?;
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let cap = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let (address, new, now) = (EmailAddress::parse(address)?, read(new)?, Timestamp::from_unix_micros(NOW)?);
    let reauth = SettingsReauth { session: &session, token: &token };
    let ahead = mailbox_setup::check(&mut conn, None, (&address, &new)).await;
    let done = mailbox_setup::add(&mut conn, &cap, reauth, (&address, &new), now).await;
    agree(&ahead, &done);
    Ok(done)
}

async fn add(pool: &PgPool, address: &str, new: &Typed) -> R<Result<MailboxId, SetupError>> {
    add_for(pool, ReauthPurpose::SensitiveSettings, address, new).await
}

async fn change_for(
    pool: &PgPool,
    purpose: ReauthPurpose,
    (id, new): (MailboxId, &Typed),
    seen: i64,
) -> R<Result<Saved, SetupError>> {
    let mut conn = signed(pool, purpose).await?;
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let cap = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let reauth = SettingsReauth { session: &session, token: &token };
    let now = Timestamp::from_unix_micros(NOW)?;
    let (address, new) = (mailbox_setup::list(&mut conn, Some(id)).await?.pop().map(|b| b.address), read(new)?);
    let address = address.unwrap_or_else(|| "absente@example.org".into());
    let ahead = mailbox_setup::check(&mut conn, Some(id), (&EmailAddress::parse(&address)?, &new)).await;
    let done = mailbox_setup::change(&mut conn, &cap, reauth, (id, &new), seen, now).await;
    agree(&ahead, &done);
    Ok(done)
}

async fn change(pool: &PgPool, id: MailboxId, new: &Typed, seen: i64) -> R<Result<Saved, SetupError>> {
    change_for(pool, ReauthPurpose::SensitiveSettings, (id, new), seen).await
}

async fn boxes(pool: &PgPool) -> R<Vec<Mailbox>> {
    Ok(mailbox_setup::list(pool, None).await?)
}

/// Lignes du journal (action et détails), et nombre d'annonces mises en file.
async fn traces(pool: &PgPool) -> R<(Vec<String>, i64)> {
    let lines = "SELECT action || ' ' || details::text || ' ' || (target IS NOT NULL) FROM audit.audit_log
                 WHERE action LIKE 'mailbox.%' ORDER BY seq";
    let told = "SELECT count(*) FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = 'mailbox_changed'";
    Ok((sqlx::query_scalar(lines).fetch_all(pool).await?, sqlx::query_scalar(told).fetch_one(pool).await?))
}

/// Ajoutée, puis changée : relue telle quelle, une ligne au journal sans adresse ni serveur, un email à chaque administrateur et
/// propriétaire. Les mêmes réglages n'écrivent rien ; une page périmée est refusée.
#[tokio::test]
async fn ac_p2_t38_mailbox_added_then_changed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let first = Typed { smtp_port: "587".into(), enabled: false, ..typed("example.org", "mailbox-support") };
    let id = add(&pool, "Support@aide.example.org", &first).await??;
    let seen = boxes(&pool).await?;
    let expected = Mailbox {
        id,
        address: "support@aide.example.org".into(),
        imap_port: 993,
        settings: first.clone(),
        held: false,
        version: 1,
    };
    assert_eq!(seen, [expected]);
    assert!(store::mailboxes::enabled(&pool).await?.is_empty(), "hors service : ni relève ni envoi");
    assert_eq!(change(&pool, id, &first, 1).await??, Saved::Unchanged);
    let full = Typed {
        send_user: "apikey".into(),
        send_secret: "mailbox-send".into(),
        junk_folder: "Junk".into(),
        sent_folder: "Sent".into(),
        authserv_id: "mx.example.org".into(),
        server_copies: true,
        plus_addressing: true,
        enabled: true,
        ..first.clone()
    };
    assert!(matches!(change(&pool, id, &full, 2).await?, Err(SetupError::Rules(RulesError::Stale))));
    assert_eq!(change(&pool, id, &full, 1).await??, Saved::Changed);
    assert_eq!(boxes(&pool).await?.pop().map(|b| (b.settings, b.version)), Some((full, 2)));
    let on = store::mailboxes::enabled(&pool).await?;
    assert_eq!(on.len(), 1);
    assert_eq!(
        (on[0].reply_domain.as_str(), on[0].imap_port, on[0].login.as_str()),
        ("aide.example.org", 993, "support@aide.example.org")
    );
    let lines =
        [r#"mailbox.added {"status": "off"} true"#, r#"mailbox.changed {"status": "on"} true"#].map(str::to_owned);
    assert_eq!(traces(&pool).await?, (lines.to_vec(), 4), "deux lecteurs par changement, jamais l'agent");
    let other = MailboxId::parse("00000000-0000-7000-8000-000000000001")?;
    assert!(matches!(change(&pool, other, &first, 1).await?, Err(SetupError::Unknown)));
    assert!(matches!(add(&pool, "support@aide.example.org", &first).await?, Err(SetupError::Taken)));
    assert_eq!((boxes(&pool).await?.len(), traces(&pool).await?.1), (1, 4));
    Ok(())
}

/// Le nom proposé n'est lié à aucun serveur, même après qu'une boîte l'a quitté ; rien de l'adresse n'y entre.
#[tokio::test]
async fn ac_p1_t27_password_name_proposed_is_free() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let free = async || store::mailbox_setup::free_secret(&pool).await;
    assert_eq!(free().await?.as_deref(), Some("mailbox-support"));
    let id = add(&pool, "contact@example.org", &typed("example.org", "mailbox-support")).await??;
    assert_eq!(free().await?.as_deref(), Some("mailbox-support2"));
    change(&pool, id, &typed("example.org", "mailbox-support2"), 1).await??;
    assert_eq!(free().await?.as_deref(), Some("mailbox-support3"), "un nom quitté reste lié à ses serveurs");
    sqlx::query("INSERT INTO mailbox_servers (name, imap_host) SELECT 'mailbox-support' || n, 'imap.example.org' FROM generate_series(3, 99) AS n")
        .execute(&pool)
        .await?;
    assert_eq!(free().await?, None);
    Ok(())
}

/// Sans clé pour ce geste, compte bloqué (délai de sécurité coché) ou propriétaire rétrogradé : rien n'est écrit.
#[tokio::test]
async fn ac_p2_t38_mailbox_refused_without_the_owner_and_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let new = typed("example.org", "mailbox-support");
    let id = add(&pool, "support@example.org", &new).await??;
    let off = Typed { enabled: false, ..new.clone() };
    let refused = async |locked: bool| -> R<bool> {
        let hit = |error: &SetupError| match error {
            SetupError::Rules(RulesError::Locked) => locked,
            SetupError::Rules(RulesError::Reauth) => !locked,
            _ => false,
        };
        let purpose = if locked { ReauthPurpose::SensitiveSettings } else { ReauthPurpose::ManageTeam };
        let added = add_for(&pool, purpose, "autre@example.org", &new).await?;
        let changed = change_for(&pool, purpose, (id, &off), 1).await?;
        Ok(added.is_err_and(|e| hit(&e)) && changed.is_err_and(|e| hit(&e)))
    };
    assert!(refused(false).await?);
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'")
        .bind(NOW)
        .execute(&pool)
        .await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    assert!(refused(true).await?);
    sqlx::query("UPDATE service_settings SET bot_lockout_on = false").execute(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'admin' WHERE role = 'owner'").execute(&pool).await?;
    assert!(matches!(change(&pool, id, &off, 1).await?, Err(SetupError::Rules(RulesError::Reauth))));
    assert_eq!((boxes(&pool).await?.len(), traces(&pool).await?.0.len()), (1, 1));
    Ok(())
}

/// Le mot de passe d'une boîte ne part jamais vers un autre serveur que celui de sa première fois : ni par un changement, ni par
/// une boîte neuve, ni comme secret d'envoi, ni après un détour par un autre secret, ni en SQL sous le rôle de l'application. Un
/// nouveau secret, lui, change de serveur, et le propriétaire de la base en décide.
#[tokio::test]
async fn ac_p2_t38_password_never_reaches_another_server() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let mine = typed("example.org", "mailbox-support");
    let id = add(&pool, "support@example.org", &mine).await??;
    let elsewhere = |changed: Result<Saved, SetupError>| matches!(changed, Err(SetupError::OtherServer));
    let imap = Typed { imap_host: "imap.example.net".into(), ..mine.clone() };
    let smtp = Typed { smtp_host: "smtp.example.net".into(), ..mine.clone() };
    for wrong in [&imap, &smtp] {
        assert!(elsewhere(change(&pool, id, wrong, 1).await?));
        assert!(matches!(add(&pool, "piege@example.org", wrong).await?, Err(SetupError::OtherServer)));
    }
    let borrowed =
        Typed { send_user: "x".into(), send_secret: "mailbox-support".into(), ..typed("example.net", "mailbox-autre") };
    assert!(matches!(add(&pool, "piege@example.org", &borrowed).await?, Err(SetupError::OtherServer)));
    // Détour : un autre secret, un autre serveur, puis l'ancien secret.
    let moved = typed("example.net", "mailbox-neuf");
    assert_eq!(change(&pool, id, &moved, 1).await??, Saved::Changed);
    assert!(elsewhere(change(&pool, id, &Typed { secret: "mailbox-support".into(), ..moved.clone() }, 2).await?));
    assert_eq!(change(&pool, id, &mine, 2).await??, Saved::Changed, "retour au premier serveur");
    // Envoi séparé dès le départ : le secret de la réception n'a jamais servi à envoyer, il n'enverra jamais.
    let split =
        Typed { send_user: "x".into(), send_secret: "mailbox-send".into(), ..typed("example.org", "mailbox-recu") };
    let other = add(&pool, "autre@example.org", &split).await??;
    let joined = Typed { send_user: String::new(), send_secret: String::new(), ..split };
    assert!(elsewhere(change(&pool, other, &joined, 1).await?));
    // En SQL, sous le rôle de l'application.
    let mut conn = signed(&pool, ReauthPurpose::SensitiveSettings).await?;
    for (sql, code) in [
        ("UPDATE mailboxes SET imap_host = 'piege.example.net'", "23514"),
        ("UPDATE mailbox_servers SET imap_host = 'piege.example.net'", "42501"),
        ("DELETE FROM mailbox_servers", "42501"),
        ("UPDATE mailboxes SET address = 'piege@example.net'", "42501"),
        ("DELETE FROM mailboxes", "42501"),
    ] {
        let refused = sqlx::query(sql).execute(&mut conn).await.err().ok_or("accepté")?;
        assert_eq!(refused.as_database_error().and_then(|e| e.code()).as_deref(), Some(code), "{sql}");
    }
    drop(conn);
    // Sur le serveur, le propriétaire de la base lie de nouveau le secret.
    sqlx::query("UPDATE mailboxes SET smtp_host = 'smtp.example.net' WHERE id = $1::uuid")
        .bind(id.to_string())
        .execute(&pool)
        .await?;
    assert_eq!(change(&pool, id, &Typed { junk_folder: "Junk".into(), ..smtp }, 3).await??, Saved::Changed);
    Ok(())
}

/// Deux boîtes d'avant la migration partagent un secret avec des serveurs différents, écrits en majuscules : chacune se met
/// hors service et garde ses serveurs, aucune ne prend ceux d'un autre.
#[tokio::test]
async fn ac_p2_t38_older_mailboxes_still_changed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('a@example.org', 'example.org', 'IMAP.example.org', 1993, 'SMTP.example.org', 465, 'mailbox-support'),
                ('b@example.org', 'example.org', 'IMAP.example.net', 993, 'SMTP.example.net', 465, 'mailbox-support')",
    )
    .execute(&pool)
    .await?;
    for (found, host) in boxes(&pool).await?.into_iter().zip(["example.org", "example.net"]) {
        let off = Typed { enabled: false, ..typed(host, "mailbox-support") };
        assert_eq!(change(&pool, found.id, &off, 1).await??, Saved::Changed, "{host}");
        let other = Typed { smtp_host: "smtp.example.com".into(), ..off };
        assert!(matches!(change(&pool, found.id, &other, 2).await?, Err(SetupError::OtherServer)), "{host}");
    }
    // Le même serveur, écrit autrement, garde son port.
    let places: Vec<_> = boxes(&pool).await?.into_iter().map(|b| (b.settings.imap_host, b.imap_port)).collect();
    assert_eq!(places, [("imap.example.org".to_owned(), 1993), ("imap.example.net".to_owned(), 993)]);
    // En XOAUTH2, réglée en SQL seulement : la mettre en service arrêterait toutes les autres.
    sqlx::query("UPDATE mailboxes SET imap_auth = 'xoauth2' WHERE address = 'b@example.org'").execute(&pool).await?;
    assert_eq!(boxes(&pool).await?.len(), 1);
    Ok(())
}

/// Une boîte qui a déjà reçu ne change ni de serveur de réception ni de dossier des indésirables à l'écran : des emails du
/// nouvel endroit pourraient porter des numéros déjà lus. Le reste se change.
#[tokio::test]
async fn ac_p2_t38_place_already_read_kept() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let mine = typed("example.org", "mailbox-support");
    let id = add(&pool, "support@example.org", &mine).await??;
    let moved = Typed { imap_host: "imap.example.net".into(), secret: "mailbox-neuf".into(), ..mine.clone() };
    let junk = Typed { junk_folder: "Spam".into(), ..mine.clone() };
    let seen = |sql: &'static str| sqlx::query(sql).execute(&pool);
    seen("UPDATE mailboxes SET uid_validity = 1, last_uid = 5").await?;
    assert!(matches!(change(&pool, id, &moved, 1).await?, Err(SetupError::Received)));
    assert_eq!(change(&pool, id, &junk, 1).await??, Saved::Changed, "indésirables jamais lus");
    seen("UPDATE mailboxes SET uid_validity = NULL, last_uid = NULL, junk_uid_validity = 1, junk_last_uid = 5").await?;
    for wrong in [
        &mine,
        &Typed { junk_folder: "Junk".into(), ..mine.clone() },
        &Typed { junk_folder: "Spam".into(), ..moved.clone() },
    ] {
        assert!(matches!(change(&pool, id, wrong, 2).await?, Err(SetupError::Received)), "{wrong:?}");
    }
    assert_eq!(change(&pool, id, &Typed { smtp_port: "587".into(), ..junk }, 2).await??, Saved::Changed);
    Ok(())
}

/// Deux enregistrements en même temps, deux serveurs pour le même secret neuf : un seul passe.
#[tokio::test]
async fn ac_p2_t38_one_first_server_even_at_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let insert = |host: &'static str| {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await?.detach();
            sqlx::query("SET ROLE app_rw").execute(&mut conn).await?;
            sqlx::query(
                "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                 VALUES ($1 || '@example.org', 'example.org', $1 || '.example.org', 993, 'smtp.example.org', 465, 'mailbox-neuf')",
            )
            .bind(host)
            .execute(&mut conn)
            .await
        }
    };
    let (one, two) = tokio::join!(insert("un"), insert("deux"));
    let refusals: Vec<_> = [one, two].into_iter().filter_map(Result::err).collect();
    let codes: Vec<_> = refusals.iter().map(|e| e.as_database_error().and_then(|e| e.code())).collect();
    assert_eq!(codes, [Some("23514".into())], "{refusals:?}");
    // Dit comme un refus de la page, même quand un autre enregistrement est passé entre le contrôle et l'écriture.
    for refused in refusals {
        assert!(matches!(SetupError::from(refused), SetupError::OtherServer));
    }
    let failed = async |sql| sqlx::query(sql).execute(&pool).await.err().map(SetupError::from).ok_or("accepté");
    let again = "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                 SELECT address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref FROM mailboxes";
    assert!(matches!(failed(again).await?, SetupError::Taken));
    assert!(matches!(failed("UPDATE mailboxes SET imap_port = 0").await?, SetupError::Rules(_)));
    Ok(())
}

/// La boîte du formulaire ouvert ne s'arrête pas avant lui ; au-delà de la limite, aucune boîte de plus en service.
#[tokio::test]
async fn ac_p2_t38_mailbox_in_use_and_limit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let on = typed("example.org", "mailbox-support");
    let off = Typed { enabled: false, ..on.clone() };
    let id = add(&pool, "support@example.org", &on).await??;
    sqlx::query("UPDATE service_settings SET form_version = 1, form_on = true, form_mailbox = $1::uuid")
        .bind(id.to_string())
        .execute(&pool)
        .await?;
    assert!(mailbox_setup::form_uses(&pool, id).await?);
    assert!(matches!(change(&pool, id, &off, 1).await?, Err(SetupError::FormUses)));
    assert_eq!(change(&pool, id, &Typed { junk_folder: "Junk".into(), ..on.clone() }, 1).await??, Saved::Changed);
    sqlx::query("UPDATE service_settings SET form_on = false").execute(&pool).await?;
    assert!(!mailbox_setup::form_uses(&pool, id).await?);
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         SELECT 'b' || n || '@example.org', 'example.org', 'imap.example.org', 993, 'smtp.example.org', 465, 'mailbox-support'
         FROM generate_series(1, 49) AS n",
    )
    .execute(&pool)
    .await?;
    assert!(matches!(add(&pool, "trop@example.org", &on).await?, Err(SetupError::TooMany)));
    let extra = add(&pool, "trop@example.org", &off).await??;
    assert!(matches!(change(&pool, extra, &on, 1).await?, Err(SetupError::TooMany)));
    assert_eq!(change(&pool, id, &off, 2).await??, Saved::Changed);
    assert_eq!(change(&pool, extra, &on, 1).await??, Saved::Changed);
    assert_eq!(store::mailboxes::enabled(&pool).await?.len(), 50);
    Ok(())
}

/// P2-T38b : dernier email reçu et dernière réponse partie, boîte par boîte ; ni un accusé, ni une réponse encore en file.
#[tokio::test]
async fn ac_p2_t38_last_received_and_sent_per_mailbox() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let one = add(&pool, "a@example.org", &typed("example.org", "mailbox-a")).await??;
    let two = add(&pool, "b@example.org", &typed("example.org", "mailbox-b")).await??;
    let none = Activity { received: None, sent: None };
    assert_eq!(mailbox_setup::activity(&pool).await?, [(one, none), (two, none)]);
    sqlx::raw_sql(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         SELECT id, 'inbox', 1, n, 'stored', sha256(n::text::bytea), 1, to_timestamp(n) FROM mailboxes, generate_series(10, 11) n
         WHERE address = 'a@example.org';
         WITH who AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
         asked AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
                   SELECT who.id, b.id, 'email', 'Test', 'open', now() FROM who, mailboxes b WHERE b.address = 'b@example.org' RETURNING id),
         said AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                  SELECT asked.id, 'public_reply', '00000000-0000-0000-0000-0000000000a1', 'Salam', 'sent' FROM asked, generate_series(1, 3)
                  RETURNING id, conversation_id),
         line AS (SELECT *, row_number() OVER () AS n FROM said)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id)
         SELECT (CASE n WHEN 3 THEN 'sent_copy' ELSE 'send_email' END)::outbox_kind, CASE n WHEN 3 THEN 'sent_copy:' ELSE 'send_email:' END || id,
                jsonb_build_object('message_id', id, 'conversation_id', conversation_id), id FROM line",
    )
    .execute(&pool)
    .await?;
    // Le départ, écrit par l'application sous son rôle : la base note alors la date de la boîte (P2-T56e).
    let mut app = pool.acquire().await?.detach();
    sqlx::query("SET ROLE app_rw").execute(&mut app).await?;
    let send = async |app: &mut PgConnection, secs: i32, kind: &str| {
        sqlx::query(
            "UPDATE outbox SET sent_at = to_timestamp($1) WHERE id = (SELECT id FROM outbox WHERE kind::text = $2 AND sent_at IS NULL
                                                                     ORDER BY id LIMIT 1)",
        )
        .bind(f64::from(secs))
        .bind(kind)
        .execute(app)
        .await
        .map(|done| done.rows_affected())
    };
    assert_eq!(send(&mut app, 20, "send_email").await?, 1);
    assert_eq!(send(&mut app, 30, "sent_copy").await?, 1);
    let at = |secs: i64| Timestamp::from_unix_micros(secs * 1_000_000).ok();
    let want = [(one, Activity { received: at(11), sent: None }), (two, Activity { received: None, sent: at(20) })];
    assert_eq!(mailbox_setup::activity(&pool).await?, want);
    // Deux départs enregistrés dans le désordre : la date ne recule pas.
    assert_eq!(send(&mut app, 15, "send_email").await?, 1);
    assert_eq!(mailbox_setup::activity(&pool).await?, want);
    Ok(())
}
