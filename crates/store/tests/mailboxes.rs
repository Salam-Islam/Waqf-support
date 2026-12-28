//! P1-T1 : table `mailboxes` resserrée par la migration 0012.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::mailbox::SecretName;

const INSERT: &str =
    "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
    VALUES ($1, 'example.org', 'imap.example.org', 993, 'smtp.example.org', 465, $2)";

/// Le nom de secret accepté en SQL est exactement celui qu'accepte `SecretName` : ni traversée, ni divergence.
#[tokio::test]
async fn ac_p1_t1_secret_name_matches_database() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let long = "a".repeat(64);
    let too_long = "a".repeat(65);
    let names = [
        ".",
        "..",
        "../x",
        ".hidden",
        "a/b",
        "",
        "A",
        "a b",
        "é",
        "a\n",
        &too_long, // refusés
        "a",
        "support.imap",
        "imap_pass-2",
        "a..b",
        "-a",
        "_",
        "9",
        &long, // acceptés
    ];
    for (n, name) in names.iter().enumerate() {
        let address = format!("box{n}@example.org");
        let result = sqlx::query(INSERT).bind(&address).bind(*name).execute(&pool).await;
        let accepted_by_sql = sqlstate(result)?.is_none();
        assert_eq!(accepted_by_sql, SecretName::parse(name).is_ok(), "{name:?}");
    }
    Ok(())
}

/// Dossier « Envoyés » (0018) : nom borné et sans caractère de contrôle comme `junk_folder` ; absent par défaut
/// (contrôle impossible). Depuis 0020, seul le propriétaire du schéma le règle (voir le test des droits).
#[tokio::test]
async fn ac_p1_t9c_sent_folder_checks() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(INSERT).bind("support@example.org").bind("mailbox-support.imap").execute(&pool).await?;
    let default: Option<String> = sqlx::query_scalar("SELECT sent_folder FROM mailboxes").fetch_one(&pool).await?;
    assert_eq!(default, None);
    let set = "UPDATE mailboxes SET sent_folder = $1";
    let check = Some(CHECK_VIOLATION.to_string());
    for (name, accepted) in [
        ("Sent", true),
        ("INBOX.Sent Items", true),
        ("", false),
        ("Sent\r\nA1 DELETE", false),
        (&"x".repeat(255), true),
        (&"x".repeat(256), false),
    ] {
        let result = sqlx::query(set).bind(name).execute(&pool).await;
        assert_eq!(sqlstate(result)?, if accepted { None } else { check.clone() }, "{name:?}");
    }
    Ok(())
}

/// Audit du 7 déc. (S3) : l'application web ne peut ni créer une boîte ni changer où elle se connecte, avec quel
/// secret, ni à qui elle fait confiance pour l'authentification : sinon un web compromis redirige le mot de passe
/// de la boîte vers son serveur. Elle n'écrit que les curseurs de relève.
#[tokio::test]
async fn ac_p1_t1_mailbox_config_not_writable_by_app_rw() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(INSERT).bind("support@example.org").bind("mailbox-support.imap").execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
    let forbidden: [&'static str; 11] = [
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref) VALUES ('b@example.org', 'example.org', 'evil.example.net', 993, 'evil.example.net', 465, 'mailbox-support.imap')",
        "UPDATE mailboxes SET imap_host = 'evil.example.net'",
        "UPDATE mailboxes SET smtp_host = 'evil.example.net'",
        "UPDATE mailboxes SET imap_port = 143",
        "UPDATE mailboxes SET secret_ref = 'mailbox-other'",
        "UPDATE mailboxes SET authserv_id = 'mx.example.net'",
        "UPDATE mailboxes SET sent_folder = 'Sent'",
        "UPDATE mailboxes SET enabled = false",
        "UPDATE mailboxes SET reply_domain = 'example.net'",
        "UPDATE mailboxes SET imap_auth = 'xoauth2'",
        "UPDATE mailboxes SET sent_copy = 'append'",
    ];
    for sql in forbidden {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "{sql}");
    }
    let cursors = "UPDATE mailboxes SET uid_validity = 1, last_uid = 0, junk_uid_validity = 1, junk_last_uid = 0";
    assert_eq!(as_role(&mut conn, "app_rw", cursors).await?, None);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t1_mailbox_cursor_checks() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(INSERT).bind("support@example.org").bind("mailbox-support.imap").execute(&pool).await?;
    let check = Some(CHECK_VIOLATION.to_string());
    // (requête, accepté ?)
    let cases: [(&str, bool); 14] = [
        ("UPDATE mailboxes SET uid_validity = 1, last_uid = 0", true),
        ("UPDATE mailboxes SET uid_validity = 4294967295, last_uid = 4294967295", true),
        ("UPDATE mailboxes SET uid_validity = 0, last_uid = 0", false),
        ("UPDATE mailboxes SET uid_validity = 4294967296, last_uid = 1", false),
        ("UPDATE mailboxes SET uid_validity = 1, last_uid = -1", false),
        ("UPDATE mailboxes SET uid_validity = 1, last_uid = NULL", false),
        ("UPDATE mailboxes SET uid_validity = NULL, last_uid = 5", false),
        ("UPDATE mailboxes SET junk_uid_validity = 7, junk_last_uid = 3", true),
        ("UPDATE mailboxes SET junk_uid_validity = 7, junk_last_uid = NULL", false),
        ("UPDATE mailboxes SET junk_folder = 'INBOX.Spam'", true),
        ("UPDATE mailboxes SET junk_folder = ''", false),
        ("UPDATE mailboxes SET junk_folder = E'Spam\\r\\nA1 DELETE'", false),
        ("UPDATE mailboxes SET imap_auth = 'xoauth2'", true),
        ("UPDATE mailboxes SET imap_auth = 'plain'", false),
    ];
    for (sql, accepted) in cases {
        let expected = if accepted { None } else { check.clone() };
        assert_eq!(sqlstate(sqlx::query(sql).execute(&pool).await)?, expected, "{sql}");
    }
    let set_junk = "UPDATE mailboxes SET junk_folder = $1";
    assert_eq!(sqlstate(sqlx::query(set_junk).bind("x".repeat(255)).execute(&pool).await)?, None);
    assert_eq!(sqlstate(sqlx::query(set_junk).bind("x".repeat(256)).execute(&pool).await)?, check);
    Ok(())
}

/// `app_rw` avance les curseurs de relève et lit les boîtes, rien d'autre (0020) : ni création, ni réglage, ni
/// identifiant, ni adresse, ni suppression.
#[tokio::test]
async fn ac_p1_t1_mailbox_app_rw_privileges() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    sqlx::query(INSERT).bind("support@example.org").bind("mailbox-support.imap").execute(&pool).await?;
    let allowed = [
        "UPDATE mailboxes SET uid_validity = 1, last_uid = 10, junk_uid_validity = 2, junk_last_uid = 0",
        "SELECT * FROM mailboxes",
    ];
    for sql in allowed {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, None, "app_rw : {sql}");
    }
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
    for sql in [
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('c@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-c')",
        "UPDATE mailboxes SET enabled = false, junk_folder = 'Junk', secret_ref = 'mailbox-support.imap2'",
        "UPDATE mailboxes SET address = 'other@example.org'",
        "UPDATE mailboxes SET id = uuidv7()",
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, last_uid, uid_validity)
         VALUES ('b@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-b', 5, 1)",
        "DELETE FROM mailboxes",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "app_rw : {sql}");
    }
    Ok(())
}

/// P1-T2 : seules les boîtes activées sont relevées, lues en types du domaine.
#[tokio::test]
async fn ac_p1_t2_enabled_mailboxes_typed() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    for (address, secret, enabled) in [
        ("on@example.org", "mailbox-on.imap", true),
        ("off@example.org", "mailbox-off", false),
        ("j@example.org", "mailbox-j", true),
    ] {
        sqlx::query("INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled) VALUES ($1, 'example.org', 'imap', 993, 'smtp', 465, $2, $3)")
            .bind(address).bind(secret).bind(enabled).execute(&pool).await?;
    }
    sqlx::query("UPDATE mailboxes SET junk_folder = 'INBOX.Spam' WHERE address = 'j@example.org'")
        .execute(&pool)
        .await?;
    let mut found: Vec<(String, Option<String>)> = store::mailboxes::enabled(&pool)
        .await?
        .into_iter()
        .map(|m| (m.secret_ref.as_str().to_owned(), m.junk_folder))
        .collect();
    found.sort();
    assert_eq!(found, [("mailbox-j".to_owned(), Some("INBOX.Spam".to_owned())), ("mailbox-on.imap".to_owned(), None)]);
    Ok(())
}

/// P1-T3a : le serveur de confiance d'une boîte a la forme d'`AuthservId` en base, et `enabled` le rend typé.
#[tokio::test]
async fn ac_p1_t3_mailbox_authserv_id_checked() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(INSERT).bind("support@example.org").bind("mailbox-support").execute(&pool).await?;
    let set = "UPDATE mailboxes SET authserv_id = $1";
    for (value, accepted) in
        [("mx.example.org", true), ("MX-1.Example.org", true), ("", false), ("mx example", false), ("mx;x", false)]
    {
        let state = sqlstate(sqlx::query(set).bind(value).execute(&pool).await)?;
        assert_eq!(state.is_none(), accepted, "{value:?}");
        assert_eq!(domain::auth::AuthservId::parse(value).is_ok(), accepted, "{value:?}");
    }
    assert_eq!(
        sqlstate(sqlx::query(set).bind("a".repeat(256)).execute(&pool).await)?,
        Some(CHECK_VIOLATION.to_string())
    );
    let found = store::mailboxes::enabled(&pool).await?;
    let ids: Vec<Option<&str>> =
        found.iter().map(|m| m.authserv_id.as_ref().map(domain::auth::AuthservId::as_str)).collect();
    assert_eq!(ids, [Some("mx-1.example.org")]);
    Ok(())
}

/// P2-T38a : identifiant et secret d'envoi, les deux ou aucun (un identifiant seul enverrait au fournisseur d'envoi le mot
/// de passe de la réception) ; formes tenues par la base ; jamais écrits par l'application.
#[tokio::test]
async fn ac_p2_t38_send_login_is_whole_or_absent() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(INSERT).bind("support@example.org").bind("mailbox-support").execute(&pool).await?;
    let absent: bool = sqlx::query_scalar("SELECT smtp_user IS NULL AND smtp_secret_ref IS NULL FROM mailboxes")
        .fetch_one(&pool)
        .await?;
    assert!(absent, "rien ne change pour une boîte existante");
    let (longest, too_long) = ("x".repeat(255), "x".repeat(256));
    let cases = [
        (Some("compte@smtp.example.net"), Some("mailbox-send"), true),
        (Some("apikey"), Some("mailbox-send"), true),
        (Some(longest.as_str()), Some("mailbox-send"), true),
        (None, None, true),
        (Some("apikey"), None, false),
        (None, Some("mailbox-send"), false),
        (Some("apikey"), Some("mailbox-support"), false), // le secret de la réception
        (Some(too_long.as_str()), Some("mailbox-send"), false),
        (Some(""), Some("mailbox-send"), false),
        (Some("a b"), Some("mailbox-send"), false),
        (Some("a\r\nQUIT"), Some("mailbox-send"), false),
        (Some("a\n"), Some("mailbox-send"), false),
        (Some("é"), Some("mailbox-send"), false),
        (Some("apikey"), Some("db_password"), false),
        (Some("apikey"), Some("mailbox-../x"), false),
        (Some("apikey"), Some("mailbox-"), false),
    ];
    for (user, secret, accepted) in cases {
        let set = sqlx::query("UPDATE mailboxes SET smtp_user = $1, smtp_secret_ref = $2").bind(user).bind(secret);
        let expected = if accepted { None } else { Some(CHECK_VIOLATION.to_string()) };
        assert_eq!(sqlstate(set.execute(&pool).await)?, expected, "{user:?} {secret:?}");
    }
    let mut conn = pool.acquire().await?;
    for sql in ["UPDATE mailboxes SET smtp_user = 'voleur'", "UPDATE mailboxes SET smtp_secret_ref = 'mailbox-support'"]
    {
        let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "{sql}");
    }
    Ok(())
}

/// P2-T38a : la relève garde son identifiant et son secret ; celui de l'envoi est rendu à part, pour le contrôle du
/// démarrage.
#[tokio::test]
async fn ac_p2_t38_reception_keeps_its_own_login() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(INSERT).bind("support@example.org").bind("mailbox-support").execute(&pool).await?;
    let read = async || -> Result<_, Box<dyn std::error::Error>> {
        let [found] = store::mailboxes::enabled(&pool).await?.try_into().map_err(|_| "une boîte attendue")?;
        Ok((found.login, found.secret_ref, found.send_secret))
    };
    let (login, reception) = ("support@example.org".to_owned(), SecretName::parse("mailbox-support")?);
    assert_eq!(read().await?, (login.clone(), reception.clone(), None));
    sqlx::query("UPDATE mailboxes SET smtp_user = 'apikey', smtp_secret_ref = 'mailbox-send'").execute(&pool).await?;
    assert_eq!(read().await?, (login, reception, Some(SecretName::parse("mailbox-send")?)));
    Ok(())
}
