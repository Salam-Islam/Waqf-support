//! P1-T12b : bibliothèque de réponses, révisions immuables par langue (BOT §5, contrat de PLAN P1-T12).

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::authz::{CanEditKb, CanReply, can_edit_kb, can_reply};
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::role::Role;
use domain::{AgentId, Locale, ResponseId, Timestamp, limits};
use sqlx::PgPool;
use store::responses::{self, Editor, ResponsesError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000b";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000c";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

async fn insert_agent(pool: &PgPool, id: &str, role: &str) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role)")
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    Ok(())
}

async fn kb(pool: &PgPool) -> R<CanEditKb> {
    insert_agent(pool, KB, "kb_editor").await?;
    Ok(can_edit_kb(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?)
}

async fn agent(pool: &PgPool, id: &str) -> R<CanReply> {
    insert_agent(pool, id, "agent").await?;
    Ok(can_reply(&testkit::active_principal(AgentId::parse(id)?, Role::Agent)?)?)
}

fn allowed() -> AllowedLinks {
    AllowedLinks::parse(&["example.org/aide"]).unwrap_or_default()
}

fn translation(common: &str, email: Option<&str>) -> R<Translation> {
    let common = ResponseText::parse(common, TextKind::Common, &allowed())?;
    let email = email.map(|e| ResponseText::parse(e, TextKind::Email, &allowed())).transpose()?;
    Ok(Translation::new(common, email)?)
}

fn title() -> R<ResponseTitle> {
    Ok(ResponseTitle::parse("Changer l'heure de la prière")?)
}

fn locale(code: &str) -> R<Locale> {
    Ok(Locale::parse(code)?)
}

async fn create(pool: &PgPool, editor: Editor<'_>, scope: ResponseScope, official: bool) -> R<ResponseId> {
    let mut conn = pool.acquire().await?;
    let fr = translation("Voir [l'aide](https://example.org/aide/heure).", Some("Bonjour {{contact.prenom}},"))?;
    Ok(responses::create(&mut conn, editor, &title()?, scope, official, &fr, now()?).await?)
}

#[sqlx::test]
async fn ac_p1_t12_create_and_read(pool: PgPool) -> R {
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, true).await?;
    let mut conn = pool.acquire().await?;
    let response = responses::get(&mut conn, id).await?;
    assert_eq!(response.title, title()?);
    assert_eq!((response.scope, response.official, response.archived), (ResponseScope::Public, true, false));
    assert_eq!(response.owner, AgentId::parse(KB)?);
    let [fr] = response.revisions.as_slice() else { return Err("une seule langue attendue".into()) };
    assert_eq!((fr.lang, fr.revision, fr.source_fr_revision), (locale("fr")?, 1, None));
    assert_eq!(fr.translation.common().authored(), "Voir [l'aide](https://example.org/aide/heure).");
    assert_eq!(fr.translation.email().map(ResponseText::authored).as_deref(), Some("Bonjour {{contact.prenom}},"));
    let (host, path): (String, String) = sqlx::query_as(
        "SELECT body_links->0->>'host', body_links->0->>'path' FROM response_revisions WHERE response_id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!((host.as_str(), path.as_str()), ("example.org", "/aide/heure"));
    let (action, target): (String, Option<String>) =
        sqlx::query_as("SELECT action, target FROM audit.audit_log ORDER BY seq DESC LIMIT 1").fetch_one(&pool).await?;
    assert_eq!((action.as_str(), target), ("response.created", Some(format!("response:{}", id.as_uuid()))));
    Ok(())
}

#[sqlx::test]
async fn ac_p1_t12_public_requires_kb_editor(pool: PgPool) -> R {
    let agent = agent(&pool, AGENT).await?;
    // Un agent ne crée ni réponse publique ni procédure officielle ; sa réponse réservée aux agents est à lui.
    assert!(create(&pool, Editor::Agent(&agent), ResponseScope::Public, false).await.is_err());
    assert!(create(&pool, Editor::Agent(&agent), ResponseScope::Agents, true).await.is_err());
    let own = create(&pool, Editor::Agent(&agent), ResponseScope::Agents, false).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(responses::get(&mut conn, own).await?.owner, AgentId::parse(AGENT)?);
    assert_eq!(responses::get(&mut conn, ResponseId::parse(OTHER)?).await, Err(ResponsesError::UnknownResponse));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM responses").fetch_one(&pool).await?;
    assert_eq!(count, 1);
    Ok(())
}

#[sqlx::test]
async fn ac_p1_t12_revisions_immutable(pool: PgPool) -> R {
    let kb = kb(&pool).await?;
    create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    let mut conn = pool.acquire().await?;
    for sql in [
        "UPDATE response_revisions SET body = 'autre'",
        "DELETE FROM response_revisions",
        "DELETE FROM responses",
        "UPDATE responses SET created_at = now()",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, Some(INSUFFICIENT_PRIVILEGE.to_string()), "{sql}");
    }
    // Filets de la base : forme des liens et lien entre traduction et révision française.
    let insert = "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, source_fr_revision, author_id, created_at)
                  SELECT id, $1, 9, 'x', $2::jsonb, $3, owner_id, now() FROM responses";
    let cases = [
        ("fr", "{}", None, CHECK_VIOLATION),
        ("fr", "[1,2,3,4]", None, CHECK_VIOLATION),
        ("ar", "[]", None, CHECK_VIOLATION),
        ("fr", "[]", Some(1), CHECK_VIOLATION),
        ("ar", "[]", Some(7), "23503"),
    ];
    for (lang, links, source, code) in cases {
        let result = sqlx::query(insert).bind(lang).bind(links).bind(source).execute(&pool).await;
        assert_eq!(sqlstate(result)?.as_deref(), Some(code), "{lang} {links} {source:?}");
    }
    Ok(())
}

/// Relecture de T12b1 : une ligne écrite à la main en base, mal formée, est illisible (`Corrupt`), jamais corrigée.
#[sqlx::test]
async fn ac_p1_t12_corrupt_rows_rejected_on_read(pool: PgPool) -> R {
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    let mut conn = pool.acquire().await?;
    for links in [
        "[1]",
        r#"[{"host":"example.org"}]"#,
        r#"[{"host":"example.org","path":"/aide","x":"y"}]"#,
        r#"[{"host":1,"path":"/a"}]"#,
    ] {
        let result =
            sqlx::query("UPDATE response_revisions SET body_links = $1::jsonb").bind(links).execute(&pool).await;
        assert_eq!(sqlstate(result)?.as_deref(), Some(CHECK_VIOLATION), "{links}");
    }
    for title in ["\u{a0}Titre\u{a0}", "a\u{202e}b"] {
        sqlx::query("UPDATE responses SET title = $1").bind(title).execute(&pool).await?;
        assert_eq!(responses::get(&mut conn, id).await, Err(ResponsesError::Corrupt), "{title:?}");
    }
    sqlx::query("UPDATE responses SET title = 'Titre'").execute(&pool).await?;
    sqlx::query("UPDATE response_revisions SET body = 'Voir [a](lien:2)'").execute(&pool).await?;
    assert_eq!(responses::get(&mut conn, id).await, Err(ResponsesError::Corrupt));
    Ok(())
}

/// Lecture bornée : `RESPONSE_LANGUAGES_MAX` langues se lisent, une de plus rend la réponse illisible.
#[sqlx::test]
async fn ac_p1_t12_languages_bounded_on_read(pool: PgPool) -> R {
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    let mut conn = pool.acquire().await?;
    let insert =
        "INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
                  SELECT id, $1, 1, 'Texte', 1, owner_id, now() FROM responses";
    let codes: Vec<String> = ('a'..='z').flat_map(|a| ['x', 'y'].map(|b| format!("{a}{b}"))).take(31).collect();
    for code in codes.iter().take(limits::RESPONSE_LANGUAGES_MAX - 1) {
        sqlx::query(insert).bind(code).execute(&pool).await?;
    }
    let read = responses::get(&mut conn, id).await?;
    assert_eq!(read.revisions.len(), limits::RESPONSE_LANGUAGES_MAX);
    let extra = codes.get(limits::RESPONSE_LANGUAGES_MAX - 1).ok_or("code")?;
    sqlx::query(insert).bind(extra).execute(&pool).await?;
    assert_eq!(responses::get(&mut conn, id).await, Err(ResponsesError::Corrupt));
    Ok(())
}
