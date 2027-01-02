//! P1-T21f6 : captures d'écran d'une réponse type : envoyées, copiées, attachées, retirées. Données et images inventées.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::article_image::{ArticleImageFile, Refusal};
use domain::authz::{CanEditSharedResponses, CanReply, can_edit_shared_responses, can_reply};
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::{AgentId, ArticleImageId, Locale, ResponseId, Role, Timestamp, limits};
use sqlx::PgPool;
use store::article_images;
use store::articles::ArticlesError;
use store::response_images::{self, ImagesError, Sent};
use store::responses::{self, Editor, NewResponse, ResponseState, ResponsesError};
use testkit::bot::stored_image;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AISHA: &str = "0190a8f0-0000-7000-8000-00000000000a";
const BILAL: &str = "0190a8f0-0000-7000-8000-00000000000b";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000c";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

async fn agent(pool: &PgPool, id: &str, role: &str) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role)")
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    Ok(())
}

async fn replier(pool: &PgPool, id: &str) -> R<CanReply> {
    agent(pool, id, "agent").await?;
    Ok(can_reply(&testkit::active_principal(AgentId::parse(id)?, Role::Agent)?)?)
}

async fn admin(pool: &PgPool) -> R<CanEditSharedResponses> {
    agent(pool, ADMIN, "admin").await?;
    Ok(can_edit_shared_responses(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?)
}

async fn response(pool: &PgPool, editor: Editor<'_>, scope: ResponseScope) -> R<ResponseId> {
    let text = ResponseText::parse("Ouvrez les réglages.", TextKind::Common, &AllowedLinks::default())?;
    let new = NewResponse {
        title: ResponseTitle::parse("Ouvrir les réglages")?,
        scope,
        official: false,
        origin: Locale::parse("fr")?,
        original: Translation::new(text, None)?,
    };
    let mut conn = pool.acquire().await?;
    Ok(responses::create(&mut conn, editor, &new, now()?).await?)
}

/// Une image prête, de numéro `n`, envoyée par `author`.
async fn ready(pool: &PgPool, n: u8, author: &str, png: &[u8]) -> R<ArticleImageId> {
    let id = format!("0190a8f0-0000-7000-8000-0000000001{n:02}");
    stored_image(pool, &id, author, png, NOW).await?;
    Ok(ArticleImageId::parse(&id)?)
}

async fn journal(pool: &PgPool) -> R<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT action, details::text FROM audit.audit_log WHERE action LIKE 'response.image%' ORDER BY seq",
    )
    .fetch_all(pool)
    .await?)
}

/// AC-MACRO-12 : une capture envoyée attend sa copie ; prête, elle s'attache avec un nom propre, se relit et se retire.
#[tokio::test]
async fn ac_p1_t21_response_image_sent_attached_and_removed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = replier(&pool, AISHA).await?;
    let editor = Editor::Agent(&aisha);
    let id = response(&pool, editor, ResponseScope::Agents).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;

    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    let image = response_images::add(&mut conn, editor, id, &file, now()?).await?;
    assert_eq!(response_images::sent(&mut conn, editor, image).await?, Some(Sent::Pending));
    let early = response_images::attach(&mut conn, editor, id, image, "a.png").await;
    assert_eq!(early, Err(ImagesError::NotReady));
    sqlx::query("UPDATE article_images SET state = 'ready', source = NULL, png = 'copie', width = 3, height = 2, settled_at = now()")
        .execute(&pool)
        .await?;
    assert_eq!(response_images::sent(&mut conn, editor, image).await?, Some(Sent::Ready));
    assert_eq!(response_images::list(&mut conn, id).await?, [], "prête, pas attachée");
    assert_eq!(response_images::read(&mut conn, id, image).await?, None);

    response_images::attach(&mut conn, editor, id, image, "C:\\écran\u{202e}.JPG").await?;
    response_images::attach(&mut conn, editor, id, image, "autre.png").await?;
    let listed = response_images::list(&mut conn, id).await?;
    let shown: Vec<_> = listed.iter().map(|i| (i.id, i.name.as_str(), i.size)).collect();
    assert_eq!(shown, [(image, "écran.png", 5)], "une seule fois, nom nettoyé, type réel");
    let read = response_images::read(&mut conn, id, image).await?;
    assert_eq!(read, Some(("écran.png".to_owned(), b"copie".to_vec())));

    response_images::detach(&mut conn, editor, id, image).await?;
    response_images::detach(&mut conn, editor, id, image).await?;
    assert_eq!(response_images::list(&mut conn, id).await?, []);
    let said = |action: &str, n| (action.to_owned(), format!(r#"{{"images": {n}}}"#));
    assert_eq!(journal(&pool).await?, [said("response.image_added", 1), said("response.image_removed", 0)]);
    Ok(())
}

/// Qui ne peut pas modifier la réponse n'y ajoute ni n'en retire rien ; une réponse archivée ne change plus ; l'envoi d'un
/// autre ne s'attache pas.
#[tokio::test]
async fn ac_p1_t21_response_image_needs_the_right_to_edit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (aisha, bilal) = (replier(&pool, AISHA).await?, replier(&pool, BILAL).await?);
    let admin = admin(&pool).await?;
    let (owner, other, kb) = (Editor::Agent(&aisha), Editor::Agent(&bilal), Editor::Kb(&admin));
    let id = response(&pool, owner, ResponseScope::Agents).await?;
    let public = response(&pool, kb, ResponseScope::Public).await?;
    let mine = ready(&pool, 1, AISHA, b"un").await?;
    let theirs = ready(&pool, 2, BILAL, b"deux").await?;
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    let mut conn = pool.acquire().await?;
    response_images::attach(&mut conn, owner, id, mine, "un.png").await?;
    for (editor, response, image) in [(other, id, theirs), (owner, public, mine)] {
        let denied = Err(ResponsesError::Denied);
        let added = response_images::add(&mut conn, editor, response, &file, now()?).await;
        assert_eq!(added, Err(ImagesError::Response(ResponsesError::Denied)));
        let attached = response_images::attach(&mut conn, editor, response, image, "x.png").await;
        assert_eq!(attached, Err(ImagesError::Response(ResponsesError::Denied)));
        assert_eq!(response_images::detach(&mut conn, editor, response, mine).await, denied);
    }
    assert_eq!(response_images::sent(&mut conn, owner, theirs).await?, None);
    let stolen = response_images::attach(&mut conn, owner, id, theirs, "x.png").await;
    assert_eq!(stolen, Err(ImagesError::NotReady));

    responses::set_state(&mut conn, owner, id, ResponseState::Archived, now()?).await?;
    let archived = || Err(ImagesError::Response(ResponsesError::Archived));
    assert_eq!(response_images::add(&mut conn, owner, id, &file, now()?).await, archived());
    assert_eq!(response_images::attach(&mut conn, owner, id, mine, "x.png").await.map(|()| mine), archived());
    assert_eq!(response_images::detach(&mut conn, owner, id, mine).await, Err(ResponsesError::Archived));
    assert_eq!(response_images::list(&mut conn, id).await?.len(), 1);
    assert_eq!(journal(&pool).await?.len(), 1);
    Ok(())
}

/// Trois captures au plus, et jamais plus que ce qu'un email emporte.
#[tokio::test]
async fn ac_p1_t21_response_images_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = replier(&pool, AISHA).await?;
    let editor = Editor::Agent(&aisha);
    let id = response(&pool, editor, ResponseScope::Agents).await?;
    let mut conn = pool.acquire().await?;
    let half = limits::REPLY_FILES_TOTAL_MAX_BYTES / 2;
    let big = ready(&pool, 1, AISHA, &vec![1; half]).await?;
    let same = ready(&pool, 2, AISHA, &vec![2; half]).await?;
    let small = ready(&pool, 3, AISHA, b"x").await?;
    response_images::attach(&mut conn, editor, id, big, "1.png").await?;
    response_images::attach(&mut conn, editor, id, same, "2.png").await?;
    let heavy = response_images::attach(&mut conn, editor, id, small, "3.png").await;
    assert_eq!(heavy, Err(ImagesError::TooHeavy), "un octet de trop");
    assert_eq!(response_images::list(&mut conn, id).await?.len(), 2);

    response_images::detach(&mut conn, editor, id, big).await?;
    response_images::attach(&mut conn, editor, id, small, "3.png").await?;
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    response_images::add(&mut conn, editor, id, &file, now()?).await?;
    response_images::attach(&mut conn, editor, id, ready(&pool, 4, AISHA, b"y").await?, "4.png").await?;
    let fifth = ready(&pool, 5, AISHA, b"z").await?;
    assert_eq!(response_images::attach(&mut conn, editor, id, fifth, "5.png").await, Err(ImagesError::TooMany));
    assert_eq!(response_images::add(&mut conn, editor, id, &file, now()?).await, Err(ImagesError::TooMany));
    Ok(())
}

/// Refus de la copie et bibliothèque pleine sont rendus tels quels.
#[tokio::test]
async fn ac_p1_t21_response_image_refusals_reported() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = replier(&pool, AISHA).await?;
    let editor = Editor::Agent(&aisha);
    let id = response(&pool, editor, ResponseScope::Agents).await?;
    let mut conn = pool.acquire().await?;
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    let image = response_images::add(&mut conn, editor, id, &file, now()?).await?;
    sqlx::query(
        "UPDATE article_images SET state = 'refused', source = NULL, refusal = 'unreadable', settled_at = now()",
    )
    .execute(&pool)
    .await?;
    assert_eq!(response_images::sent(&mut conn, editor, image).await?, Some(Sent::Refused(Refusal::Unreadable)));
    assert_eq!(response_images::attach(&mut conn, editor, id, image, "x").await, Err(ImagesError::NotReady));
    sqlx::query(
        "INSERT INTO article_images (state, refusal, author_id, created_at, settled_at)
         SELECT 'refused', 'unreadable', $1::uuid, now(), now() FROM generate_series(1, $2)",
    )
    .bind(AISHA)
    .bind(i64::try_from(limits::ARTICLE_IMAGES_STORED_USUAL)?)
    .execute(&pool)
    .await?;
    let full = response_images::add(&mut conn, editor, id, &file, now()?).await;
    assert_eq!(full, Err(ImagesError::Library(ArticlesError::TooMany)));
    // P2-T58 : de la place en tout, mais plus pour cette personne.
    sqlx::query("UPDATE service_settings SET library_images = 3000").execute(&pool).await?;
    let own = response_images::add(&mut conn, editor, id, &file, now()?).await;
    assert_eq!(own, Err(ImagesError::Library(ArticlesError::TooManyOwn)));
    sqlx::query("ALTER TABLE response_images RENAME TO ailleurs").execute(&mut *conn).await?;
    let broken = response_images::add(&mut conn, editor, id, &file, now()?).await;
    assert!(matches!(broken, Err(ImagesError::Response(ResponsesError::Database { .. }))), "{broken:?}");
    Ok(())
}

/// La purge des images inutiles garde celles d'une réponse ; la base refuse d'en effacer une ; app_ro ne les lit pas.
#[tokio::test]
async fn ac_p1_t21_response_image_kept_by_the_purge() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = replier(&pool, AISHA).await?;
    let editor = Editor::Agent(&aisha);
    let id = response(&pool, editor, ResponseScope::Agents).await?;
    let (kept, left) = (ready(&pool, 1, AISHA, b"un").await?, ready(&pool, 2, AISHA, b"deux").await?);
    let mut conn = pool.acquire().await?;
    response_images::attach(&mut conn, editor, id, kept, "Version 2.5").await?;
    let name = response_images::list(&mut conn, id).await?.into_iter().next().map(|i| i.name);
    assert_eq!(name.as_deref(), Some("Version 2.5.png"), "un point n'est pas toujours une extension");
    let later = now()?.checked_add(limits::ARTICLE_IMAGE_UNUSED_AFTER)?;
    assert_eq!(article_images::purge_unused(&pool, later).await?, 1);
    assert_eq!(response_images::sent(&mut conn, editor, left).await?, None);
    assert_eq!(response_images::list(&mut conn, id).await?.len(), 1);
    assert_eq!(as_role(&mut conn, "app_rw", "DELETE FROM article_images").await?.as_deref(), Some("23503"));
    let unnamed = "INSERT INTO response_images SELECT response_id, (SELECT id FROM article_images WHERE id <> image_id), '' FROM response_images";
    ready(&pool, 3, AISHA, b"trois").await?;
    assert_eq!(as_role(&mut conn, "app_rw", unnamed).await?.as_deref(), Some(CHECK_VIOLATION), "sans nom");
    sqlx::query("DELETE FROM article_images WHERE id NOT IN (SELECT image_id FROM response_images)")
        .execute(&pool)
        .await?;
    let read = as_role(&mut conn, "app_ro", "SELECT 1 FROM response_images").await?;
    assert_eq!(read.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    response_images::detach(&mut conn, editor, id, kept).await?;
    assert_eq!(article_images::purge_unused(&pool, later).await?, 1, "retirée, elle s'efface");
    Ok(())
}

/// P2-T58 : une capture attachée à une réponse type compte pour la personne qui l'a envoyée, comme un envoi sans suite.
#[tokio::test]
async fn ac_p2_t58_response_images_counted_for_their_author() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("UPDATE service_settings SET person_images = 10").execute(&pool).await?;
    let (aisha, bilal) = (replier(&pool, AISHA).await?, replier(&pool, BILAL).await?);
    let editor = Editor::Agent(&aisha);
    let id = response(&pool, editor, ResponseScope::Agents).await?;
    let mut conn = pool.acquire().await?;
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    for n in 1..=9 {
        ready(&pool, n, AISHA, b"copie").await?;
    }
    let first = ready(&pool, 10, AISHA, b"copie").await?;
    response_images::attach(&mut conn, editor, id, first, "a.png").await?;
    let own = response_images::add(&mut conn, editor, id, &file, now()?).await;
    assert_eq!(own, Err(ImagesError::Library(ArticlesError::TooManyOwn)));
    let other = response(&pool, Editor::Agent(&bilal), ResponseScope::Agents).await?;
    assert!(response_images::add(&mut conn, Editor::Agent(&bilal), other, &file, now()?).await.is_ok());
    Ok(())
}
