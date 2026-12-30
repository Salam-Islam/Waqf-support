//! P2-T37c : liens permis dans les réponses et le bot, réglés par le propriétaire (migration 0189).

use domain::authz::can_change_sensitive_settings;
use domain::response::AllowedLinks;
use domain::{AgentId, Role, Timestamp};
use sqlx::PgPool;
use store::bot::BotStoreError;
use store::bot_rules::RulesError;
use store::links;
use store::service_settings::{Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const NOW: i64 = 1_800_000_000_000_001;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];

fn list(entries: &[&str]) -> R<AllowedLinks> {
    Ok(AllowedLinks::parse(entries)?)
}

async fn accounts(pool: &PgPool) -> R {
    for (id, role) in [
        (OWNER, "owner"),
        ("00000000-0000-0000-0000-0000000000a2", "admin"),
        ("00000000-0000-0000-0000-0000000000a3", "agent"),
    ] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Le propriétaire signe pour `purpose`, puis demande `new` sous le rôle SQL de l'application.
async fn save(pool: &PgPool, purpose: ReauthPurpose, new: &AllowedLinks, seen: i64) -> R<Result<Saved, RulesError>> {
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    testkit::bot::signed(pool, OWNER, session.as_bytes(), ReauthTokenHash::of(&TOKEN, purpose).as_bytes(), NOW).await?;
    let cap = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let reauth = SettingsReauth { session: &session, token: &token };
    let server = list(&["serveur.example.org/aide"])?;
    let done = links::save(&mut conn, &cap, reauth, (&server, new), seen, Timestamp::from_unix_micros(NOW)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn stored(pool: &PgPool) -> R<(AllowedLinks, i64)> {
    Ok(links::stored(&mut *pool.acquire().await?, &list(&["serveur.example.org/aide"])?).await?)
}

/// Lignes du journal, et nombre d'annonces mises en file.
async fn traces(pool: &PgPool) -> R<(Vec<serde_json::Value>, i64)> {
    let lines = "SELECT details FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq";
    let told =
        "SELECT count(*) FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = 'allowed_links_changed'";
    Ok((sqlx::query_scalar(lines).fetch_all(pool).await?, sqlx::query_scalar(told).fetch_one(pool).await?))
}

/// La liste du serveur vaut jusqu'au premier enregistrement ; ensuite, celle de l'écran, même vide. Chaque changement laisse
/// une ligne au journal, sans les adresses, et un email à chaque administrateur et propriétaire.
#[tokio::test]
async fn ac_p2_t37_links_follow_the_server_until_first_save() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let settings = ReauthPurpose::SensitiveSettings;
    let server = list(&["serveur.example.org/aide"])?;
    assert_eq!(stored(&pool).await?, (server.clone(), 0));
    assert_eq!(save(&pool, settings, &server, 0).await??, Saved::Changed, "la même liste s'enregistre une fois");
    assert_eq!(save(&pool, settings, &server, 1).await??, Saved::Unchanged);
    let new = list(&["serveur.example.org/aide", "videos.example.net/a/b", "www.example.org/"])?;
    assert_eq!(save(&pool, settings, &new, 1).await??, Saved::Changed);
    assert_eq!(stored(&pool).await?, (new, 2));
    assert_eq!(save(&pool, settings, &AllowedLinks::default(), 2).await??, Saved::Changed);
    assert_eq!(stored(&pool).await?, (AllowedLinks::default(), 3), "vide : aucun lien, pas la liste du serveur");
    let line = |added, removed| serde_json::json!({"setting": "allowed_links", "links_added": added, "links_removed": removed});
    assert_eq!(traces(&pool).await?, (vec![line(0, 0), line(2, 0), line(0, 3)], 6));
    Ok(())
}

/// Page périmée, signature d'un autre geste, propriétaire retiré, compte bloqué quand le délai de sécurité est coché : rien
/// n'est écrit.
#[tokio::test]
async fn ac_p2_t37_links_refused_without_the_owner_and_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let (settings, new) = (ReauthPurpose::SensitiveSettings, list(&["www.example.org/"])?);
    assert!(matches!(save(&pool, settings, &new, 1).await?, Err(RulesError::Stale)));
    assert!(matches!(save(&pool, ReauthPurpose::ManageTeam, &new, 0).await?, Err(RulesError::Reauth)));
    let changed = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    sqlx::query(changed).bind(NOW).execute(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    assert!(matches!(save(&pool, settings, &new, 0).await?, Err(RulesError::Locked)));
    sqlx::query("UPDATE service_settings SET bot_lockout_on = false").execute(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'admin' WHERE role = 'owner'").execute(&pool).await?;
    assert!(matches!(save(&pool, settings, &new, 0).await?, Err(RulesError::Reauth)));
    assert_eq!((stored(&pool).await?.1, traces(&pool).await?), (0, (vec![], 0)));
    sqlx::query("UPDATE agents SET role = 'owner' WHERE id = $1::uuid").bind(OWNER).execute(&pool).await?;
    assert_eq!(save(&pool, settings, &new, 0).await??, Saved::Changed, "délai décoché : aucune attente");
    Ok(())
}

/// La base refuse une liste mal formée ; une valeur que le domaine ne lit pas arrête le geste, elle n'ouvre rien.
#[tokio::test]
async fn ac_p2_t37_links_kept_by_the_database() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let set = async |version: i64, value: Option<Vec<Option<String>>>| {
        let sql = "UPDATE service_settings SET links_version = $1, allowed_links = $2";
        sqlx::query(sql).bind(version).bind(value).execute(&pool).await
    };
    let one = |entry: &str| Some(vec![Some(entry.to_owned())]);
    let many = Some((0..51).map(|i| Some(format!("s{i}.example.org/"))).collect());
    for (version, bad) in [
        (0, one("example.org/")),
        (1, None),
        (1, one("example.org")),
        (1, one("example.org/a example.net/b")),
        (1, one("example.org/?a")),
        (1, one("https://example.org/")),
        (1, Some(vec![None])),
        (1, many),
    ] {
        let refused = set(version, bad.clone()).await.err().ok_or("accepté")?;
        let check = refused.as_database_error().is_some_and(sqlx::error::DatabaseError::is_check_violation);
        assert!(check, "{version} {bad:?} : {refused}");
    }
    set(1, one("example.org/../a")).await?;
    let read = links::in_force(&mut *pool.acquire().await?, &AllowedLinks::default()).await;
    assert_eq!(read, Err(BotStoreError::Corrupt));
    Ok(())
}

/// Les réponses types à corriger : dernière révision de chaque langue, texte et email, sans les archivées.
#[tokio::test]
async fn ac_p2_t37_links_count_the_answers_left_outside() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let (inside, outside) =
        (r#"[{"host":"www.example.org","path":"/aide/x"}]"#, r#"[{"host":"www.example.org","path":"/aider"}]"#);
    // Identifiant, archivée, puis (langue, révision, liens du texte, liens de l'email).
    type Written<'a> = (&'a str, i32, &'a str, Option<&'a str>);
    let all: [(u8, bool, &[Written<'_>]); 6] = [
        (1, false, &[("fr", 1, inside, None)]),
        (2, false, &[("fr", 1, outside, None), ("fr", 2, inside, None)]),
        (3, false, &[("fr", 1, inside, None), ("fr", 2, outside, None), ("ar", 1, outside, None)]),
        (4, false, &[("fr", 1, inside, Some(outside))]),
        (5, true, &[("fr", 1, outside, None)]),
        (6, false, &[("fr", 1, "[]", None)]),
    ];
    for (n, archived, written) in all {
        let id = format!("00000000-0000-7000-8000-0000000000c{n}");
        sqlx::query(
            "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at, archived_at)
             VALUES ($1::uuid, 'R', 'public', $2::uuid, now(), now(), CASE WHEN $3 THEN now() END)",
        )
        .bind(&id)
        .bind(OWNER)
        .bind(archived)
        .execute(&pool)
        .await?;
        for (lang, revision, body, email) in written {
            sqlx::query(
                "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, email_body, email_links,
                   source_fr_revision, author_id, created_at)
                 VALUES ($1::uuid, $2, $3, 'Voir.', $4::jsonb, CASE WHEN $5::text IS NOT NULL THEN 'Voir.' END, $5::jsonb,
                   CASE WHEN $2 <> 'fr' THEN 1 END, $6::uuid, now())",
            )
            .bind(&id)
            .bind(lang)
            .bind(revision)
            .bind(body)
            .bind(email)
            .bind(OWNER)
            .execute(&pool)
            .await?;
        }
    }
    let mut conn = pool.acquire().await?;
    for (links, count) in
        [(list(&["www.example.org/aide"])?, 2), (list(&["www.example.org/"])?, 0), (AllowedLinks::default(), 4)]
    {
        assert_eq!(links::responses_outside(&mut conn, &links).await?, count, "{links:?}");
    }
    Ok(())
}
