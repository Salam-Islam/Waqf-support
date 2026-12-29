//! P4-T3c : reprise des réponses types d'un ancien outil. Jeu inventé : `kb/tests/fixtures/articles-import/responses.json`.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::authz::CanImportContent;
use domain::response::{AllowedLinks, ResponseScope, ResponseText, TextKind, Translation};
use domain::{AgentId, Locale, ResponseId, Timestamp, limits};
use kb::help_import::Refused;
use kb::response_import::{SavedReply, read};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::response_import::{self, Report};
use store::responses::{self, Change, Editor, Response, ResponseState, ResponsesError, Revise};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_798_000_000_000_001;
const SAMPLE: &str = include_str!("../../kb/tests/fixtures/articles-import/responses.json");

fn at(seconds: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + seconds * 1_000_000)?)
}

struct Desk {
    conn: PoolConnection<sqlx::Postgres>,
    cap: CanImportContent,
}

async fn desk(pool: &PgPool) -> R<Desk> {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'admin')")
        .bind(AGENT)
        .execute(pool)
        .await?;
    let cap = testkit::erasure::content_capability(AgentId::parse(AGENT)?);
    Ok(Desk { conn: pool.acquire().await?, cap })
}

fn file(json: &str) -> R<Vec<Result<SavedReply, Refused>>> {
    Ok(read(json.as_bytes(), &AllowedLinks::parse(&[])?)?)
}

impl Desk {
    async fn import(&mut self, json: &str) -> R<(Report, Result<(), ResponsesError>)> {
        Ok(response_import::import(&mut self.conn, &self.cap, &file(json)?, at(0)?).await)
    }
    async fn find(&mut self, key: &str) -> R<Response> {
        let id: String = sqlx::query_scalar("SELECT id::text FROM responses WHERE import_key = $1")
            .bind(key)
            .fetch_one(&mut *self.conn)
            .await?;
        Ok(responses::get(&mut self.conn, ResponseId::parse(&id)?).await?)
    }
    async fn public(&mut self) -> R<usize> {
        Ok(responses::public_titles(&mut self.conn).await?.len())
    }
}

/// Tout arrive à relire, avec ses langues : ni le bot ni les agents ne s'en servent avant la mise en service, qui vaut
/// vérification. Relancer ne crée pas de doublon et ne réécrit rien.
#[tokio::test]
async fn ac_p4_t3_responses_import_as_drafts() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let (report, done) = desk.import(SAMPLE).await?;
    assert_eq!((report.to_string().as_str(), done), ("2 repris, 0 déjà là, 0 refusé(s)", Ok(())));

    let imported = file(SAMPLE)?;
    for reply in imported.iter().flatten() {
        let found = desk.find(reply.key.as_str()).await?;
        assert_eq!((found.state, found.scope, found.official), (ResponseState::ToReview, reply.scope, false));
        assert_eq!((found.source_lang, &found.title), (reply.texts[0].locale, &reply.texts[0].title));
        assert_eq!(found.owner, AgentId::parse(AGENT)?);
        for text in &reply.texts {
            let own = found.revisions.iter().find(|r| r.lang == text.locale).ok_or("langue absente")?;
            assert_eq!(own.translation, text.translation);
            // Un titre pareil à celui de l'original n'est pas répété.
            assert_eq!(own.title.as_ref(), (text.title != found.title).then_some(&text.title));
            assert!(!found.late(own), "{}", text.locale);
        }
        assert_eq!(found.revisions.len(), reply.texts.len());
    }
    let screen = desk.find("m-1").await?;
    assert_eq!(desk.public().await?, 0);
    let listed = responses::list(&mut desk.conn).await?;
    assert!(listed.rows.iter().all(|row| row.state == ResponseState::ToReview));

    // Elle se corrige avant d'être mise en service, et ne redevient jamais « à relire » à la main.
    let editor = desk.cap.edit_shared_responses();
    let editor = Editor::Kb(&editor);
    let text = ResponseText::parse("Corrigé.", TextKind::Common, &AllowedLinks::default())?;
    let change = Revise {
        lang: Locale::parse("fr")?,
        expected: Some(1),
        translation: Translation::new(text, None)?,
        source_revision: None,
        passage_sources: None,
        title: None,
    };
    assert_eq!(responses::revise(&mut desk.conn, editor, screen.id, &change, at(1)?).await, Ok(2));
    let set = async |conn: &mut sqlx::PgConnection, wanted, seconds| -> R<_> {
        Ok(responses::set_state(conn, editor, screen.id, wanted, at(seconds)?).await)
    };
    assert_eq!(set(&mut desk.conn, ResponseState::ToReview, 2).await?, Err(ResponsesError::Denied));
    assert_eq!(set(&mut desk.conn, ResponseState::Active, 3).await?, Ok(Change::Changed));
    let active = desk.find("m-1").await?;
    assert_eq!((active.state, active.verified_at), (ResponseState::Active, at(3)?));
    assert_eq!(desk.public().await?, 1);

    // Archivée puis restaurée, elle suit la règle commune : la vérification ne bouge plus.
    assert_eq!(set(&mut desk.conn, ResponseState::Archived, 4).await?, Ok(Change::Changed));
    assert_eq!(desk.find("m-1").await?.state, ResponseState::Archived);
    assert_eq!(set(&mut desk.conn, ResponseState::Active, 5).await?, Ok(Change::Changed));
    assert_eq!(desk.find("m-1").await?.verified_at, at(3)?);
    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM audit.audit_log WHERE action LIKE 'response.%' AND target LIKE '%' || $1 ORDER BY seq",
    )
    .bind(screen.id.as_uuid().to_string())
    .fetch_all(&pool)
    .await?;
    let wanted = ["imported", "revised", "reviewed", "archived", "restored"].map(|a| format!("response.{a}"));
    assert_eq!(actions, wanted);

    let (report, _) = desk.import(SAMPLE).await?;
    assert_eq!(report.to_string(), "0 repris, 2 déjà là, 0 refusé(s)");
    assert_eq!(desk.find("m-1").await?.revisions.iter().map(|r| r.revision).max(), Some(2));
    Ok(())
}

/// Une réponse à relire se range après celles en service, et devant les archivées.
#[tokio::test]
async fn ac_p4_t3_responses_to_review_listed_before_archived() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let one = |id: &str| {
        format!(r#"{{"id":"{id}","scope":"agents","origin":"fr","texts":[{{"lang":"fr","title":"{id}","body":"x"}}]}}"#)
    };
    let all = format!(r#"{{"format":1,"responses":[{},{},{}]}}"#, one("a"), one("b"), one("c"));
    desk.import(&all).await?.1?;
    let editor = desk.cap.edit_shared_responses();
    for (key, wanted) in [("a", ResponseState::Archived), ("c", ResponseState::Active)] {
        let id = desk.find(key).await?.id;
        responses::set_state(&mut desk.conn, Editor::Kb(&editor), id, wanted, at(1)?).await?;
    }
    let listed = responses::list(&mut desk.conn).await?;
    let order: Vec<(&str, ResponseState)> = listed.rows.iter().map(|r| (r.title.as_str(), r.state)).collect();
    assert_eq!(order, [("c", ResponseState::Active), ("b", ResponseState::ToReview), ("a", ResponseState::Archived)]);
    assert!(listed.rows.iter().all(|r| r.scope == ResponseScope::Agents));
    // Restaurée, elle revient à relire, jamais en service d'elle-même.
    let id = desk.find("a").await?.id;
    let editor = desk.cap.edit_shared_responses();
    for (seconds, now) in [(2, ResponseState::ToReview), (3, ResponseState::Active)] {
        let changed =
            responses::set_state(&mut desk.conn, Editor::Kb(&editor), id, ResponseState::Active, at(seconds)?);
        assert_eq!(changed.await?, Change::Changed);
        assert_eq!(desk.find("a").await?.state, now);
    }
    Ok(())
}

/// Refus nommés, bibliothèque pleine dite, et droit relu : sans lui, rien n'est repris.
#[tokio::test]
async fn ac_p4_t3_responses_refused_by_name() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let (report, _) = desk.import(r#"{"format":1,"responses":[{"id":"x"},{}]}"#).await?;
    assert_eq!(
        report.to_string(),
        "refusé : réponse n° 1 (x) : clé inconnue, manquante ou de mauvais type\n\
         refusé : réponse n° 2 : clé inconnue, manquante ou de mauvais type\n\
         0 repris, 0 déjà là, 2 refusé(s)"
    );
    sqlx::query(
        "INSERT INTO responses (title, scope, owner_id, source_lang, verified_at, created_at)
         SELECT 'R', 'agents', $1::uuid, 'fr', now(), now() FROM generate_series(2, $2)",
    )
    .bind(AGENT)
    .bind(i32::try_from(limits::RESPONSE_LIST_MAX)?)
    .execute(&pool)
    .await?;
    let (report, _) = desk.import(SAMPLE).await?;
    assert_eq!(
        report.to_string(),
        "refusé : réponse m-2 : la bibliothèque est pleine\n1 repris, 0 déjà là, 1 refusé(s)"
    );
    // Compte en cours de modification ailleurs : on le dit, rien n'est repris.
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM agents FOR UPDATE").execute(&mut *held).await?;
    assert_eq!(desk.import(SAMPLE).await?, (Report::default(), Err(ResponsesError::Busy)));
    // Une erreur de la base garde son code, pour le journal.
    sqlx::query("SET statement_timeout = '100ms'").execute(&mut *desk.conn).await?;
    let cut = Err(ResponsesError::Database { code: Some("57014".to_owned()) });
    assert_eq!(desk.import(SAMPLE).await?, (Report::default(), cut));
    sqlx::query("RESET statement_timeout").execute(&mut *desk.conn).await?;
    held.rollback().await?;
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&pool).await?;
    assert_eq!(desk.import(SAMPLE).await?, (Report::default(), Err(ResponsesError::Denied)));
    let bad = sqlx::query("UPDATE responses SET import_key = '.a' WHERE import_key = 'm-1'").execute(&pool).await;
    assert_eq!(sqlstate(bad)?.as_deref(), Some(CHECK_VIOLATION));
    // L'identifiant repris est fixe, même pour l'application.
    let changed = as_role(&mut desk.conn, "app_rw", "UPDATE responses SET import_key = 'x'").await?;
    assert_eq!(changed.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    Ok(())
}
