//! P4-T1b : articles du centre d'aide en base (SPEC F-KB-2, F-KB-4) : versions publiées en ajout seul, conflit de
//! version, traductions liées et signalées, audit.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::article::{
    ArticleBody, ArticleError, ArticleSlug, ArticleState, ArticleText, ArticleTitle, ArticleVersion, EditStep,
    PublishStep,
};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter, can_edit_help_center, can_publish_help_center};
use domain::rights::{Extra, Extras};
use domain::{AgentId, ArticleId, CollectionId, Locale, Role, Timestamp, Version, limits};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::articles::{self, Article, ArticlesError, Link, NewArticle, Place};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WRITER: &str = "0190a8f0-0000-7000-8000-00000000000a";
const PUBLISHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const UNKNOWN: &str = "0190a8f0-0000-7000-8000-00000000000c";
const NOW: i64 = 1_798_000_000_000_001;
const FOREIGN_KEY: &str = "23503";

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn v(n: i64) -> R<ArticleVersion> {
    Ok(ArticleVersion::new(n)?)
}

fn rev(n: u64) -> R<Version> {
    Ok(Version::new(n)?)
}

fn text(title: &str, body: &str) -> R<ArticleText> {
    Ok(ArticleText { title: ArticleTitle::parse(title)?, body: ArticleBody::parse(body)? })
}

/// Une base avec une rédactrice (D13), un publieur (D13 et D14) et une collection.
struct Desk {
    conn: PoolConnection<sqlx::Postgres>,
    writer: CanEditHelpCenter,
    publisher: CanPublishHelpCenter,
    collection: CollectionId,
}

async fn desk(pool: &PgPool) -> R<Desk> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) SELECT id::uuid, id || '@example.org', 'A', 'agent'
         FROM unnest($1::text[]) AS id",
    )
    .bind(vec![WRITER, PUBLISHER])
    .execute(pool)
    .await?;
    let who = |id: &str, extras: &[Extra]| -> R<_> {
        Ok(testkit::active_principal_with(AgentId::parse(id)?, Role::Agent, Extras::from_list(extras))?)
    };
    let writer = can_edit_help_center(&who(WRITER, &[Extra::EditHelpCenter])?)?;
    let publisher = can_publish_help_center(&who(PUBLISHER, &[Extra::EditHelpCenter, Extra::PublishHelpCenter])?)?;
    let mut conn = pool.acquire().await?;
    let titles = [(Locale::parse("fr")?, ArticleTitle::parse("Débuter")?)];
    let collection =
        articles::create_collection(&mut conn, &publisher, &ArticleSlug::parse("debuter")?, &titles).await?;
    Ok(Desk { conn, writer, publisher, collection })
}

impl Desk {
    async fn create(&mut self, place: Place, lang: &str, slug: &str) -> R<Result<ArticleId, ArticlesError>> {
        let new =
            NewArticle { place, locale: Locale::parse(lang)?, slug: ArticleSlug::parse(slug)?, text: text("T", "un")? };
        Ok(articles::create(&mut self.conn, &self.writer, &new, now()?).await)
    }
    async fn original(&mut self, slug: &str) -> R<ArticleId> {
        Ok(self.create(Place::Original(self.collection), "fr", slug).await??)
    }
    async fn get(&mut self, id: ArticleId) -> R<Article> {
        Ok(articles::get(&mut self.conn, id).await?)
    }
    /// Remplace le texte à la dernière révision.
    async fn write(&mut self, id: ArticleId, body: &str, source: Option<i64>) -> R<Result<Version, ArticlesError>> {
        let at = (id, self.get(id).await?.revision);
        let source = source.map(v).transpose()?;
        Ok(articles::revise(&mut self.conn, &self.writer, at, &text("T", body)?, source, now()?).await)
    }
    async fn edit_step(&mut self, id: ArticleId, step: EditStep) -> R<Result<Version, ArticlesError>> {
        let at = (id, self.get(id).await?.revision);
        Ok(articles::edit_step(&mut self.conn, &self.writer, at, step, now()?).await)
    }
    async fn publish_step(&mut self, id: ArticleId, step: PublishStep) -> R<Result<Version, ArticlesError>> {
        let at = (id, self.get(id).await?.revision);
        Ok(articles::publish_step(&mut self.conn, &self.publisher, at, step, now()?).await)
    }
    /// Relecture puis publication de la copie de travail.
    async fn publish(&mut self, id: ArticleId) -> R<ArticleVersion> {
        self.edit_step(id, EditStep::Submit).await??;
        let at = (id, self.get(id).await?.revision);
        Ok(articles::publish(&mut self.conn, &self.publisher, at, now()?).await?)
    }
}

async fn audit(pool: &PgPool) -> R<Vec<(String, String, serde_json::Value)>> {
    let rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT action, target, details::text FROM audit.audit_log ORDER BY seq")
            .fetch_all(pool)
            .await?;
    rows.into_iter().map(|(a, t, d)| Ok((a, t, serde_json::from_str(&d)?))).collect()
}

/// F-KB-2 : brouillon, relecture, publication, correction, nouvelle version ; le public garde la version 1 pendant la
/// correction ; chaque geste est au journal, sans texte.
#[tokio::test]
async fn ac_p4_t1b_article_life_cycle_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("changer-l-heure").await?;
    let created = desk.get(id).await?;
    assert_eq!((created.state, created.revision), (ArticleState::Draft { live: None }, Version::INITIAL));
    assert_eq!((created.link, created.collection), (Link::Original, desk.collection));
    assert_eq!((created.locale.as_str(), created.slug.as_str()), ("fr", "changer-l-heure"));
    assert_eq!((created.id, created.author, created.text), (id, AgentId::parse(WRITER)?, text("T", "un")?));

    assert_eq!(desk.publish(id).await?, v(1)?);
    assert_eq!(desk.get(id).await?.state, ArticleState::Published { live: v(1)? });
    assert_eq!(desk.write(id, "deux", None).await?, Ok(rev(3)?));
    let edited = desk.get(id).await?;
    assert_eq!((edited.state, edited.revision), (ArticleState::Draft { live: Some(v(1)?) }, rev(3)?));
    assert_eq!(edited.text, text("T", "deux")?);
    desk.edit_step(id, EditStep::Submit).await??;
    desk.edit_step(id, EditStep::SendBack).await??;
    assert_eq!(desk.publish(id).await?, v(2)?);

    for (n, body) in [(1, "un"), (2, "deux")] {
        let version = articles::version(&mut desk.conn, id, v(n)?).await?.ok_or("version absente")?;
        assert_eq!((version.text, version.source), (text("T", body)?, None));
        assert_eq!((version.author, version.reviewed_by), (AgentId::parse(WRITER)?, Some(AgentId::parse(PUBLISHER)?)));
    }
    assert_eq!(articles::version(&mut desk.conn, id, v(3)?).await?, None);

    // Dépublié, archivé, restauré : jamais de retour direct en ligne, et le numéro suivant ne se répète pas.
    desk.publish_step(id, PublishStep::Unpublish).await??;
    assert_eq!(desk.get(id).await?.state, ArticleState::Draft { live: None });
    desk.publish_step(id, PublishStep::Archive).await??;
    assert_eq!(desk.get(id).await?.state, ArticleState::Archived);
    assert_eq!(desk.write(id, "trois", None).await?, Err(ArticlesError::Refused(ArticleError::State)));
    desk.publish_step(id, PublishStep::Restore).await??;
    assert_eq!(desk.publish(id).await?, v(3)?);

    let target = format!("article:{}", id.as_uuid());
    let log = audit(&pool).await?;
    let actions: Vec<&str> = log.iter().filter(|(_, t, _)| *t == target).map(|(a, _, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "article.created",
            "article.submitted",
            "article.published",
            "article.revised",
            "article.submitted",
            "article.sent_back",
            "article.submitted",
            "article.published",
            "article.unpublished",
            "article.archived",
            "article.restored",
            "article.submitted",
            "article.published",
        ]
    );
    let details =
        |action: &str| log.iter().filter(|(a, _, _)| a == action).map(|(_, _, d)| d.clone()).collect::<Vec<_>>();
    assert_eq!(details("article.published"), [1, 2, 3].map(|n| serde_json::json!({ "version": n })));
    assert_eq!(details("article.created"), [serde_json::json!({ "translation": false })]);
    assert_eq!(log[0].1, format!("kb_collection:{}", desk.collection.as_uuid()));
    assert_eq!(log[0].0, "kb_collection.created");
    let at: Vec<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM created_at) * 1000000)::bigint FROM article_versions
         UNION SELECT (extract(epoch FROM updated_at) * 1000000)::bigint FROM articles",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(at, [NOW]);
    Ok(())
}

/// Un geste fait sur une révision périmée est refusé, quel qu'il soit : rien n'est écrasé, publié ni audité.
#[tokio::test]
async fn ac_p4_t1b_stale_revision_rejected_without_loss() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    desk.write(id, "gardé", None).await??;
    desk.edit_step(id, EditStep::Submit).await??;
    let (before, logged) = (desk.get(id).await?, audit(&pool).await?.len());
    for stale in [rev(1)?, rev(3)?] {
        let (at, conn) = ((id, stale), &mut desk.conn);
        let conflict = Err(ArticlesError::Conflict);
        assert_eq!(articles::revise(conn, &desk.writer, at, &text("T", "perdu")?, None, now()?).await, conflict);
        assert_eq!(articles::edit_step(conn, &desk.writer, at, EditStep::SendBack, now()?).await, conflict);
        assert_eq!(articles::publish_step(conn, &desk.publisher, at, PublishStep::Archive, now()?).await, conflict);
        assert_eq!(articles::publish(conn, &desk.publisher, at, now()?).await, Err(ArticlesError::Conflict));
    }
    assert_eq!(desk.get(id).await?, before);
    assert_eq!(audit(&pool).await?.len(), logged);
    assert_eq!(articles::version(&mut desk.conn, id, v(1)?).await?, None);
    Ok(())
}

/// Deux personnes enregistrent en même temps depuis la même révision : une seule passe.
#[tokio::test]
async fn ac_p4_t1b_concurrent_writes_keep_one() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    let (mut one, mut two) = (pool.acquire().await?, pool.acquire().await?);
    let (first, second, at, when) = (text("T", "A")?, text("T", "B")?, (id, Version::INITIAL), now()?);
    let (a, b) = tokio::join!(
        articles::revise(&mut one, &desk.writer, at, &first, None, when),
        articles::revise(&mut two, &desk.writer, at, &second, None, when),
    );
    let kept = match (a, b) {
        (Ok(_), Err(ArticlesError::Conflict)) => first,
        (Err(ArticlesError::Conflict), Ok(_)) => second,
        other => return Err(format!("{other:?}").into()),
    };
    assert_eq!(desk.get(id).await?.text, kept);
    Ok(())
}

/// Un article verrouillé trop longtemps par une autre écriture est « occupé », sans attendre sans fin.
#[tokio::test]
async fn ac_p4_t1b_locked_article_is_busy() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM articles FOR UPDATE").execute(&mut *held).await?;
    assert_eq!(desk.edit_step(id, EditStep::Submit).await?, Err(ArticlesError::Busy));
    Ok(())
}

/// F-KB-4 : une traduction est signalée quand l'original publié change de texte, pas tant qu'il est en brouillon ;
/// la corriger sans la mettre à jour la laisse signalée ; un retour à l'ancien texte la remet à jour.
#[tokio::test]
async fn ac_p4_t1b_translations_flagged_when_original_changes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let fr = desk.original("heure").await?;
    let to_v1 = Place::Translation { of: fr, source: v(1)? };
    assert_eq!(desk.create(to_v1, "ar", "heure").await?, Err(ArticlesError::Source), "original jamais publié");
    desk.publish(fr).await?;
    let ar = desk.create(to_v1, "ar", "heure").await??;
    let en = desk.create(to_v1, "en", "time").await??;
    let link = |source: i64, late: bool| -> R<Link> { Ok(Link::Translation { of: fr, source: v(source)?, late }) };
    assert_eq!(desk.get(ar).await?.link, link(1, false)?);
    assert_eq!(desk.get(ar).await?.collection, desk.collection);

    desk.write(fr, "deux", None).await??;
    assert_eq!(desk.get(ar).await?.link, link(1, false)?, "le brouillon de l'original ne signale rien");
    desk.publish(fr).await?;
    let group = articles::group(&mut desk.conn, en).await?;
    let langs: Vec<_> = group.iter().map(|a| (a.id, a.link)).collect();
    assert_eq!(langs, [(fr, Link::Original), (ar, link(1, true)?), (en, link(1, true)?)]);

    desk.write(ar, "faute corrigée", Some(1)).await??;
    assert_eq!(desk.get(ar).await?.link, link(1, true)?);
    desk.write(ar, "mise à jour", Some(2)).await??;
    assert_eq!(desk.get(ar).await?.link, link(2, false)?);
    assert_eq!(desk.write(ar, "x", Some(1)).await?, Err(ArticlesError::Source), "ni la dernière ni celle citée");
    assert_eq!(desk.write(ar, "x", None).await?, Err(ArticlesError::Source));
    assert_eq!(desk.write(fr, "x", Some(2)).await?, Err(ArticlesError::Source), "un original ne cite rien");

    desk.publish(ar).await?;
    assert_eq!(articles::version(&mut desk.conn, ar, v(1)?).await?.and_then(|p| p.source), Some(v(2)?));
    desk.write(fr, "un", None).await??;
    desk.publish(fr).await?;
    assert_eq!(desk.get(en).await?.link, link(1, false)?, "texte d'avant revenu");
    assert_eq!(desk.get(ar).await?.link, link(2, true)?);

    // Une traduction de traduction, un original archivé ou inconnu : refusés.
    let of_ar = Place::Translation { of: ar, source: v(1)? };
    assert_eq!(desk.create(of_ar, "de", "zeit").await?, Err(ArticlesError::Source));
    let unknown = Place::Translation { of: ArticleId::parse(UNKNOWN)?, source: v(1)? };
    assert_eq!(desk.create(unknown, "de", "zeit").await?, Err(ArticlesError::UnknownArticle));
    desk.publish_step(fr, PublishStep::Archive).await??;
    let late = Place::Translation { of: fr, source: v(3)? };
    assert_eq!(desk.create(late, "de", "zeit").await?, Err(ArticlesError::Refused(ArticleError::State)));
    Ok(())
}

#[tokio::test]
async fn ac_p4_t1b_addresses_and_languages_unique() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let fr = desk.original("a").await?;
    let place = Place::Original(desk.collection);
    assert_eq!(desk.create(place, "fr", "a").await?, Err(ArticlesError::SlugTaken));
    desk.create(place, "en", "a").await??;
    desk.publish(fr).await?;
    let translation = Place::Translation { of: fr, source: v(1)? };
    assert_eq!(desk.create(translation, "fr", "b").await?, Err(ArticlesError::LanguageTaken));
    let nowhere = Place::Original(CollectionId::parse(UNKNOWN)?);
    assert_eq!(desk.create(nowhere, "fr", "c").await?, Err(ArticlesError::UnknownCollection));
    assert_eq!(articles::get(&mut desk.conn, ArticleId::parse(UNKNOWN)?).await, Err(ArticlesError::UnknownArticle));

    let title = ArticleTitle::parse("B")?;
    let slug = ArticleSlug::parse("debuter")?;
    let titles = [(Locale::parse("fr")?, title.clone())];
    let twice = articles::create_collection(&mut desk.conn, &desk.publisher, &slug, &titles).await;
    assert_eq!(twice, Err(ArticlesError::SlugTaken));
    let empty = articles::create_collection(&mut desk.conn, &desk.publisher, &ArticleSlug::parse("b")?, &[]).await;
    assert_eq!(empty, Err(ArticlesError::Refused(ArticleError::Title)));
    let titles: String = sqlx::query_scalar("SELECT titles->>'fr' FROM kb_collections").fetch_one(&pool).await?;
    assert_eq!(titles, "Débuter");
    Ok(())
}

/// Bornes : langues par article et collections, à la valeur exacte.
#[tokio::test]
async fn ac_p4_t1b_languages_and_collections_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let fr = desk.original("a").await?;
    desk.publish(fr).await?;
    let place = Place::Translation { of: fr, source: v(1)? };
    let codes = (b'a'..=b'z').map(|c| format!("x{}", char::from(c))).chain(["ya", "yb", "yc"].map(String::from));
    for code in codes {
        desk.create(place, &code, "a").await??;
    }
    assert_eq!(articles::group(&mut desk.conn, fr).await?.len(), limits::ARTICLE_LANGUAGES_MAX);
    assert_eq!(desk.create(place, "yd", "a").await?, Err(ArticlesError::TooMany));

    let titles = [(Locale::parse("fr")?, ArticleTitle::parse("B")?)];
    for n in 1..=limits::KB_COLLECTIONS_MAX {
        let slug = ArticleSlug::parse(&format!("c-{n}"))?;
        let made = articles::create_collection(&mut desk.conn, &desk.publisher, &slug, &titles).await;
        assert_eq!(made.err(), (n == limits::KB_COLLECTIONS_MAX).then_some(ArticlesError::TooMany), "{n}");
    }
    let many: Vec<_> = (0..=limits::ARTICLE_LANGUAGES_MAX).flat_map(|_| titles.clone()).collect();
    let made = articles::create_collection(&mut desk.conn, &desk.publisher, &ArticleSlug::parse("z")?, &many).await;
    assert_eq!(made, Err(ArticlesError::TooMany));
    Ok(())
}

/// La base elle-même : une version publiée ne se modifie ni ne se supprime par l'application, rien ne se supprime,
/// l'adresse, la langue et le groupe sont fixes ; `app_ro` ne lit pas les brouillons.
#[tokio::test]
async fn ac_p4_t1b_published_versions_immutable_for_app() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    desk.publish(id).await?;
    for sql in [
        "UPDATE article_versions SET body_md = 'autre'",
        "UPDATE article_versions SET number = 9",
        "DELETE FROM article_versions",
        "TRUNCATE article_versions CASCADE",
        "DELETE FROM articles",
        "UPDATE articles SET slug = 'b'",
        "UPDATE articles SET locale = 'en'",
        "UPDATE articles SET translation_group = uuidv7()",
        "DELETE FROM kb_collections",
        "UPDATE kb_collections SET titles = '{\"fr\": \"x\"}'",
    ] {
        assert_eq!(as_role(&mut desk.conn, "app_rw", sql).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE), "{sql}");
    }
    let read = as_role(&mut desk.conn, "app_ro", "SELECT title FROM articles").await?;
    assert_eq!(read.as_deref(), Some(INSUFFICIENT_PRIVILEGE));

    // Avec ses seuls droits, l'application fait tous les gestes.
    sqlx::query("SET ROLE app_rw").execute(&mut *desk.conn).await?;
    let en = desk.create(Place::Translation { of: id, source: v(1)? }, "en", "a").await??;
    desk.write(en, "two", Some(1)).await??;
    desk.publish(en).await?;
    desk.publish_step(en, PublishStep::Unpublish).await??;
    let titles = [(Locale::parse("fr")?, ArticleTitle::parse("B")?)];
    articles::create_collection(&mut desk.conn, &desk.publisher, &ArticleSlug::parse("b")?, &titles).await?;
    sqlx::query("RESET ROLE").execute(&mut *desk.conn).await?;
    Ok(())
}

/// Les états impossibles sont refusés par la base, même hors du code.
#[tokio::test]
async fn ac_p4_t1b_impossible_states_refused_by_database() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let fr = desk.original("a").await?;
    desk.publish(fr).await?;
    desk.create(Place::Translation { of: fr, source: v(1)? }, "en", "a").await??;
    for (sql, code) in [
        ("UPDATE articles SET live_version = NULL WHERE locale = 'fr'", CHECK_VIOLATION),
        ("UPDATE articles SET status = 'archived' WHERE locale = 'fr'", CHECK_VIOLATION),
        ("UPDATE articles SET live_version = 2 WHERE locale = 'fr'", FOREIGN_KEY),
        ("UPDATE articles SET source_version = 1 WHERE locale = 'fr'", CHECK_VIOLATION),
        ("UPDATE articles SET source_version = NULL WHERE locale = 'en'", CHECK_VIOLATION),
        ("UPDATE articles SET source_version = 2 WHERE locale = 'en'", FOREIGN_KEY),
        ("UPDATE articles SET translation_group = (SELECT id FROM articles WHERE locale = 'en') WHERE locale = 'fr'", CHECK_VIOLATION),
        (
            "INSERT INTO articles (collection_id, translation_group, locale, slug, title, body_md, source_version, author_id, updated_at)
             SELECT collection_id, id, 'de', 'a', 'T', 'x', 1, author_id, now() FROM articles WHERE locale = 'en'",
            FOREIGN_KEY,
        ),
        ("UPDATE article_versions SET reviewed_by = author_id", CHECK_VIOLATION),
    ] {
        assert_eq!(sqlstate(sqlx::query(sql).execute(&pool).await)?.as_deref(), Some(code), "{sql}");
    }
    Ok(())
}

/// Une ligne abîmée hors du code est dite illisible, jamais corrigée en silence.
#[tokio::test]
async fn ac_p4_t1b_corrupt_row_reported() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    desk.publish(id).await?;
    for sql in ["UPDATE article_versions SET title = ' T'", "UPDATE articles SET body_md = E'a\\r\\nb'"] {
        sqlx::query(sql).execute(&pool).await?;
    }
    assert_eq!(articles::version(&mut desk.conn, id, v(1)?).await, Err(ArticlesError::Corrupt));
    assert_eq!(articles::get(&mut desk.conn, id).await, Err(ArticlesError::Corrupt));
    Ok(())
}

/// La personne qui publie son propre texte n'est pas notée comme relecteur.
#[tokio::test]
async fn ac_p4_t1b_self_published_has_no_reviewer() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    let both = Extras::from_list(&[Extra::EditHelpCenter, Extra::PublishHelpCenter]);
    let me = AgentId::parse(PUBLISHER)?;
    let editor = can_edit_help_center(&testkit::active_principal_with(me, Role::Agent, both)?)?;
    articles::revise(&mut desk.conn, &editor, (id, Version::INITIAL), &text("T", "à moi")?, None, now()?).await?;
    desk.publish(id).await?;
    let version = articles::version(&mut desk.conn, id, v(1)?).await?.ok_or("version absente")?;
    assert_eq!((version.author, version.reviewed_by), (me, None));
    Ok(())
}
