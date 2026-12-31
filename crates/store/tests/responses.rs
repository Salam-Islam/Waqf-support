//! P1-T12b : bibliothèque de réponses, révisions immuables par langue (BOT §5, contrat de PLAN P1-T12).

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::authz::{CanEditSharedResponses, CanReply, can_edit_shared_responses, can_reply};
use domain::pause::Pause;
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::response_actions::MacroActions;
use domain::rights::{Extra, Extras};
use domain::role::Role;
use domain::{AgentId, Locale, ResponseId, Timestamp, limits};
use sqlx::PgPool;
use store::responses::{self, Change, Editor, NewOrigin, NewResponse, ResponseState, ResponsesError, Revise};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000b";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000c";
const KB_UNKNOWN: &str = "0190a8f0-0000-7000-8000-00000000000d";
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

/// Un agent à qui « macros partagées » (D5) est donné : il gère les réponses publiques (P5-T14c2a).
async fn kb(pool: &PgPool) -> R<CanEditSharedResponses> {
    insert_agent(pool, KB, "agent").await?;
    let extras = Extras::from_list(&[Extra::SharedMacros]);
    Ok(can_edit_shared_responses(&testkit::active_principal_with(AgentId::parse(KB)?, Role::Agent, extras)?)?)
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
    let new = NewResponse { title: title()?, scope, official, origin: locale("fr")?, original: fr };
    Ok(responses::create(&mut conn, editor, &new, now()?).await?)
}

#[tokio::test]
async fn ac_p1_t12_create_and_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, true).await?;
    let mut conn = pool.acquire().await?;
    let response = responses::get(&mut conn, id).await?;
    assert_eq!(response.title, title()?);
    assert_eq!(
        (response.scope, response.official, response.state),
        (ResponseScope::Public, true, ResponseState::Active)
    );
    assert_eq!(response.owner, AgentId::parse(KB)?);
    let [fr] = response.revisions.as_slice() else { return Err("une seule langue attendue".into()) };
    assert_eq!((fr.lang, fr.revision, fr.source), (locale("fr")?, 1, None));
    assert_eq!(response.source_lang, locale("fr")?, "langue d'origine par défaut");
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

#[tokio::test]
async fn ac_p1_t12_public_requires_kb_editor() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let agent = agent(&pool, AGENT).await?;
    // Un agent ne crée ni réponse publique ni procédure officielle ; sa réponse réservée aux agents est à lui.
    for (scope, official) in [(ResponseScope::Public, false), (ResponseScope::Agents, true)] {
        let refused = create(&pool, Editor::Agent(&agent), scope, official).await.err();
        let cause = refused.as_ref().and_then(|e| e.downcast_ref::<ResponsesError>());
        assert_eq!(cause, Some(&ResponsesError::Denied), "{scope:?} {refused:?}");
    }
    let own = create(&pool, Editor::Agent(&agent), ResponseScope::Agents, false).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(responses::get(&mut conn, own).await?.owner, AgentId::parse(AGENT)?);
    assert_eq!(responses::get(&mut conn, ResponseId::parse(OTHER)?).await, Err(ResponsesError::UnknownResponse));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM responses").fetch_one(&pool).await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_revisions_immutable() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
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
    // Filets de la base : forme des liens et lien entre traduction et révision de l'original (langue et numéro
    // ensemble, jamais sa propre langue, révision existante, une seule forme à la fois ; ADR 0022).
    let insert = "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, source_fr_revision,
                                                  origin_lang, origin_revision, author_id, created_at)
                  SELECT id, $1, 9, 'x', $2::jsonb, $3, $4, $5, owner_id, now() FROM responses";
    let cases = [
        ("fr", "{}", None, None, None, CHECK_VIOLATION),
        ("fr", "[1,2,3,4]", None, None, None, CHECK_VIOLATION),
        ("fr", "[]", Some(1), None, None, CHECK_VIOLATION),
        ("ar", "[]", None, Some("fr"), None, CHECK_VIOLATION),
        ("ar", "[]", None, None, Some(1), CHECK_VIOLATION),
        ("fr", "[]", None, Some("fr"), Some(1), CHECK_VIOLATION),
        ("ar", "[]", Some(1), Some("fr"), Some(1), CHECK_VIOLATION),
        ("ar", "[]", Some(7), None, None, "23503"),
        ("ar", "[]", None, Some("fr"), Some(7), "23503"),
        ("ar", "[]", None, Some("en"), Some(1), "23503"),
    ];
    for (lang, links, fr, origin_lang, origin, code) in cases {
        let query = sqlx::query(insert).bind(lang).bind(links).bind(fr).bind(origin_lang).bind(origin);
        let result = query.execute(&pool).await;
        assert_eq!(sqlstate(result)?.as_deref(), Some(code), "{lang} {links} {fr:?} {origin_lang:?} {origin:?}");
    }
    Ok(())
}

/// Relecture de T12b1 : une ligne écrite à la main en base, mal formée, est illisible (`Corrupt`), jamais corrigée.
#[tokio::test]
async fn ac_p1_t12_corrupt_rows_rejected_on_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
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

/// Dix liens au texte commun et trois au texte d'email se gardent et se relisent ; un de plus, écrit à la main, est refusé
/// par la base.
#[tokio::test]
async fn ac_p5_t9_ten_links_kept() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let link = "[aide](https://example.org/aide) ";
    let original = translation(&link.repeat(10), Some(&link.repeat(3)))?;
    let scope = ResponseScope::Public;
    let new = NewResponse { title: title()?, scope, official: false, origin: locale("fr")?, original };
    let mut conn = pool.acquire().await?;
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    let read = responses::get(&mut conn, id).await?;
    let [fr] = read.revisions.as_slice() else { return Err("une seule langue attendue".into()) };
    let counts = (fr.translation.common().links().len(), fr.translation.email().map(|email| email.links().len()));
    assert_eq!(counts, (10, Some(3)));
    for (column, most) in [("body_links", 10), ("email_links", 3)] {
        for (count, refused) in [(most, None), (most + 1, Some(CHECK_VIOLATION))] {
            let links = format!("[{}]", vec![r#"{"host":"example.org","path":"/aide"}"#; count].join(","));
            let sql = if column == "body_links" {
                "UPDATE response_revisions SET body_links = $1::jsonb"
            } else {
                "UPDATE response_revisions SET email_links = $1::jsonb"
            };
            let result = sqlx::query(sql).bind(links).execute(&pool).await;
            assert_eq!(sqlstate(result)?.as_deref(), refused, "{column} {count}");
        }
    }
    Ok(())
}

/// Lecture bornée : `RESPONSE_LANGUAGES_MAX` langues se lisent, une de plus rend la réponse illisible.
#[tokio::test]
async fn ac_p1_t12_languages_bounded_on_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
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

async fn revise(
    pool: &PgPool,
    editor: Editor<'_>,
    id: ResponseId,
    lang: &str,
    expected: Option<u32>,
    source: Option<u32>,
) -> Result<u32, ResponsesError> {
    let mut conn = pool.acquire().await.map_err(|_| ResponsesError::Database { code: None })?;
    let lang = Locale::parse(lang).map_err(|_| ResponsesError::Corrupt)?;
    let text = translation(&format!("Texte {lang} {expected:?}"), None).map_err(|_| ResponsesError::Corrupt)?;
    let change =
        Revise { lang, expected, translation: text, source_revision: source, passage_sources: None, title: None };
    responses::revise(&mut conn, editor, id, &change, now().map_err(|_| ResponsesError::Corrupt)?).await
}

#[tokio::test]
async fn ac_p1_t12_revise_with_expected_revision() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), None).await?, 2);
    // Une seconde personne qui avait lu la révision 1 est refusée : rien n'est écrasé.
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), None).await, Err(ResponsesError::Conflict));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", None, None).await, Err(ResponsesError::Conflict));
    let mut conn = pool.acquire().await?;
    let response = responses::get(&mut conn, id).await?;
    assert_eq!(response.revisions.iter().map(|r| r.revision).collect::<Vec<_>>(), [2]);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM response_revisions").fetch_one(&pool).await?;
    assert_eq!(kept, 2);
    let action: String =
        sqlx::query_scalar("SELECT action FROM audit.audit_log ORDER BY seq DESC LIMIT 1").fetch_one(&pool).await?;
    assert_eq!(action, "response.revised");
    assert_eq!(
        revise(&pool, Editor::Kb(&kb), ResponseId::parse(OTHER)?, "fr", Some(2), None).await,
        Err(ResponsesError::UnknownResponse)
    );
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_translation_records_fr_source() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "ar", None, None).await, Err(ResponsesError::Source));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "ar", None, Some(9)).await, Err(ResponsesError::Source));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), Some(1)).await, Err(ResponsesError::Source));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "ar", None, Some(1)).await?, 1);
    let mut conn = pool.acquire().await?;
    let response = responses::get(&mut conn, id).await?;
    let ar = response.revisions.iter().find(|r| r.lang == Locale::parse("ar").unwrap_or(r.lang));
    assert_eq!(ar.map(|r| (r.revision, r.source)), Some((1, Some((locale("fr")?, 1)))));
    // Une traduction cite la dernière révision du français, jamais une plus ancienne (relecture de T12c2).
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), None).await?, 2);
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "en", None, Some(1)).await, Err(ResponsesError::Source));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "en", None, Some(2)).await?, 1);
    Ok(())
}

/// Relecture de T12c2 : une langue de plus que `RESPONSE_LANGUAGES_MAX` est refusée à l'écriture (sinon la réponse
/// deviendrait illisible pour toujours) ; une langue déjà écrite se révise encore.
#[tokio::test]
async fn ac_p1_t12_revise_bounds_languages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    let codes: Vec<String> = ('a'..='z').flat_map(|a| ['x', 'y'].map(|b| format!("{a}{b}"))).collect();
    for code in codes.iter().take(limits::RESPONSE_LANGUAGES_MAX - 1) {
        revise(&pool, Editor::Kb(&kb), id, code, None, Some(1)).await?;
    }
    let extra = codes.get(limits::RESPONSE_LANGUAGES_MAX - 1).ok_or("code")?;
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, extra, None, Some(1)).await, Err(ResponsesError::TooManyLanguages));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "ax", Some(1), Some(1)).await?, 2);
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), None).await?, 2);
    let mut conn = pool.acquire().await?;
    assert_eq!(responses::get(&mut conn, id).await?.revisions.len(), limits::RESPONSE_LANGUAGES_MAX);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_revise_rights_and_archive() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = writer(&pool, ADMIN, Role::Admin, &[]).await?;
    let other = agent(&pool, OTHER).await?;
    let agent = agent(&pool, AGENT).await?;
    let public = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    assert_eq!(revise(&pool, Editor::Agent(&agent), public, "fr", Some(1), None).await, Err(ResponsesError::Denied));
    // Sa réponse réservée aux agents : il la modifie, un autre agent non, un administrateur oui.
    let own = create(&pool, Editor::Agent(&agent), ResponseScope::Agents, false).await?;
    assert_eq!(revise(&pool, Editor::Agent(&agent), own, "fr", Some(1), None).await?, 2);
    assert_eq!(revise(&pool, Editor::Agent(&other), own, "fr", Some(2), None).await, Err(ResponsesError::Denied));
    assert_eq!(revise(&pool, Editor::Kb(&kb), own, "fr", Some(2), None).await?, 3);
    // Archivée : plus aucune révision, jusqu'à sa restauration ; rien n'est supprimé.
    let mut conn = pool.acquire().await?;
    assert_eq!(
        responses::set_state(&mut conn, Editor::Agent(&agent), own, ResponseState::Archived, now()?).await?,
        Change::Changed
    );
    assert_eq!(
        responses::set_state(&mut conn, Editor::Agent(&agent), own, ResponseState::Archived, now()?).await?,
        Change::Unchanged
    );
    assert_eq!(responses::get(&mut conn, own).await?.state, ResponseState::Archived);
    assert_eq!(revise(&pool, Editor::Kb(&kb), own, "fr", Some(3), None).await, Err(ResponsesError::Archived));
    assert_eq!(
        responses::set_state(&mut conn, Editor::Agent(&agent), public, ResponseState::Archived, now()?).await,
        Err(ResponsesError::Denied)
    );
    assert_eq!(
        responses::set_state(&mut conn, Editor::Kb(&kb), own, ResponseState::Active, now()?).await?,
        Change::Changed
    );
    assert_eq!(revise(&pool, Editor::Kb(&kb), own, "fr", Some(3), None).await?, 4);
    let actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action LIKE 'response.%' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert!(actions.ends_with(&["response.archived".into(), "response.restored".into(), "response.revised".into()]));
    Ok(())
}

const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000e";

/// Rédacteur d'une personne qui a le rôle `role` et les droits en plus `extras`.
async fn writer(pool: &PgPool, id: &str, role: Role, extras: &[Extra]) -> R<CanEditSharedResponses> {
    insert_agent(pool, id, role.as_str()).await?;
    let extras = Extras::from_list(extras);
    Ok(can_edit_shared_responses(&testkit::active_principal_with(AgentId::parse(id)?, role, extras)?)?)
}

/// Décision du 23 déc. 2026 : « modifier le bot » (D10) ou « macros partagées » (D5) ne permet pas de réécrire ni de
/// retirer la réponse réservée aux agents d'un collègue ; son responsable et les administrateurs le peuvent. Réponses
/// publiques et procédures officielles : inchangé.
#[tokio::test]
async fn ac_p1_t12_colleague_agent_only_response_protected() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let bot = writer(&pool, KB, Role::Agent, &[Extra::EditBot]).await?;
    let macros = writer(&pool, OTHER, Role::Agent, &[Extra::SharedMacros]).await?;
    let admin = writer(&pool, ADMIN, Role::Admin, &[]).await?;
    let owner = writer(&pool, KB_UNKNOWN, Role::Owner, &[]).await?;
    let author = agent(&pool, AGENT).await?;
    let own = create(&pool, Editor::Agent(&author), ResponseScope::Agents, false).await?;
    let mut conn = pool.acquire().await?;
    for other in [&bot, &macros] {
        let editor = Editor::Kb(other);
        let denied = Err(ResponsesError::Denied);
        assert_eq!(revise(&pool, editor, own, "fr", Some(1), None).await, Err(ResponsesError::Denied));
        assert_eq!(revise(&pool, editor, own, "ar", None, Some(1)).await, Err(ResponsesError::Denied));
        let archived = responses::set_state(&mut conn, editor, own, ResponseState::Archived, now()?).await;
        assert_eq!(archived.map(|_| ()), denied);
        assert_eq!(responses::mark_verified(&mut conn, editor, own, now()?).await, denied);
        assert_eq!(responses::set_actions(&mut conn, editor, own, &MacroActions::none()).await, denied);
        assert_eq!(responses::set_owner(&mut conn, other, own, other.agent()).await, denied);
        assert_eq!(responses::set_scope(&mut conn, other, own, ResponseScope::Public, false, None).await, denied);
        // La transaction refusée n'est annulée qu'à la prochaine requête de sa connexion : sans elle, le verrou reste.
        sqlx::query("SELECT 1").execute(&mut *conn).await?;
    }
    // Restaurer est refusé de même ; les administrateurs, le propriétaire et le responsable passent.
    assert_eq!(revise(&pool, Editor::Kb(&admin), own, "fr", Some(1), None).await?, 2);
    assert_eq!(revise(&pool, Editor::Kb(&owner), own, "fr", Some(2), None).await?, 3);
    assert_eq!(revise(&pool, Editor::Agent(&author), own, "fr", Some(3), None).await?, 4);
    responses::set_state(&mut conn, Editor::Kb(&admin), own, ResponseState::Archived, now()?).await?;
    let restored = responses::set_state(&mut conn, Editor::Kb(&bot), own, ResponseState::Active, now()?).await;
    assert_eq!(restored.map(|_| ()), Err(ResponsesError::Denied));
    sqlx::query("SELECT 1").execute(&mut *conn).await?;
    // Sa propre réponse réservée aux agents, une réponse publique et une procédure officielle : comme avant.
    let mine = create(&pool, Editor::Kb(&bot), ResponseScope::Agents, false).await?;
    assert_eq!(revise(&pool, Editor::Kb(&bot), mine, "fr", Some(1), None).await?, 2);
    for (scope, official) in [(ResponseScope::Public, false), (ResponseScope::Agents, true)] {
        let shared = create(&pool, Editor::Kb(&macros), scope, official).await?;
        assert_eq!(revise(&pool, Editor::Kb(&bot), shared, "fr", Some(1), None).await?, 2);
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_owner_verification_and_scope() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = writer(&pool, ADMIN, Role::Admin, &[]).await?;
    let other = agent(&pool, OTHER).await?;
    let agent = agent(&pool, AGENT).await?;
    let own = create(&pool, Editor::Agent(&agent), ResponseScope::Agents, false).await?;
    let mut conn = pool.acquire().await?;
    let later = Timestamp::from_unix_micros(NOW + 86_400_000_000)?;
    assert_eq!(responses::get(&mut conn, own).await?.verified_at, now()?);
    // Le responsable marque sa réponse vérifiée ; un autre agent non.
    responses::mark_verified(&mut conn, Editor::Agent(&agent), own, later).await?;
    assert_eq!(responses::get(&mut conn, own).await?.verified_at, later);
    assert_eq!(
        responses::mark_verified(&mut conn, Editor::Agent(&other), own, later).await,
        Err(ResponsesError::Denied)
    );
    // Ici un administrateur ; seul un rédacteur transfère le responsable ou rend une réponse publique et officielle.
    responses::set_owner(&mut conn, &kb, own, AgentId::parse(OTHER)?).await?;
    assert_eq!(responses::get(&mut conn, own).await?.owner, AgentId::parse(OTHER)?);
    assert_eq!(revise(&pool, Editor::Agent(&other), own, "fr", Some(1), None).await?, 2);
    assert_eq!(revise(&pool, Editor::Agent(&agent), own, "fr", Some(2), None).await, Err(ResponsesError::Denied));
    assert_eq!(
        responses::set_owner(&mut conn, &kb, own, AgentId::parse(KB_UNKNOWN)?).await,
        Err(ResponsesError::UnknownAgent)
    );
    responses::set_scope(&mut conn, &kb, own, ResponseScope::Public, true, None).await?;
    let response = responses::get(&mut conn, own).await?;
    assert_eq!((response.scope, response.official), (ResponseScope::Public, true));
    assert_eq!(revise(&pool, Editor::Agent(&other), own, "fr", Some(2), None).await, Err(ResponsesError::Denied));
    let actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action LIKE 'response.%' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    let tail = ["response.verified", "response.owner_changed", "response.revised", "response.scope_changed"];
    assert!(actions.ends_with(&tail.map(String::from)), "{actions:?}");
    Ok(())
}

/// Relecture de T12b2 : responsable sans droit refusé, réponse archivée figée, audit qui dit ce qui a changé.
#[tokio::test]
async fn ac_p1_t12_owner_must_be_active_and_archive_freezes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = writer(&pool, ADMIN, Role::Admin, &[]).await?;
    let agent = agent(&pool, AGENT).await?;
    insert_agent(&pool, OTHER, "viewer").await?;
    let own = create(&pool, Editor::Agent(&agent), ResponseScope::Agents, false).await?;
    let mut conn = pool.acquire().await?;
    let set_owner = |id: &'static str| {
        let kb = &kb;
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.map_err(|_| ResponsesError::Corrupt)?;
            responses::set_owner(&mut conn, kb, own, AgentId::parse(id).map_err(|_| ResponsesError::Corrupt)?).await
        }
    };
    assert_eq!(set_owner(OTHER).await, Err(ResponsesError::UnknownAgent));
    sqlx::query("UPDATE agents SET role = 'agent', disabled_at = now() WHERE id = $1::uuid")
        .bind(OTHER)
        .execute(&pool)
        .await?;
    assert_eq!(set_owner(OTHER).await, Err(ResponsesError::UnknownAgent));
    sqlx::query("UPDATE agents SET disabled_at = NULL WHERE id = $1::uuid").bind(OTHER).execute(&pool).await?;
    set_owner(OTHER).await?;
    let details: String = sqlx::query_scalar("SELECT details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
        .fetch_one(&pool)
        .await?;
    assert!(details.contains(OTHER), "{details}");
    responses::set_scope(&mut conn, &kb, own, ResponseScope::Public, true, None).await?;
    let details: String = sqlx::query_scalar("SELECT details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
        .fetch_one(&pool)
        .await?;
    assert!(details.contains("public") && details.contains("true"), "{details}");
    responses::set_state(&mut conn, Editor::Kb(&kb), own, ResponseState::Archived, now()?).await?;
    // Une transaction refusée est annulée à la réutilisation de sa connexion : chaque essai prend la sienne.
    drop(conn);
    let mut conn = pool.acquire().await?;
    assert_eq!(responses::mark_verified(&mut conn, Editor::Kb(&kb), own, now()?).await, Err(ResponsesError::Archived));
    drop(conn);
    let mut conn = pool.acquire().await?;
    assert_eq!(
        responses::set_scope(&mut conn, &kb, own, ResponseScope::Agents, false, None).await,
        Err(ResponsesError::Archived)
    );
    drop(conn);
    assert_eq!(set_owner(AGENT).await, Err(ResponsesError::Archived));
    Ok(())
}

/// Erreurs de la base à l'écriture d'une révision : numéro pris entre-temps = `Conflict`, toute autre reste
/// `Database` (un déclencheur de test lève le code voulu).
#[tokio::test]
async fn ac_p1_t12_revise_maps_database_errors() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    sqlx::query("CREATE TABLE test_code (code text)").execute(&pool).await?;
    sqlx::query("GRANT SELECT ON test_code TO PUBLIC").execute(&pool).await?;
    sqlx::query(
        "CREATE FUNCTION test_raise() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'test' USING ERRCODE = (SELECT code FROM test_code); END $$",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER test_raise BEFORE INSERT ON response_revisions FOR EACH ROW EXECUTE FUNCTION test_raise()",
    )
    .execute(&pool)
    .await?;
    for (code, expected) in
        [("23505", ResponsesError::Conflict), ("23514", ResponsesError::Database { code: Some("23514".to_owned()) })]
    {
        sqlx::query("DELETE FROM test_code").execute(&pool).await?;
        sqlx::query("INSERT INTO test_code VALUES ($1)").bind(code).execute(&pool).await?;
        assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), None).await, Err(expected), "{code}");
    }
    Ok(())
}

/// Écran « Réponses » (T12c1) : les actives d'abord, par titre sans tenir compte de la casse, avec leurs langues ;
/// au-delà de `RESPONSE_LIST_MAX`, la liste est coupée et le dit.
#[tokio::test]
async fn ac_p1_t12_list_orders_and_bounds() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    let fr = translation("Texte", None)?;
    let mut ids = Vec::new();
    for name in ["beta", "Alpha", "gamma"] {
        let title = ResponseTitle::parse(name)?;
        let new = NewResponse {
            title,
            scope: ResponseScope::Public,
            official: false,
            origin: locale("fr")?,
            original: fr.clone(),
        };
        ids.push(responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?);
    }
    let gamma = *ids.get(2).ok_or("id")?;
    responses::set_state(&mut conn, Editor::Kb(&kb), gamma, ResponseState::Archived, now()?).await?;
    let change = Revise {
        lang: locale("ar")?,
        expected: None,
        translation: translation("نص", None)?,
        source_revision: Some(1),
        passage_sources: None,
        title: None,
    };
    responses::revise(&mut conn, Editor::Kb(&kb), *ids.first().ok_or("id")?, &change, now()?).await?;
    let listed = responses::list(&mut conn).await?;
    let seen: Vec<_> = listed
        .rows
        .iter()
        .map(|r| {
            (r.title.as_str().to_owned(), r.state, r.languages.iter().map(Locale::as_str).collect::<Vec<_>>().join(","))
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("Alpha".to_owned(), ResponseState::Active, "fr".to_owned()),
            ("beta".to_owned(), ResponseState::Active, "ar,fr".to_owned()),
            ("gamma".to_owned(), ResponseState::Archived, "fr".to_owned()),
        ]
    );
    assert!(!listed.truncated);
    let insert = "INSERT INTO responses (id, title, scope, official, owner_id, verified_at, created_at)
                  SELECT gen_random_uuid(), 'r' || n, 'public', false, $1::uuid, now(), now() FROM generate_series(1, $2) n";
    let filler = i64::try_from(limits::RESPONSE_LIST_MAX)? - 3;
    sqlx::query(insert).bind(KB).bind(filler).execute(&pool).await?;
    assert!(!responses::list(&mut conn).await?.truncated);
    sqlx::query(insert).bind(KB).bind(1_i64).execute(&pool).await?;
    let listed = responses::list(&mut conn).await?;
    assert_eq!((listed.rows.len(), listed.truncated), (limits::RESPONSE_LIST_MAX, true));
    Ok(())
}

/// Insertion dans une demande (P1-T12d2) : nom du contact, langue de la demande et canal, lus par numéro ; `None` pour
/// un numéro inconnu.
#[tokio::test]
async fn ac_p1_t12_insert_context_read_by_number() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia Benali') RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, language)
         SELECT id, 'email', 'open', now(), 'ar' FROM c RETURNING number",
    )
    .fetch_one(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let found = responses::insert_context(&mut conn, domain::ConversationNumber::new(u64::try_from(number)?)?).await?;
    let expected = responses::InsertContext {
        contact_name: Some("Nadia Benali".to_owned()),
        language: Some("ar".to_owned()),
        email: true,
    };
    assert_eq!(found, Some(expected));
    let unknown = domain::ConversationNumber::new(u64::try_from(number + 1)?)?;
    assert_eq!(responses::insert_context(&mut conn, unknown).await?, None);
    Ok(())
}

/// Actions d'une macro (P1-T12e) : enregistrées par qui peut modifier la réponse, relues avec elle ; étiquette
/// archivée ou inconnue et agent inactif refusés, rien n'est écrit ; réponse archivée refusée ; chaque changement audité.
#[tokio::test]
async fn ac_p1_t12_macro_actions_saved_and_checked() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::response_actions::{MacroAssign, MacroStatus};
    let other = agent(&pool, OTHER).await?;
    let author = agent(&pool, AGENT).await?;
    let id = create(&pool, Editor::Agent(&author), ResponseScope::Agents, false).await?;
    let tags: Vec<String> = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at) VALUES
           ('ecran', '{\"fr\":\"Écran\",\"ar\":\"شاشة\",\"en\":\"Screen\"}', '#336699', NULL),
           ('ancien', '{\"fr\":\"Ancien\",\"ar\":\"قديم\",\"en\":\"Old\"}', '#336699', now())
         RETURNING id::text",
    )
    .fetch_all(&pool)
    .await?;
    let [active, archived] = tags.as_slice() else { return Err("deux étiquettes".into()) };
    let mut conn = pool.acquire().await?;
    assert!(responses::get(&mut conn, id).await?.actions.is_empty(), "aucune action à la création");
    let wanted = MacroActions::parse(&[active], Some(AGENT), Some("snooze:3600"))?;
    responses::set_actions(&mut conn, Editor::Agent(&author), id, &wanted).await?;
    let read = responses::get(&mut conn, id).await?.actions;
    assert_eq!(read, wanted);
    assert_eq!(read.assign(), Some(MacroAssign::Agent(AgentId::parse(AGENT)?)));
    assert_eq!(read.status(), Some(MacroStatus::Snooze(Pause::from_hours(1).ok_or("une heure")?)));
    // Refus : étiquette archivée, étiquette inconnue, agent inconnu ; un autre agent n'a pas le droit.
    let bad_tag = MacroActions::parse(&[archived], None, None)?;
    assert_eq!(
        responses::set_actions(&mut conn, Editor::Agent(&author), id, &bad_tag).await,
        Err(ResponsesError::UnknownTag)
    );
    let missing = MacroActions::parse(&["0190a8f0-0000-7000-8000-0000000000ff"], None, None)?;
    assert_eq!(
        responses::set_actions(&mut conn, Editor::Agent(&author), id, &missing).await,
        Err(ResponsesError::UnknownTag)
    );
    let nobody = MacroActions::parse(&[], Some(KB_UNKNOWN), None)?;
    assert_eq!(
        responses::set_actions(&mut conn, Editor::Agent(&author), id, &nobody).await,
        Err(ResponsesError::UnknownAgent)
    );
    for (who, role, disabled) in [(KB_UNKNOWN, "agent", true), (KB, "viewer", false)] {
        insert_agent(&pool, who, role).await?;
        if disabled {
            sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(who).execute(&pool).await?;
        }
        let unusable = MacroActions::parse(&[], Some(who), None)?;
        assert_eq!(
            responses::set_actions(&mut conn, Editor::Agent(&author), id, &unusable).await,
            Err(ResponsesError::UnknownAgent),
            "{role}, désactivé : {disabled}"
        );
    }
    assert_eq!(
        responses::set_actions(&mut conn, Editor::Agent(&other), id, &MacroActions::none()).await,
        Err(ResponsesError::Denied)
    );
    assert_eq!(responses::get(&mut conn, id).await?.actions, wanted, "rien n'a changé");
    // « me » : l'agent qui enverra ; aucune action : tout est retiré.
    let me = MacroActions::parse(&[], Some("me"), Some("resolve"))?;
    responses::set_actions(&mut conn, Editor::Agent(&author), id, &me).await?;
    assert_eq!(responses::get(&mut conn, id).await?.actions, me);
    responses::set_actions(&mut conn, Editor::Agent(&author), id, &MacroActions::none()).await?;
    assert!(responses::get(&mut conn, id).await?.actions.is_empty());
    responses::set_state(&mut conn, Editor::Agent(&author), id, ResponseState::Archived, now()?).await?;
    assert_eq!(responses::set_actions(&mut conn, Editor::Agent(&author), id, &me).await, Err(ResponsesError::Archived));
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'response.actions_changed'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(audited, 3);
    // Une réponse publique : un rédacteur règle ses actions, son responsable (simple agent) non.
    sqlx::query("DELETE FROM agents WHERE id = $1::uuid").bind(KB).execute(&pool).await?;
    let kb = kb(&pool).await?;
    let public = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    responses::set_actions(&mut conn, Editor::Kb(&kb), public, &me).await?;
    assert_eq!(responses::get(&mut conn, public).await?.actions, me);
    assert_eq!(
        responses::set_actions(&mut conn, Editor::Agent(&author), public, &MacroActions::none()).await,
        Err(ResponsesError::Denied)
    );
    // La base refuse une forme stockée hors liste (filet sous `domain::response_actions`).
    let forged = sqlx::query("UPDATE responses SET action_status = 'spam' WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .execute(&pool)
        .await;
    assert_eq!(sqlstate(forged)?, Some(CHECK_VIOLATION.to_string()));
    Ok(())
}

/// ADR 0022 : l'original d'une réponse est dans sa langue d'origine, plus forcément le français. Une traduction cite
/// la dernière révision de cet original ; l'original n'en cite aucune ; « à revoir » se mesure à lui.
#[tokio::test]
async fn ac_p1_t21_origin_lang_per_response() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    let en = translation("See the help.", None)?;
    let new = NewResponse {
        title: title()?,
        scope: ResponseScope::Public,
        official: false,
        origin: locale("en")?,
        original: en,
    };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    let response = responses::get(&mut conn, id).await?;
    assert_eq!(response.source_lang, locale("en")?);
    let langs: Vec<_> = response.revisions.iter().map(|r| (r.lang, r.source)).collect();
    assert_eq!(langs, [(locale("en")?, None)]);
    // L'original ne cite rien ; une traduction, même en français, cite l'original en vigueur.
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "en", Some(1), Some(1)).await, Err(ResponsesError::Source));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", None, None).await, Err(ResponsesError::Source));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", None, Some(1)).await?, 1);
    let response = responses::get(&mut conn, id).await?;
    let fr = response.revisions.iter().find(|r| r.lang.as_str() == "fr").ok_or("fr")?;
    assert_eq!(fr.source, Some((locale("en")?, 1)));
    // L'original change : la traduction française passe « à revoir » ; l'anglais, lui, ne l'est jamais.
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "en", Some(1), None).await?, 2);
    let listed = responses::list(&mut conn).await?;
    let row = listed.rows.iter().find(|r| r.id == id).ok_or("ligne")?;
    assert_eq!((row.source_lang, row.late.clone()), (locale("en")?, vec![locale("fr")?]));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), Some(1)).await, Err(ResponsesError::Source));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), Some(2)).await?, 2);
    let listed = responses::list(&mut conn).await?;
    assert_eq!(listed.rows.iter().find(|r| r.id == id).map(|r| r.late.len()), Some(0));
    // La base garde la langue citée en clair.
    let cited: Vec<(String, Option<String>, Option<i32>)> =
        sqlx::query_as("SELECT lang, origin_lang, origin_revision FROM response_revisions ORDER BY lang, revision")
            .fetch_all(&pool)
            .await?;
    let en_code = Some("en".to_owned());
    assert_eq!(
        cited,
        [
            ("en".to_owned(), None, None),
            ("en".to_owned(), None, None),
            ("fr".to_owned(), en_code.clone(), Some(1)),
            ("fr".to_owned(), en_code, Some(2)),
        ]
    );
    Ok(())
}

/// Migration « expand » de l'ADR 0022 : une traduction écrite par la version précédente (`source_fr_revision` seul) se
/// lit comme une traduction de l'original français, et passe « à revoir » quand il change.
#[tokio::test]
async fn ac_p1_t21_previous_translations_still_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
         SELECT id, 'ar', 1, 'نص', 1, owner_id, now() FROM responses",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let response = responses::get(&mut conn, id).await?;
    let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
    assert_eq!(ar.source, Some((locale("fr")?, 1)));
    let late = |listed: responses::Listed| listed.rows.into_iter().find(|r| r.id == id).map(|r| r.late);
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![]));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "fr", Some(1), None).await?, 2);
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![locale("ar")?]));
    assert_eq!(revise(&pool, Editor::Kb(&kb), id, "ar", Some(1), Some(2)).await?, 2);
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![]));
    // Original français : la nouvelle traduction garde la colonne que la version précédente sait lire (retour arrière).
    let written: (Option<i32>, Option<String>, Option<i32>) = sqlx::query_as(
        "SELECT source_fr_revision, origin_lang, origin_revision FROM response_revisions WHERE lang = 'ar' AND revision = 2",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(written, (Some(2), None, None));
    Ok(())
}

/// ADR 0022 : réglage de l'équipe (langue d'origine des nouvelles réponses), français au départ, journalisé, sans effet
/// sur les réponses existantes.
#[tokio::test]
async fn ac_p1_t21_team_source_lang() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(responses::team_source_lang(&mut conn).await?, locale("fr")?);
    assert_eq!(responses::set_team_source_lang(&mut conn, &kb, &locale("en")?).await?, Change::Changed);
    assert_eq!(responses::team_source_lang(&mut conn).await?, locale("en")?);
    assert_eq!(responses::set_team_source_lang(&mut conn, &kb, &locale("en")?).await?, Change::Unchanged);
    assert_eq!(responses::get(&mut conn, id).await?.source_lang, locale("fr")?, "rien n'est converti");
    // Journal : l'auteur et le geste (la valeur en vigueur est dans la table ; un code libre n'entre pas au journal).
    let logged: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT actor_id::text FROM audit.audit_log WHERE action = 'responses.source_lang_changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(logged, [Some(KB.to_owned())]);
    // app_rw ne change que la langue ; la ligne unique ne s'ajoute ni ne s'efface.
    for sql in ["INSERT INTO team_settings DEFAULT VALUES", "DELETE FROM team_settings"] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, Some(INSUFFICIENT_PRIVILEGE.to_string()), "{sql}");
    }
    let bad = sqlx::query("UPDATE team_settings SET responses_source_lang = 'EN'").execute(&pool).await;
    assert_eq!(sqlstate(bad)?.as_deref(), Some(CHECK_VIOLATION));
    Ok(())
}

/// F-MACRO-3 : langue des demandes sans langue connue, anglais au départ, journalisée quand elle change.
#[tokio::test]
async fn ac_p1_t22_team_unknown_lang() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(responses::team_unknown_lang(&mut conn).await?, locale("en")?);
    assert_eq!(responses::set_team_unknown_lang(&mut conn, &kb, &locale("ar")?).await?, Change::Changed);
    assert_eq!(responses::team_unknown_lang(&mut conn).await?, locale("ar")?);
    assert_eq!(responses::set_team_unknown_lang(&mut conn, &kb, &locale("ar")?).await?, Change::Unchanged);
    let logged: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT actor_id::text FROM audit.audit_log WHERE action = 'responses.unknown_lang_changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(logged, [Some(KB.to_owned())]);
    let bad = sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'EN'").execute(&pool).await;
    assert_eq!(sqlstate(bad)?.as_deref(), Some(CHECK_VIOLATION));
    Ok(())
}

/// ADR 0022 (P1-T21f3) : une traduction est à revoir quand elle ne traduit pas le texte en vigueur de l'original ; un
/// retour à l'ancien texte la remet à jour, partout (liste, réponse lue) ; ses passages disent lesquels revoir.
#[tokio::test]
async fn ac_p1_t21_late_follows_original_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::response_passage::PassageState::{ToReview, UpToDate};
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    let text = |body: &str| translation(body, None);
    let new = NewResponse {
        title: title()?,
        scope: ResponseScope::Public,
        official: false,
        origin: locale("fr")?,
        original: text("Bonjour.\n\nOuvrez les réglages.")?,
    };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    for (lang, expected, source, body) in [
        ("ar", None, Some(1), "مرحبا.\n\nافتحوا الإعدادات."),
        ("fr", Some(1), None, "Bonjour.\n\nOuvrez les réglages de l'écran."),
    ] {
        let change = Revise {
            lang: locale(lang)?,
            expected,
            translation: text(body)?,
            source_revision: source,
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
    }
    let late = |listed: responses::Listed| listed.rows.into_iter().find(|r| r.id == id).map(|r| r.late);
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![locale("ar")?]));
    let response = responses::get(&mut conn, id).await?;
    let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
    assert!(response.late(ar));
    let (common, email) = response.passages(ar).ok_or("passages")?;
    assert_eq!(common.iter().map(|r| r.state).collect::<Vec<_>>(), [UpToDate, ToReview]);
    assert_eq!(common.get(1).and_then(|r| r.source.clone()).as_deref(), Some("Ouvrez les réglages."));
    assert!(email.is_empty());
    // Réécriture d'un bloc : le passage laissé tel quel reste à revoir ; tout réécrit, ou l'original : rien à garder.
    let carried =
        |body: &str| Ok::<_, Box<dyn std::error::Error>>(response.carried_sources(locale("ar")?, &text(body)?));
    let sources = carried("أهلا.\n\nافتحوا الإعدادات.")?.ok_or("sources")?;
    assert_eq!(sources.common, ["Bonjour.", "Ouvrez les réglages."]);
    assert!(sources.email.is_empty());
    assert_eq!(carried("أهلا.\n\nافتحوا الشاشة.")?, None);
    assert_eq!(response.carried_sources(locale("fr")?, &text("Bonjour.")?), None);
    assert_eq!(response.carried_sources(locale("en")?, &text("Hello.")?), None);
    // L'original n'a pas de passages à revoir ; retour au premier texte : la traduction redevient à jour.
    let fr = response.revisions.iter().find(|r| r.lang.as_str() == "fr").ok_or("fr")?;
    assert!(!response.late(fr) && response.passages(fr).is_none());
    let change = Revise {
        lang: locale("fr")?,
        expected: Some(2),
        translation: text("Bonjour.\n\nOuvrez les réglages.")?,
        source_revision: None,
        passage_sources: None,
        title: None,
    };
    responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![]));
    let response = responses::get(&mut conn, id).await?;
    let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
    assert!(!response.late(ar));
    assert_eq!(response.carried_sources(locale("ar")?, &text("مرحبا.")?), None, "déjà à jour");
    // Seul le texte d'email, puis seul un lien, changent : la traduction est à revoir chaque fois.
    for (expected, common, email) in [
        (3, "Bonjour.\n\nOuvrez les réglages.", Some("Bonjour {{contact.prenom}},")),
        (4, "Bonjour.\n\nOuvrez [l'aide](https://example.org/aide/heure).", Some("Bonjour {{contact.prenom}},")),
    ] {
        let change = Revise {
            lang: locale("fr")?,
            expected: Some(expected),
            translation: translation(common, email)?,
            source_revision: None,
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
        assert_eq!(late(responses::list(&mut conn).await?), Some(vec![locale("ar")?]), "{expected}");
        let response = responses::get(&mut conn, id).await?;
        let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
        assert!(response.late(ar), "{expected}");
        let change = Revise {
            lang: locale("ar")?,
            expected: Some(expected - 2),
            translation: translation("مرحبا.\n\nافتحوا الإعدادات.", None)?,
            source_revision: Some(expected + 1),
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
        assert_eq!(late(responses::list(&mut conn).await?), Some(vec![]), "{expected}");
    }
    // Deux traductions citent deux révisions de l'original : chacune est comparée au texte qu'elle cite.
    let change = Revise {
        lang: locale("en")?,
        expected: None,
        translation: text("Hello.\n\nOpen the settings.")?,
        source_revision: Some(5),
        passage_sources: None,
        title: None,
    };
    responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
    for (lang, expected, source, body) in [
        ("fr", Some(5), None, "Bonjour.\n\nOuvrez les réglages."),
        ("ar", Some(3), Some(6), "مرحبا.\n\nافتحوا الإعدادات."),
    ] {
        let change = Revise {
            lang: locale(lang)?,
            expected,
            translation: text(body)?,
            source_revision: source,
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
    }
    let response = responses::get(&mut conn, id).await?;
    let pick = |lang: &str| response.revisions.iter().find(|r| r.lang.as_str() == lang).ok_or("revision");
    assert!(!response.late(pick("ar")?) && response.late(pick("en")?));
    let (common, _) = response.passages(pick("en")?).ok_or("passages")?;
    assert_eq!(
        common.get(1).and_then(|r| r.source.clone()).as_deref(),
        Some("Ouvrez [l'aide](https://example.org/aide/heure).")
    );
    Ok(())
}

/// P1-T21f4 (ADR 0022 points 4 et 6) : un geste sur un passage écrit une révision qui garde la source de chaque passage ;
/// l'état reste déduit (retour arrière compris), dans la liste comme dans la réponse lue ; sources mal alignées ou sur
/// l'original refusées, sans rien écrire.
#[tokio::test]
async fn ac_p1_t21_passage_sources_saved() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::response_passage::PassageState::{ToReview, UpToDate};
    use store::responses::PassageSources;
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    let text = |body: &str| translation(body, None);
    let v = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<String>>();
    let new = NewResponse {
        title: title()?,
        scope: ResponseScope::Public,
        official: false,
        origin: locale("fr")?,
        original: text("Bonjour.\n\nOuvrez les réglages.\n\nMerci.")?,
    };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    let write = |lang: &str, expected, source, body: &str, sources: Option<PassageSources>| -> R<Revise> {
        Ok(Revise {
            lang: locale(lang)?,
            expected,
            translation: text(body)?,
            source_revision: source,
            passage_sources: sources,
            title: None,
        })
    };
    let ar = "مرحبا.\n\nافتحوا الإعدادات.\n\nشكرا.";
    for change in [
        write("ar", None, Some(1), ar, None)?,
        write("fr", Some(1), None, "Bonjour !\n\nOuvrez les réglages.\n\nMerci.", None)?,
    ] {
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
    }
    let late = |listed: responses::Listed| listed.rows.into_iter().find(|r| r.id == id).map(|r| r.late);
    let states = |response: &responses::Response| -> R<Vec<_>> {
        let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
        let (common, _) = response.passages(ar).ok_or("passages")?;
        Ok(common.iter().map(|r| (r.state, r.source.clone().unwrap_or_default())).collect())
    };
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![locale("ar")?]));
    // Sans geste, chaque passage traduit celui de même place dans la révision citée ; une de plus : source inconnue.
    let response = responses::get(&mut conn, id).await?;
    let first = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
    let expected = PassageSources { common: v(&["Bonjour.", "Ouvrez les réglages.", "Merci."]), email: vec![] };
    assert_eq!((response.passage_sources(first), first.passage_sources.clone()), (expected, None));
    let mut longer = first.clone();
    longer.translation = text(&format!("{ar}\n\nمع السلامة."))?;
    let sources = response.passage_sources(&longer);
    assert_eq!(sources.common.last().map(String::as_str), Some(""));
    assert_eq!(sources.common.len(), 4);
    // Refus : une source de trop, ou des sources pour l'original ; rien n'est écrit.
    let sources = |common: &[&str]| Some(PassageSources { common: v(common), email: vec![] });
    let two = sources(&["Bonjour !", "Ouvrez les réglages."]);
    let too_many = write("ar", Some(1), Some(2), ar, two)?;
    let refused = responses::revise(&mut conn, Editor::Kb(&kb), id, &too_many, now()?).await;
    assert_eq!(refused, Err(ResponsesError::Source));
    let on_original = write("fr", Some(2), None, "Bonjour !", sources(&["Bonjour !"]))?;
    let refused = responses::revise(&mut conn, Editor::Kb(&kb), id, &on_original, now()?).await;
    assert_eq!(refused, Err(ResponsesError::Source));
    // Valider le premier passage : la traduction est à jour, dans la liste et la réponse lue.
    let all = sources(&["Bonjour !", "Ouvrez les réglages.", "Merci."]);
    responses::revise(&mut conn, Editor::Kb(&kb), id, &write("ar", Some(1), Some(2), ar, all)?, now()?).await?;
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![]));
    let response = responses::get(&mut conn, id).await?;
    let saved = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
    assert_eq!(saved.passage_sources.as_ref().map(|s| s.common.len()), Some(3));
    assert!(!response.late(saved));
    // Retour de l'original à « Bonjour. » : seul ce passage est à revoir, avec le texte qu'il traduisait.
    let back = write("fr", Some(2), None, "Bonjour.\n\nOuvrez l'écran.\n\nMerci.", None)?;
    responses::revise(&mut conn, Editor::Kb(&kb), id, &back, now()?).await?;
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![locale("ar")?]));
    let response = responses::get(&mut conn, id).await?;
    assert_eq!(
        states(&response)?,
        [
            (ToReview, "Bonjour !".to_owned()),
            (ToReview, "Ouvrez les réglages.".to_owned()),
            (UpToDate, "Merci.".to_owned())
        ]
    );
    // Une source mixte qui redevient le texte en vigueur : à jour d'elle-même.
    let mixed = sources(&["Bonjour.", "Ouvrez l'écran.", "Merci."]);
    responses::revise(&mut conn, Editor::Kb(&kb), id, &write("ar", Some(2), Some(3), ar, mixed)?, now()?).await?;
    assert_eq!(late(responses::list(&mut conn).await?), Some(vec![]));
    // La base refuse des sources sans leur pendant d'email, ou sur l'original.
    for sql in [
        "UPDATE response_revisions SET email_sources = NULL WHERE lang = 'ar' AND body_sources IS NOT NULL",
        "UPDATE response_revisions SET body_sources = '{}', email_sources = '{}' WHERE lang = 'fr'",
        "UPDATE response_revisions SET body_sources = ARRAY[NULL]::text[] WHERE lang = 'ar' AND body_sources IS NOT NULL",
    ] {
        let bad = sqlx::query(sql).execute(&pool).await;
        assert_eq!(sqlstate(bad)?.as_deref(), Some(CHECK_VIOLATION), "{sql}");
    }
    Ok(())
}

/// P1-T21f4b (ADR 0022 point 2) : une traduction entièrement à jour devient l'original ; l'ancien original et les
/// traductions à jour le restent, les autres passent à revoir ; refus d'une traduction à revoir, d'une lecture périmée,
/// de l'original lui-même, sans le droit ; journalisé ; app_rw ne change que la langue d'origine.
#[tokio::test]
async fn ac_p1_t21_change_origin() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let other = agent(&pool, AGENT).await?;
    let mut conn = pool.acquire().await?;
    let text = |body: &str| translation(body, None);
    let new = NewResponse {
        title: title()?,
        scope: ResponseScope::Public,
        official: false,
        origin: locale("fr")?,
        original: text("Bonjour.\n\nMerci.")?,
    };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    for (lang, expected, source, body) in [
        ("en", None, Some(1), "Hello.\n\nThanks."),
        ("de", None, Some(1), "Hallo.\n\nDanke."),
        ("fr", Some(1), None, "Bonjour !\n\nMerci."),
        ("ar", None, Some(2), "مرحبا.\n\nشكرا."),
        ("en", Some(1), Some(2), "Hello!\n\nThanks."),
    ] {
        let change = Revise {
            lang: locale(lang)?,
            expected,
            translation: text(body)?,
            source_revision: source,
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
    }
    // Refus : traduction à revoir (de), lecture périmée, original lui-même, sans le droit ; rien ne change.
    for (editor, lang, origin, expected, error) in [
        (Editor::Kb(&kb), "de", 2, 1, ResponsesError::NotUpToDate),
        (Editor::Kb(&kb), "en", 1, 2, ResponsesError::Conflict),
        (Editor::Kb(&kb), "en", 2, 1, ResponsesError::Conflict),
        (Editor::Kb(&kb), "fr", 2, 2, ResponsesError::Source),
        (Editor::Agent(&other), "en", 2, 2, ResponsesError::Denied),
    ] {
        let refused = responses::set_origin(
            &mut conn,
            editor,
            id,
            &NewOrigin { lang: locale(lang)?, expected_origin: origin, expected, title: title()? },
            now()?,
        )
        .await;
        assert_eq!(refused, Err(error), "{lang}");
    }
    assert_eq!(responses::get(&mut conn, id).await?.source_lang, locale("fr")?);
    responses::set_origin(
        &mut conn,
        Editor::Kb(&kb),
        id,
        &NewOrigin { lang: locale("en")?, expected_origin: 2, expected: 2, title: title()? },
        now()?,
    )
    .await?;
    let response = responses::get(&mut conn, id).await?;
    assert_eq!(response.source_lang, locale("en")?);
    type State = (u32, Option<(Locale, u32)>, bool);
    let state = |lang: &str| -> R<State> {
        let r = response.revisions.iter().find(|r| r.lang.as_str() == lang).ok_or("langue")?;
        Ok((r.revision, r.source, response.late(r)))
    };
    // L'anglais est l'original (même texte, sans source) ; français et arabe le traduisent, à jour ; l'allemand à revoir.
    assert_eq!(state("en")?, (3, None, false));
    assert_eq!(state("fr")?, (3, Some((locale("en")?, 3)), false));
    assert_eq!(state("ar")?, (2, Some((locale("en")?, 3)), false));
    assert_eq!(state("de")?, (1, Some((locale("fr")?, 1)), true));
    let texts: Vec<String> = sqlx::query_scalar(
        "SELECT body FROM response_revisions WHERE response_id = $1::uuid AND lang = 'fr' ORDER BY revision DESC LIMIT 2",
    )
    .bind(id.as_uuid().to_string())
    .fetch_all(&pool)
    .await?;
    assert_eq!(texts.first(), texts.get(1), "même texte");
    let listed = responses::list(&mut conn).await?;
    assert_eq!(listed.rows.iter().find(|r| r.id == id).map(|r| r.late.clone()), Some(vec![locale("de")?]));
    // Retour au français : le français et l'arabe, à jour, suivent ; l'allemand cite toujours le français 1.
    responses::set_origin(
        &mut conn,
        Editor::Kb(&kb),
        id,
        &NewOrigin { lang: locale("fr")?, expected_origin: 3, expected: 3, title: title()? },
        now()?,
    )
    .await?;
    let response = responses::get(&mut conn, id).await?;
    let en = response.revisions.iter().find(|r| r.lang.as_str() == "en").ok_or("en")?;
    assert_eq!((response.source_lang, en.source, response.late(en)), (locale("fr")?, Some((locale("fr")?, 4)), false));
    let logged: Vec<String> = sqlx::query_scalar(
        "SELECT details::text FROM audit.audit_log WHERE action = 'response.origin_changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(logged.len(), 2);
    assert!(logged.first().is_some_and(|d| d.contains("\"kept\": 2")), "{logged:?}");
    for sql in ["UPDATE responses SET source_lang = 'ar'", "UPDATE responses SET created_at = now()"] {
        let expected = if sql.contains("source_lang") { None } else { Some(INSUFFICIENT_PRIVILEGE.to_string()) };
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, expected, "{sql}");
    }
    Ok(())
}

/// P1-T21f4b, relecture : changer l'original demande une traduction validée passage par passage, texte d'email compris ;
/// une traduction d'un autre découpage n'est pas gardée à jour (elle passe à revoir).
#[tokio::test]
async fn ac_p1_t21_change_origin_needs_every_passage() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    let new = NewResponse {
        title: title()?,
        scope: ResponseScope::Public,
        official: false,
        origin: locale("fr")?,
        original: translation("Bonjour.\n\nMerci.", Some("Bonjour {{contact.prenom}},"))?,
    };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    for (lang, body, email) in [
        ("en", "Hello.\n\nThanks.", None),
        ("de", "Hallo und danke.", Some("Hallo {{contact.prenom}},")),
        ("ar", "مرحبا.\n\nشكرا.", Some("مرحبا {{contact.prenom}}،")),
    ] {
        let change = Revise {
            lang: locale(lang)?,
            expected: None,
            translation: translation(body, email)?,
            source_revision: Some(1),
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
    }
    for lang in ["en", "de"] {
        let refused = responses::set_origin(
            &mut conn,
            Editor::Kb(&kb),
            id,
            &NewOrigin { lang: locale(lang)?, expected_origin: 1, expected: 1, title: title()? },
            now()?,
        )
        .await;
        assert_eq!(refused, Err(ResponsesError::NotUpToDate), "{lang}");
    }
    responses::set_origin(
        &mut conn,
        Editor::Kb(&kb),
        id,
        &NewOrigin { lang: locale("ar")?, expected_origin: 1, expected: 1, title: title()? },
        now()?,
    )
    .await?;
    let response = responses::get(&mut conn, id).await?;
    let late: Vec<&str> = response.revisions.iter().filter(|r| response.late(r)).map(|r| r.lang.as_str()).collect();
    assert_eq!(late, ["de", "en"]);
    let fr = response.revisions.iter().find(|r| r.lang.as_str() == "fr").ok_or("fr")?;
    assert_eq!((fr.revision, fr.source), (2, Some((locale("ar")?, 2))));
    Ok(())
}

/// P1-T21f5 (ADR 0022 point 7) : une traduction peut avoir son titre, lu par la réponse et la liste ; l'original n'en a
/// pas d'autre que celui de la réponse ; quand une traduction titrée devient l'original, son titre devient celui de la
/// réponse et l'ancien original garde le sien ; la base refuse un titre mal formé.
#[tokio::test]
async fn ac_p1_t21_title_per_language() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    let new = NewResponse {
        title: title()?,
        scope: ResponseScope::Public,
        official: false,
        origin: locale("fr")?,
        original: translation("Bonjour.", None)?,
    };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    let named = |text: &str| ResponseTitle::parse(text);
    let change = |lang: &str, expected, source, title: Option<ResponseTitle>| -> R<Revise> {
        let body = if lang == "fr" { "Bonjour." } else { "Hello." };
        Ok(Revise {
            lang: locale(lang)?,
            expected,
            translation: translation(body, None)?,
            source_revision: source,
            passage_sources: None,
            title,
        })
    };
    let refused = change("fr", Some(1), None, Some(named("Titre")?))?;
    let refused = responses::revise(&mut conn, Editor::Kb(&kb), id, &refused, now()?).await;
    assert_eq!(refused, Err(ResponsesError::Source));
    let en = change("en", None, Some(1), Some(named("Change the time")?))?;
    responses::revise(&mut conn, Editor::Kb(&kb), id, &en, now()?).await?;
    let response = responses::get(&mut conn, id).await?;
    let read = response.revisions.iter().find(|r| r.lang.as_str() == "en").and_then(|r| r.title.clone());
    assert_eq!(read, Some(named("Change the time")?));
    let listed = responses::list(&mut conn).await?;
    let row = listed.rows.iter().find(|r| r.id == id).ok_or("ligne")?;
    assert_eq!(row.titles, [(locale("en")?, named("Change the time")?)]);
    let ar = change("ar", None, Some(1), Some(named("تغيير الوقت")?))?;
    responses::revise(&mut conn, Editor::Kb(&kb), id, &ar, now()?).await?;
    // L'anglais devient l'original avec le titre donné : il devient celui de la réponse ; le français garde l'ancien
    // comme titre de sa langue ; l'arabe, gardé à jour, garde le sien.
    let given = named("Change the prayer time")?;
    responses::set_origin(
        &mut conn,
        Editor::Kb(&kb),
        id,
        &NewOrigin { lang: locale("en")?, expected_origin: 1, expected: 1, title: given.clone() },
        now()?,
    )
    .await?;
    let response = responses::get(&mut conn, id).await?;
    assert_eq!(response.title, given);
    let title_of = |lang: &str| response.revisions.iter().find(|r| r.lang.as_str() == lang).map(|r| r.title.clone());
    assert_eq!((title_of("en"), title_of("fr")), (Some(None), Some(Some(title()?))));
    let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
    assert_eq!((ar.revision, ar.title.clone()), (2, Some(named("تغيير الوقت")?)));
    for bad in [" espace", "", "deux\nlignes"] {
        let sql = "UPDATE response_revisions SET title = $1 WHERE lang = 'fr'";
        let refused = sqlx::query(sql).bind(bad).execute(&pool).await;
        assert_eq!(sqlstate(refused)?.as_deref(), Some(CHECK_VIOLATION), "{bad:?}");
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (T8) : une traduction qui cite le bon texte mais n'a pas autant de paragraphes est à revoir (un
/// paragraphe oublié partait sans avertissement). Le texte d'email compte seulement si la traduction en a un.
#[tokio::test]
async fn ac_p1_t21_translation_missing_a_passage_is_late() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let mut conn = pool.acquire().await?;
    let new = NewResponse {
        title: title()?,
        scope: ResponseScope::Public,
        official: false,
        origin: locale("fr")?,
        original: translation("Bonjour.\n\nOuvrez les réglages.\n\nMerci.", Some("Bonjour.\n\nMerci."))?,
    };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    let whole = "مرحبا.\n\nافتحوا الإعدادات.\n\nشكرا.";
    for (expected, common, email, late) in [
        (None, "مرحبا.", None, true),
        (Some(1), whole, None, false),
        (Some(2), whole, Some("مرحبا."), true),
        (Some(3), whole, Some("مرحبا.\n\nشكرا."), false),
        (Some(4), "مرحبا.\n\nافتحوا.\n\nشكرا.\n\nسلام.", None, true),
    ] {
        let change = Revise {
            lang: locale("ar")?,
            expected,
            translation: translation(common, email)?,
            source_revision: Some(1),
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
        let response = responses::get(&mut conn, id).await?;
        let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
        assert_eq!(response.late(ar), late, "{expected:?}");
        let listed = responses::list(&mut conn).await?.rows.into_iter().find(|r| r.id == id).map(|r| r.late);
        assert_eq!(listed, Some(if late { vec![locale("ar")?] } else { vec![] }), "{expected:?}");
    }
    // Un texte d'email que l'original n'a pas : un passage en reste, donc à revoir.
    let new = NewResponse { original: translation("Bonjour.", None)?, ..new };
    let id = responses::create(&mut conn, Editor::Kb(&kb), &new, now()?).await?;
    for (expected, email, late) in [(None, None, false), (Some(1), Some("مرحبا."), true)] {
        let change = Revise {
            lang: locale("ar")?,
            expected,
            translation: translation("مرحبا.", email)?,
            source_revision: Some(1),
            passage_sources: None,
            title: None,
        };
        responses::revise(&mut conn, Editor::Kb(&kb), id, &change, now()?).await?;
        let response = responses::get(&mut conn, id).await?;
        let ar = response.revisions.iter().find(|r| r.lang.as_str() == "ar").ok_or("ar")?;
        assert_eq!(response.late(ar), late, "{email:?}");
    }
    Ok(())
}

/// P2-T6c : seules une réponse active et une de ses langues se notent, et le journal d'une demande reste borné.
#[tokio::test]
async fn ac_p2_t6c_response_inserts_bounded_per_conversation() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let agent = agent(&pool, AGENT).await?;
    let id = create(&pool, Editor::Kb(&kb), ResponseScope::Public, true).await?;
    let number: i64 = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES (NULL) RETURNING id)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Horaires', 'open', now() FROM c, b RETURNING number",
    )
    .fetch_one(&pool)
    .await?;
    let number = domain::ConversationNumber::parse(&format!("WS-{number}"), &domain::ConversationPrefix::parse("WS")?)?;
    let mut conn = pool.acquire().await?;
    let (fr, de) = (locale("fr")?, locale("de")?);
    assert!(!responses::record_insert(&mut conn, &agent, number, id, &de, now()?).await?);
    for _ in 0..limits::RESPONSE_INSERTS_PER_CONVERSATION_MAX {
        assert!(responses::record_insert(&mut conn, &agent, number, id, &fr, now()?).await?);
    }
    assert!(!responses::record_insert(&mut conn, &agent, number, id, &fr, now()?).await?);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_events WHERE type = 'ResponseInserted'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(kept, i64::from(limits::RESPONSE_INSERTS_PER_CONVERSATION_MAX));
    // Archivée, la réponse ne se note plus.
    responses::set_state(&mut conn, Editor::Kb(&kb), id, ResponseState::Archived, now()?).await?;
    assert!(!responses::record_insert(&mut conn, &agent, number, id, &fr, now()?).await?);
    Ok(())
}

/// Remettre un ancien texte commun (annulation d'un retour arrière du bot) garde le texte d'email ; une traduction remise
/// est à revoir, l'original jamais ; le même texte n'ajoute rien.
#[tokio::test]
async fn ac_p5_t3_restore_common_keeps_email() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let editor = Editor::Kb(&kb);
    let id = create(&pool, editor, ResponseScope::Public, false).await?;
    let mut conn = pool.acquire().await?;
    let (fr, en) = (locale("fr")?, locale("en")?);
    let change = Revise {
        lang: en,
        expected: None,
        translation: translation("See the help.", Some("Hello {{contact.prenom}},"))?,
        source_revision: Some(1),
        passage_sources: None,
        title: Some(ResponseTitle::parse("Change the time")?),
    };
    assert_eq!(responses::revise(&mut conn, editor, id, &change, now()?).await, Ok(1));
    let text = |t: &str| ResponseText::parse(t, TextKind::Common, &allowed());
    let same = responses::restore_common(&mut conn, editor, id, en, 1, text("See the help.")?, now()?).await;
    assert_eq!(same, Ok(None));
    let back = responses::restore_common(&mut conn, editor, id, en, 1, text("Read this.")?, now()?).await;
    assert_eq!(back, Ok(Some(2)));
    let back = responses::restore_common(&mut conn, editor, id, fr, 1, text("Lire ceci.")?, now()?).await;
    assert_eq!(back, Ok(Some(2)));
    let unknown = responses::restore_common(&mut conn, editor, id, locale("ar")?, 1, text("Lire")?, now()?).await;
    assert_eq!(unknown, Err(ResponsesError::Conflict));
    let now = responses::get(&mut conn, id).await?;
    let of = |lang| now.revisions.iter().find(|r| r.lang == lang).ok_or("langue absente");
    let shown = |lang| {
        let r = of(lang)?;
        let email = r.translation.email().map(ResponseText::authored);
        Ok::<_, &str>((r.translation.common().authored(), email, r.title.is_some(), now.late(r)))
    };
    assert_eq!(shown(en)?, ("Read this.".to_owned(), Some("Hello {{contact.prenom}},".to_owned()), true, true));
    assert_eq!(shown(fr)?, ("Lire ceci.".to_owned(), Some("Bonjour {{contact.prenom}},".to_owned()), false, false));
    Ok(())
}

/// Titres des réponses que cite le bot (P5-T11) : archivées comprises, une réponse inconnue est absente.
#[tokio::test]
async fn ac_p5_t11_titles_of_cited_responses() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let [cited, _other] = [
        create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?,
        create(&pool, Editor::Kb(&kb), ResponseScope::Public, false).await?,
    ];
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid")
        .bind(cited.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    let found = responses::read(&mut conn, &[ResponseId::parse(KB_UNKNOWN)?, cited, cited]).await?;
    let found: Vec<_> = found.into_iter().map(|r| (r.id, r.title, r.revisions.len())).collect();
    assert_eq!(found, [(cited, title()?, 1)]);
    assert_eq!(responses::read(&mut conn, &[]).await?, []);
    Ok(())
}

/// Les réponses qu'un bloc du bot peut montrer (P5-T7d) : publiques et actives, par titre.
#[tokio::test]
async fn ac_p5_t7_public_titles_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = kb(&pool).await?;
    let mut ids = Vec::new();
    for (scope, name) in [
        (ResponseScope::Public, "Zéro"),
        (ResponseScope::Public, "accès"),
        (ResponseScope::Agents, "Interne"),
        (ResponseScope::Public, "Ancienne"),
    ] {
        let id = create(&pool, Editor::Kb(&kb), scope, false).await?;
        sqlx::query("UPDATE responses SET title = $2, archived_at = CASE WHEN $2 = 'Ancienne' THEN now() END WHERE id = $1::uuid")
            .bind(id.as_uuid().to_string())
            .bind(name)
            .execute(&pool)
            .await?;
        ids.push((id, name.to_owned()));
    }
    let shown = responses::public_titles(&mut *pool.acquire().await?).await?;
    let [zero, access, ..] = ids.as_slice() else { return Err("réponses".into()) };
    assert_eq!(shown, [access.clone(), zero.clone()]);
    Ok(())
}
