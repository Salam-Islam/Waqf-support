//! P4-T1e : images du centre d'aide en base : envoi, bornes, image exigée à la publication, ce que voit le public.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::article::{ArticleBody, ArticleError, ArticleSlug, ArticleText, ArticleTitle, EditStep, PublishStep};
use domain::article_image::{ArticleImageFile, Refusal, address};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter, can_edit_help_center, can_publish_help_center};
use domain::rights::{Extra, Extras};
use domain::{AgentId, ArticleId, ArticleImageId, Locale, Role, Timestamp, limits};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::article_images::{self, ImageState, Open};
use store::articles::{self, ArticlesError, NewArticle, Place};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PUBLISHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const COLLEAGUE: &str = "0190a8f0-0000-7000-8000-0000000000bb";
const NOW: i64 = 1_798_000_000_000_001;
const FOREIGN_KEY: &str = "23503";
const SETTLED: &str = "23000";
const COPY: &[u8] = b"copie";
const HELP: Open = Open { help: true, bot: false };

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn file(bytes: usize) -> R<ArticleImageFile> {
    let mut content = b"GIF89a".to_vec();
    content.resize(bytes, 0);
    Ok(ArticleImageFile::parse(content)?)
}

fn text(body: &str) -> R<ArticleText> {
    Ok(ArticleText { title: ArticleTitle::parse("T")?, body: ArticleBody::parse(body)? })
}

/// Une personne qui écrit et publie, et un article en brouillon.
struct Desk {
    pool: PgPool,
    conn: PoolConnection<sqlx::Postgres>,
    editor: CanEditHelpCenter,
    publisher: CanPublishHelpCenter,
    article: ArticleId,
}

async fn desk(pool: &PgPool) -> R<Desk> {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(PUBLISHER)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_at)
         SELECT $1::uuid, g::agent_grant, now() FROM unnest(ARRAY['kb_edit', 'kb_publish']) AS g",
    )
    .bind(PUBLISHER)
    .execute(pool)
    .await?;
    let extras = Extras::from_list(&[Extra::EditHelpCenter, Extra::PublishHelpCenter]);
    let who = testkit::active_principal_with(AgentId::parse(PUBLISHER)?, Role::Agent, extras)?;
    let (editor, publisher) = (can_edit_help_center(&who)?, can_publish_help_center(&who)?);
    let mut conn = pool.acquire().await?;
    let (slug, locale) = (ArticleSlug::parse("a")?, Locale::parse("fr")?);
    let titles = [(locale, ArticleTitle::parse("C")?)];
    let collection = articles::create_collection(&mut conn, &publisher, &slug, &titles, now()?).await?;
    let new = NewArticle { place: Place::Original(collection), locale, slug, text: text("un")? };
    let article = articles::create(&mut conn, &editor, &new, now()?).await?;
    Ok(Desk { pool: pool.clone(), conn, editor, publisher, article })
}

impl Desk {
    async fn add(&mut self, bytes: usize) -> R<Result<ArticleImageId, ArticlesError>> {
        Ok(article_images::add(&mut self.conn, &self.editor.images(), &file(bytes)?, now()?).await)
    }
    async fn state(&mut self, id: ArticleImageId) -> R<Option<ImageState>> {
        Ok(article_images::state(&mut self.conn, &self.editor.images(), id).await?)
    }
    /// Une image déjà copiée.
    async fn ready(&mut self) -> R<ArticleImageId> {
        let id = self.add(6).await??;
        sqlx::query(
            "UPDATE article_images SET state = 'ready', source = NULL, png = $2, width = 3, height = 2, settled_at = now()
             WHERE id = $1::uuid",
        )
        .bind(id.as_uuid().to_string())
        .bind(COPY)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }
    async fn at(&mut self) -> R<(ArticleId, domain::Version)> {
        Ok((self.article, articles::get(&mut self.conn, self.article).await?.revision))
    }
    /// Écrit ce texte, le fait relire et le publie.
    async fn publish(&mut self, body: &str) -> R<Result<i32, ArticlesError>> {
        let at = self.at().await?;
        articles::revise(&mut self.conn, &self.editor, at, &text(body)?, None, now()?).await?;
        let at = self.at().await?;
        articles::edit_step(&mut self.conn, &self.editor, at, EditStep::Submit, now()?).await?;
        let at = self.at().await?;
        Ok(articles::publish(&mut self.conn, &self.publisher, at, now()?).await.map(|version| version.get()))
    }
    async fn public(&mut self, id: ArticleImageId) -> R<Option<Vec<u8>>> {
        Ok(article_images::for_public(&mut self.conn, id, HELP, now()?).await?)
    }
}

#[tokio::test]
async fn ac_p4_t1e_upload_waits_for_its_copy_and_is_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.add(42).await??;
    assert_eq!(desk.state(id).await?, Some(ImageState::Pending));
    assert_eq!(
        article_images::for_editor(&mut desk.conn, &desk.editor.images(), id).await?,
        None,
        "l'original n'est jamais montré"
    );
    let audited: (String, String, String) =
        sqlx::query_as("SELECT action, target, details::text FROM audit.audit_log WHERE action LIKE 'article_image.%'")
            .fetch_one(&pool)
            .await?;
    let target = format!("article_image:{}", id.as_uuid());
    assert_eq!(audited, ("article_image.added".into(), target, "{\"bytes\": 42}".into()));

    let ready = desk.ready().await?;
    assert_eq!(desk.state(ready).await?, Some(ImageState::Ready { width: 3, height: 2 }));
    assert_eq!(article_images::for_editor(&mut desk.conn, &desk.editor.images(), ready).await?.as_deref(), Some(COPY));
    sqlx::query("UPDATE article_images SET state = 'refused', source = NULL, refusal = 'too_heavy', settled_at = now() WHERE state = 'pending'")
        .execute(&pool)
        .await?;
    assert_eq!(desk.state(id).await?, Some(ImageState::Refused(Refusal::TooHeavy)));
    let unknown = ArticleImageId::parse(PUBLISHER)?;
    assert_eq!(desk.state(unknown).await?, None);
    assert_eq!(article_images::for_editor(&mut desk.conn, &desk.editor.images(), unknown).await?, None);
    Ok(())
}

#[tokio::test]
async fn ac_p4_t1e_publishing_requires_every_cited_image() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let (ready, waiting) = (desk.ready().await?, desk.add(6).await??);
    let unknown = ArticleImageId::parse(PUBLISHER)?;
    for wrong in [waiting, unknown] {
        let body = format!("![a]({}) ![b]({})", address(ready), address(wrong));
        assert_eq!(desk.publish(&body).await?, Err(ArticlesError::Image));
    }
    let many: String =
        (0..=limits::ARTICLE_IMAGES_MAX).map(|n| format!("/media/0190a8f0-0000-7000-8000-{:012x} ", n + 1)).collect();
    assert_eq!(desk.publish(&many).await?, Err(ArticlesError::Refused(ArticleError::TooManyImages)));
    let written: i64 = sqlx::query_scalar("SELECT count(*) FROM article_versions").fetch_one(&pool).await?;
    assert_eq!(written, 0, "une publication refusée n'écrit rien");

    assert_eq!(desk.publish(&format!("![a]({0}) ![b]({0})", address(ready))).await?, Ok(1));
    assert_eq!(desk.publish("sans image").await?, Ok(2));
    let links: Vec<(i32, String)> =
        sqlx::query_as("SELECT number, image_id::text FROM article_version_images").fetch_all(&pool).await?;
    assert_eq!(links, [(1, ready.as_uuid().to_string())]);
    Ok(())
}

/// Le public ne reçoit que les images de la version en ligne ; aucune image d'une version, même ancienne, ne s'efface.
#[tokio::test]
async fn ac_p4_t1e_public_sees_only_live_images() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let (first, second) = (desk.ready().await?, desk.ready().await?);
    assert_eq!(desk.public(first).await?, None, "jamais citée");
    desk.publish(&format!("![a]({})", address(first))).await??;
    assert_eq!(desk.public(first).await?.as_deref(), Some(COPY));
    assert_eq!(desk.public(second).await?, None);
    desk.publish(&format!("![a]({})", address(second))).await??;
    assert_eq!((desk.public(first).await?, desk.public(second).await?.is_some()), (None, true), "ancienne version");
    let at = desk.at().await?;
    articles::publish_step(&mut desk.conn, &desk.publisher, at, PublishStep::Unpublish, now()?).await?;
    assert_eq!(desk.public(second).await?, None, "article dépublié");
    let deleted = sqlx::query("DELETE FROM article_images WHERE id = $1::uuid").bind(first.as_uuid().to_string());
    assert_eq!(sqlstate(deleted.execute(&pool).await)?.as_deref(), Some(FOREIGN_KEY));
    Ok(())
}

/// Image effacée pendant que la publication la lie : la publication est refusée, jamais une page sans son image.
#[tokio::test]
async fn ac_p4_t1e_image_deleted_while_publishing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.ready().await?;
    let mut purge = pool.begin().await?;
    sqlx::query("DELETE FROM article_images").execute(&mut *purge).await?;
    let waiting = async {
        // La publication attend le verrou de l'image : l'effacement peut alors se terminer.
        for _ in 0..200 {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&pool)
            .await?;
            if blocked > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        purge.commit().await
    };
    let body = format!("![a]({})", address(id));
    let (published, purged) = tokio::join!(desk.publish(&body), waiting);
    purged?;
    assert_eq!(published?, Err(ArticlesError::Image));
    Ok(())
}

#[tokio::test]
async fn ac_p4_t1e_stored_images_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let fill = "INSERT INTO article_images (source, author_id, created_at)
                SELECT 'x', $1::uuid, now() FROM generate_series(1, $2)";
    sqlx::query("UPDATE service_settings SET person_images = 3000").execute(&pool).await?;
    // Chaque image en attente réserve la place de sa plus grande copie : 8 Mio, 256 fois dans 2 Gio.
    sqlx::query(fill).bind(PUBLISHER).bind(255).execute(&pool).await?;
    let max = limits::ARTICLE_IMAGE_MAX_BYTES;
    assert_eq!(desk.add(max).await?, Err(ArticlesError::TooMany), "10 Mio ne tiennent pas dans les 8 restants");
    assert_eq!(desk.add(limits::ARTICLE_IMAGE_COPY_MAX_BYTES + 1).await?, Err(ArticlesError::TooMany));
    sqlx::query("DELETE FROM article_images WHERE id = (SELECT min(id::text)::uuid FROM article_images)")
        .execute(&pool)
        .await?;
    assert!(desk.ready().await.is_ok() && desk.ready().await.is_ok());
    assert!(desk.add(6).await?.is_ok(), "une image prête ne compte que sa copie");
    assert_eq!(desk.add(6).await?, Err(ArticlesError::TooMany));

    sqlx::query("DELETE FROM article_images").execute(&pool).await?;
    sqlx::query(
        "INSERT INTO article_images (state, refusal, author_id, created_at, settled_at)
         SELECT 'refused', 'unreadable', $1::uuid, now(), now() FROM generate_series(1, $2)",
    )
    .bind(PUBLISHER)
    .bind(i32::try_from(limits::ARTICLE_IMAGES_STORED_USUAL - 1)?)
    .execute(&pool)
    .await?;
    assert!(desk.add(6).await?.is_ok());
    assert_eq!(desk.add(6).await?, Err(ArticlesError::TooMany));
    // P2-T58 : la place en tout se règle.
    sqlx::query("UPDATE service_settings SET library_images = 1001").execute(&pool).await?;
    assert!(desk.add(6).await?.is_ok());
    assert_eq!(desk.add(6).await?, Err(ArticlesError::TooMany));
    assert_eq!(article_images::held(&pool).await?, 1_001);
    Ok(())
}

/// `count` images refusées, que rien ne cite, envoyées par `author`.
async fn refused(pool: &PgPool, author: &str, count: i32) -> R {
    sqlx::query(
        "INSERT INTO article_images (state, refusal, author_id, created_at, settled_at)
         SELECT 'refused', 'unreadable', $1::uuid, now(), now() FROM generate_series(1, $2)",
    )
    .bind(author)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

/// P2-T58 : une personne garde au plus le nombre réglé d'images hors articles ; celles d'un article, même retirées de son texte après
/// une mise en ligne, et celles des collègues ne comptent pas.
#[tokio::test]
async fn ac_p2_t58_images_of_one_person_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *desk.conn).await?;
    sqlx::query("UPDATE service_settings SET person_images = 10").execute(&pool).await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'b@example.org', 'B', 'agent')")
        .bind(COLLEAGUE)
        .execute(&pool)
        .await?;
    refused(&pool, COLLEAGUE, 30).await?;
    refused(&pool, PUBLISHER, 8).await?;
    let (shown, kept) = (desk.ready().await?, desk.ready().await?);
    assert_eq!(desk.add(6).await?, Err(ArticlesError::TooManyOwn));
    assert_eq!(article_images::held(&pool).await?, 40, "rien n'est rangé");

    // Une image dans la copie de travail d'un article ne compte plus.
    let at = desk.at().await?;
    let body = text(&format!("![a]({}) ![b]({})", address(shown), address(kept)))?;
    articles::revise(&mut desk.conn, &desk.editor, at, &body, None, now()?).await?;
    assert!(desk.add(6).await?.is_ok() && desk.add(6).await?.is_ok());
    assert_eq!(desk.add(6).await?, Err(ArticlesError::TooManyOwn));
    // Retirée du texte, elle compte de nouveau ; celle d'une version publiée, non.
    desk.publish(&format!("![a]({})", address(shown))).await??;
    sqlx::query("DELETE FROM article_images WHERE state = 'pending'").execute(&pool).await?;
    sqlx::query("UPDATE articles SET body_md = 'sans image'").execute(&pool).await?;
    assert!(desk.add(6).await?.is_ok(), "huit refusées et une retirée");
    assert_eq!(desk.add(6).await?, Err(ArticlesError::TooManyOwn));

    // Un réglage illisible en base n'ouvre rien.
    // L'envoi refusé s'annule à la requête suivante de sa connexion : sans elle, son verrou bloquerait `ALTER TABLE`.
    sqlx::query("SELECT 1").execute(&mut *desk.conn).await?;
    sqlx::query("ALTER TABLE service_settings DROP CONSTRAINT service_settings_person_images_check")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE service_settings SET person_images = 0").execute(&pool).await?;
    assert_eq!(desk.add(6).await?, Err(ArticlesError::Corrupt));
    // Une panne de la base garde son code : ce n'est pas une donnée abîmée.
    sqlx::query("SELECT 1").execute(&mut *desk.conn).await?;
    sqlx::query("ALTER TABLE service_settings RENAME COLUMN person_images TO ailleurs").execute(&pool).await?;
    assert_eq!(desk.add(6).await?, Err(ArticlesError::Database { code: Some("42703".to_owned()) }));
    Ok(())
}

/// P2-T58 : deux envois au même moment, une seule place : un seul passe.
#[tokio::test]
async fn ac_p2_t58_two_uploads_at_once_share_one_place() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = desk(&pool).await?;
    sqlx::query("UPDATE service_settings SET person_images = 10").execute(&pool).await?;
    refused(&pool, PUBLISHER, 9).await?;
    let (mut one, mut two) = (pool.acquire().await?, pool.acquire().await?);
    let (images, file, at) = (desk.editor.images(), file(6)?, now()?);
    let (a, b) = tokio::join!(
        article_images::add(&mut one, &images, &file, at),
        article_images::add(&mut two, &images, &file, at)
    );
    assert!(a.is_ok() != b.is_ok(), "un seul passe : {a:?}, {b:?}");
    assert!([a.err(), b.err()].contains(&Some(ArticlesError::TooManyOwn)));
    assert_eq!(article_images::held(&pool).await?, 10);
    Ok(())
}

/// La base tient seule les règles : états cohérents, image traitée et lien d'une version figés, droits au plus juste.
#[tokio::test]
async fn ac_p4_t1e_database_rights_and_checks() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.ready().await?;
    desk.publish(&format!("![a]({})", address(id))).await??;
    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_owned());
    for sql in [
        "UPDATE article_images SET author_id = author_id",
        "UPDATE article_images SET created_at = now()",
        "UPDATE article_version_images SET number = 2",
        "DELETE FROM article_version_images",
        "TRUNCATE article_images CASCADE",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "{sql}");
    }
    for sql in ["SELECT 1 FROM article_images", "SELECT 1 FROM article_version_images"] {
        assert_eq!(as_role(&mut conn, "app_ro", sql).await?, denied, "{sql}");
    }
    for role in ["app_rw", "migrator"] {
        let state = as_role(&mut conn, role, "UPDATE article_images SET png = 'autre'").await?;
        assert_eq!(state.as_deref(), Some(SETTLED), "{role} : une image prête ne change plus");
    }
    desk.add(6).await??;
    for sql in [
        "UPDATE article_images SET source = NULL WHERE state = 'pending'",
        "UPDATE article_images SET png = 'a', width = 1, height = 1 WHERE state = 'pending'",
        "UPDATE article_images SET settled_at = now() WHERE state = 'pending'",
        "UPDATE article_images SET state = 'refused', source = NULL, settled_at = now() WHERE state = 'pending'",
        "UPDATE article_images SET state = 'ready', source = NULL, png = 'a', width = 1, settled_at = now() WHERE state = 'pending'",
        "UPDATE article_images SET state = 'ready', source = NULL, png = 'a', width = 1, height = 1601, settled_at = now() WHERE state = 'pending'",
        "UPDATE article_images SET state = 'ready', png = 'a', width = 1, height = 1, settled_at = now() WHERE state = 'pending'",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?.as_deref(), Some(CHECK_VIOLATION), "{sql}");
    }
    Ok(())
}
