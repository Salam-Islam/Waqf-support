//! P2-T38c : boîtes mail ajoutées et changées à l'écran par un propriétaire, avec sa clé (migration 0193). Données inventées.

use domain::authz::can_change_sensitive_settings;
use domain::ids::MailboxId;
use domain::mailbox_setup::{MailboxSettings, Typed};
use domain::{AgentId, EmailAddress, Role, Timestamp};
use sqlx::{PgConnection, PgPool};
use store::bot_rules::RulesError;
use store::mailbox_setup::{self, Mailbox, SetupError};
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
    Ok(mailbox_setup::add(&mut conn, &cap, reauth, (&address, &new), now).await)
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
    Ok(mailbox_setup::change(&mut conn, &cap, reauth, (id, &read(new)?), seen, now).await)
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
    let expected =
        Mailbox { id, address: "support@aide.example.org".into(), settings: first.clone(), held: false, version: 1 };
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
