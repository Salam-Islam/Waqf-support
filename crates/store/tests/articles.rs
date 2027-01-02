//! P4-T1b : articles du centre d'aide en base (SPEC F-KB-2, F-KB-4) : versions publiées en ajout seul, conflit de
//! version, traductions liées et signalées, audit. P4-T1c : métadonnées et rangement (F-KB-3).

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::article::{
    ArticleBody, ArticleError, ArticleSlug, ArticleState, ArticleText, ArticleTitle, ArticleVersion, EditStep,
    PublishStep,
};
use domain::article_info::{AppRange, ArticleInfo, Authority, Codes, Validity};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter, can_edit_help_center, can_publish_help_center};
use domain::rights::{Extra, Extras};
use domain::{AgentId, ArticleId, CollectionId, Locale, Role, Timestamp, Version, limits};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::article_shelf;
use store::articles::{self, Article, ArticlesError, Freshness, History, Link, NewArticle, Person, Place, VersionLine};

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
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_at)
         SELECT a::uuid, g::agent_grant, now() FROM (VALUES ($1, 'kb_edit'), ($2, 'kb_edit'), ($2, 'kb_publish')) AS v (a, g)",
    )
    .bind(WRITER)
    .bind(PUBLISHER)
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
        articles::create_collection(&mut conn, &publisher, &ArticleSlug::parse("debuter")?, &titles, now()?).await?;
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
    async fn describe(&mut self, id: ArticleId, info: &ArticleInfo) -> R<Result<Version, ArticlesError>> {
        let at = (id, self.get(id).await?.revision);
        Ok(article_shelf::describe(&mut self.conn, &self.writer, at, info, now()?).await)
    }
    async fn relocate(&mut self, id: ArticleId, to: CollectionId, slug: &str) -> R<Result<Version, ArticlesError>> {
        let (at, slug) = ((id, self.get(id).await?.revision), ArticleSlug::parse(slug)?);
        Ok(article_shelf::relocate(&mut self.conn, &self.writer, at, (to, &slug), now()?).await)
    }
    async fn collection(&mut self, slug: &str) -> R<CollectionId> {
        let (slug, titles) = (ArticleSlug::parse(slug)?, [(Locale::parse("fr")?, ArticleTitle::parse("B")?)]);
        Ok(articles::create_collection(&mut self.conn, &self.publisher, &slug, &titles, now()?).await?)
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
        sqlx::query_as("SELECT action, coalesce(target, ''), details::text FROM audit.audit_log ORDER BY seq")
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
    let link = |source: i64, late: bool| -> R<Link> {
        let freshness = if late { Freshness::Late } else { Freshness::UpToDate };
        Ok(Link::Translation { of: fr, source: v(source)?, freshness })
    };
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
    // Retirer l'original laisse la traduction en ligne, et la signale.
    let online = desk.get(ar).await?.state;
    for step in [PublishStep::Unpublish, PublishStep::Archive] {
        desk.publish_step(fr, step).await??;
        let article = desk.get(ar).await?;
        // Son texte avait changé aussi : les deux sont dits.
        let freshness = Freshness::LateAndWithdrawn;
        assert_eq!((article.state, article.link), (online, Link::Translation { of: fr, source: v(2)?, freshness }));
    }
    desk.write(ar, "mise à jour", Some(3)).await??;
    let withdrawn = Link::Translation { of: fr, source: v(3)?, freshness: Freshness::OriginalWithdrawn };
    assert_eq!(desk.get(ar).await?.link, withdrawn, "texte repris");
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

    assert_eq!(articles::group(&mut desk.conn, ArticleId::parse(UNKNOWN)?).await, Err(ArticlesError::UnknownArticle));

    let title = ArticleTitle::parse("B")?;
    let slug = ArticleSlug::parse("debuter")?;
    let titles = [(Locale::parse("fr")?, title.clone())];
    let twice = articles::create_collection(&mut desk.conn, &desk.publisher, &slug, &titles, now()?).await;
    assert_eq!(twice, Err(ArticlesError::SlugTaken));
    // P4-T2b : `/{langue}/search` est la recherche publique.
    let search = ArticleSlug::parse(domain::article::SEARCH_SLUG)?;
    let hidden = articles::create_collection(&mut desk.conn, &desk.publisher, &search, &titles, now()?).await;
    assert_eq!(hidden, Err(ArticlesError::SlugTaken));
    let empty =
        articles::create_collection(&mut desk.conn, &desk.publisher, &ArticleSlug::parse("b")?, &[], now()?).await;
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
        let made = articles::create_collection(&mut desk.conn, &desk.publisher, &slug, &titles, now()?).await;
        assert_eq!(made.err(), (n == limits::KB_COLLECTIONS_MAX).then_some(ArticlesError::TooMany), "{n}");
    }
    let many: Vec<_> = (0..=limits::ARTICLE_LANGUAGES_MAX).flat_map(|_| titles.clone()).collect();
    let made =
        articles::create_collection(&mut desk.conn, &desk.publisher, &ArticleSlug::parse("z")?, &many, now()?).await;
    assert_eq!(made, Err(ArticlesError::TooMany));
    Ok(())
}

/// La base elle-même : une version publiée ne se modifie ni ne se supprime par l'application, rien ne se supprime,
/// la langue et le groupe sont fixes ; `app_ro` ne lit pas les brouillons.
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
        "UPDATE articles SET locale = 'en'",
        "UPDATE articles SET translation_group = uuidv7()",
        "DELETE FROM kb_collections",
        "UPDATE kb_collections SET slug = 'x'",
        "UPDATE article_versions SET authority = 'official'",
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
    articles::create_collection(&mut desk.conn, &desk.publisher, &ArticleSlug::parse("b")?, &titles, now()?).await?;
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
        ("UPDATE article_versions SET title = E'a\\nb'", CHECK_VIOLATION),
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

/// Un geste public relit le compte et le droit de son auteur : désactivé, droit retiré ou échu, il est refusé, même avec
/// une capacité obtenue avant. Un administrateur publie d'office.
#[tokio::test]
async fn ac_p4_t1b_public_gesture_rechecks_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    let revision = desk.edit_step(id, EditStep::Submit).await??;
    let (when, logged) = (now()?, audit(&pool).await?.len());
    for (lose, back) in [
        ("UPDATE agents SET disabled_at = now()", "UPDATE agents SET disabled_at = NULL"),
        ("UPDATE agents SET role = 'viewer'", "UPDATE agents SET role = 'agent'"),
        (
            "DELETE FROM agent_grants WHERE grant_name = 'kb_publish'",
            "INSERT INTO agent_grants (agent_id, grant_name, granted_at)
             SELECT id, 'kb_publish', now() FROM agents WHERE id::text LIKE '%b'",
        ),
    ] {
        sqlx::query(lose).execute(&pool).await?;
        let (conn, cap, at) = (&mut desk.conn, &desk.publisher, (id, revision));
        assert_eq!(articles::publish(conn, cap, at, when).await, Err(ArticlesError::Denied), "{lose}");
        let archived = articles::publish_step(conn, cap, at, PublishStep::Archive, when).await;
        assert_eq!(archived, Err(ArticlesError::Denied), "{lose}");
        let titles = [(Locale::parse("fr")?, ArticleTitle::parse("B")?)];
        let made = articles::create_collection(conn, cap, &ArticleSlug::parse("b")?, &titles, when).await;
        assert_eq!(made, Err(ArticlesError::Denied), "{lose}");
        // Sur la même connexion : l'annulation de la transaction refusée (et son verrou) n'y part qu'à l'usage suivant.
        sqlx::query(back).execute(&mut **conn).await?;
    }
    assert_eq!(audit(&pool).await?.len(), logged);
    // Promue administratrice, sans droit en plus.
    sqlx::query("DELETE FROM agent_grants").execute(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'admin'").execute(&pool).await?;
    let done = articles::publish(&mut desk.conn, &desk.publisher, (id, revision), when).await;
    assert_eq!(done, Ok(v(1)?));
    Ok(())
}

/// Deux créations simultanées à une place de la borne : une seule passe.
#[tokio::test]
async fn ac_p4_t1b_collection_bound_exact_under_concurrency() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = desk(&pool).await?;
    sqlx::query(
        "INSERT INTO kb_collections (slug, titles) SELECT 'x' || n, '{\"fr\": \"X\"}' FROM generate_series(1, $1) n",
    )
    .bind(i32::try_from(limits::KB_COLLECTIONS_MAX)? - 2)
    .execute(&pool)
    .await?;
    let titles = [(Locale::parse("fr")?, ArticleTitle::parse("B")?)];
    let (one, two, when) = (ArticleSlug::parse("one")?, ArticleSlug::parse("two")?, now()?);
    let (mut first, mut second) = (pool.acquire().await?, pool.acquire().await?);
    let (a, b) = tokio::join!(
        articles::create_collection(&mut first, &desk.publisher, &one, &titles, when),
        articles::create_collection(&mut second, &desk.publisher, &two, &titles, when),
    );
    assert!(
        matches!((&a, &b), (Ok(_), Err(ArticlesError::TooMany)) | (Err(ArticlesError::TooMany), Ok(_))),
        "{a:?} {b:?}"
    );
    Ok(())
}

/// Bornes des articles et des versions d'un article, à la valeur exacte.
#[tokio::test]
async fn ac_p4_t1b_articles_and_versions_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    desk.publish(id).await?;
    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT article_id, n, title, body_md, author_id, created_at FROM article_versions, generate_series(2, $1) n",
    )
    .bind(limits::ARTICLE_VERSIONS_MAX - 1)
    .execute(&pool)
    .await?;
    desk.write(id, "avant-dernier", None).await??;
    assert_eq!(desk.publish(id).await?.get(), limits::ARTICLE_VERSIONS_MAX);
    desk.write(id, "de trop", None).await??;
    let revision = desk.edit_step(id, EditStep::Submit).await??;
    let refused = articles::publish(&mut desk.conn, &desk.publisher, (id, revision), now()?).await;
    assert_eq!(refused, Err(ArticlesError::TooMany));

    sqlx::query(
        "INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT n.id, a.collection_id, n.id, 'fr', 'x' || n.i, 'T', 'x', a.author_id, now()
         FROM articles a, (SELECT i, uuidv7() AS id FROM generate_series(1, $1) i) n",
    )
    .bind(i32::try_from(limits::ARTICLES_MAX)? - 2)
    .execute(&pool)
    .await?;
    desk.original("dernier").await?;
    assert_eq!(desk.create(Place::Original(desk.collection), "fr", "trop").await?, Err(ArticlesError::TooMany));
    Ok(())
}

/// Une langue illisible ne bloque pas les autres : `get` ne lit que l'article demandé.
#[tokio::test]
async fn ac_p4_t1b_get_reads_one_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let fr = desk.original("a").await?;
    desk.publish(fr).await?;
    let en = desk.create(Place::Translation { of: fr, source: v(1)? }, "en", "a").await??;
    sqlx::query("UPDATE articles SET title = ' T' WHERE locale = 'en'").execute(&pool).await?;
    assert_eq!(desk.get(fr).await?.id, fr);
    assert_eq!(articles::get(&mut desk.conn, en).await, Err(ArticlesError::Corrupt));
    assert_eq!(articles::group(&mut desk.conn, fr).await, Err(ArticlesError::Corrupt));
    Ok(())
}

/// Une erreur de la base autre qu'un verrou trop long garde son code : elle n'est pas dite « occupé ».
#[tokio::test]
async fn ac_p4_t1b_database_error_keeps_its_code() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    sqlx::query("SET ROLE app_ro").execute(&mut *desk.conn).await?;
    let read = articles::get(&mut desk.conn, id).await;
    sqlx::query("RESET ROLE").execute(&mut *desk.conn).await?;
    assert_eq!(read, Err(ArticlesError::Database { code: Some(INSUFFICIENT_PRIVILEGE.to_string()) }));
    Ok(())
}

/// Une collection peut avoir un titre dans chacune des langues permises.
#[tokio::test]
async fn ac_p4_t1b_collection_titles_up_to_bound() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let mut titles = Vec::new();
    for n in 0..limits::ARTICLE_LANGUAGES_MAX {
        let (a, b) = (b'a' + u8::try_from(n / 26)?, b'a' + u8::try_from(n % 26)?);
        titles.push((Locale::parse(&format!("{}{}", char::from(a), char::from(b)))?, ArticleTitle::parse("B")?));
    }
    let slug = ArticleSlug::parse("b")?;
    articles::create_collection(&mut desk.conn, &desk.publisher, &slug, &titles, now()?).await?;
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM kb_collections, jsonb_object_keys(titles) WHERE slug = 'b'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(usize::try_from(kept)?, limits::ARTICLE_LANGUAGES_MAX);
    Ok(())
}

fn sample_info() -> R<ArticleInfo> {
    let at = |n: i64| Timestamp::from_unix_micros(NOW + n);
    Ok(ArticleInfo {
        products: Codes::parse(&["web", "app-mobile"])?,
        platforms: Codes::parse(&["ios"])?,
        app_range: Some(AppRange::parse(">=6.2,<7")?),
        authority: Authority::Official,
        validity: Validity::new(Some(at(1)?), Some(at(2)?))?,
    })
}

/// F-KB-3 : les métadonnées suivent le même chemin que le texte (brouillon, relecture, publication) ; chaque version garde
/// les siennes ; une traduction part de celles de l'original.
#[tokio::test]
async fn ac_p4_t1c_metadata_frozen_with_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    assert_eq!(desk.get(id).await?.info, ArticleInfo::default());
    desk.publish(id).await?;
    let info = sample_info()?;
    let next = desk.describe(id, &info).await??;
    let article = desk.get(id).await?;
    assert_eq!((&article.info, article.revision), (&info, next));
    assert_eq!(article.state, ArticleState::Draft { live: Some(v(1)?) });
    desk.publish(id).await?;
    for (n, expected) in [(1, ArticleInfo::default()), (2, info.clone())] {
        assert_eq!(articles::version(&mut desk.conn, id, v(n)?).await?.map(|p| p.info), Some(expected), "{n}");
    }
    let en = desk.create(Place::Translation { of: id, source: v(2)? }, "en", "a").await??;
    assert_eq!(desk.get(en).await?.info, info);
    // Décrire l'original ne périme pas ses traductions : seul le texte compte.
    desk.describe(id, &ArticleInfo::default()).await??;
    desk.publish(id).await?;
    let link = Link::Translation { of: id, source: v(2)?, freshness: Freshness::UpToDate };
    assert_eq!((desk.get(en).await?.link, desk.get(id).await?.info), (link, ArticleInfo::default()));

    let stale = article_shelf::describe(&mut desk.conn, &desk.writer, (id, Version::INITIAL), &info, now()?).await;
    assert_eq!(stale, Err(ArticlesError::Conflict));
    desk.publish_step(id, PublishStep::Archive).await??;
    assert_eq!(desk.describe(id, &info).await?, Err(ArticlesError::Refused(ArticleError::State)));
    assert_eq!(audit(&pool).await?.iter().filter(|(a, _, _)| a == "article.described").count(), 2);
    Ok(())
}

/// La date de dernière relecture vient d'une publication ou d'un « toujours juste » sur un article en ligne.
#[tokio::test]
async fn ac_p4_t1c_last_review_date() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    let later = Timestamp::from_unix_micros(NOW + 1_000_001)?;
    let early = article_shelf::confirm(&mut desk.conn, &desk.writer, (id, Version::INITIAL), later).await;
    assert_eq!(early.err(), Some(ArticlesError::Refused(ArticleError::State)));
    assert_eq!(desk.get(id).await?.last_reviewed_at, None);
    desk.publish(id).await?;
    let before = desk.get(id).await?;
    assert_eq!(before.last_reviewed_at, Some(now()?));
    let stale = article_shelf::confirm(&mut desk.conn, &desk.writer, (id, Version::INITIAL), later).await;
    assert_eq!(stale.err(), Some(ArticlesError::Conflict));
    article_shelf::confirm(&mut desk.conn, &desk.writer, (id, before.revision), later).await?;
    // Seule la date change : une personne qui corrigeait l'article au même moment enregistre sans conflit.
    assert_eq!(desk.get(id).await?, Article { last_reviewed_at: Some(later), ..before });
    assert_eq!(audit(&pool).await?.last().map(|(a, _, _)| a.clone()).as_deref(), Some("article.confirmed"));

    // Correction en cours ou en relecture : la copie lue n'est plus le texte en ligne, et la publication n'est pas gênée.
    desk.write(id, "corrigé", None).await??;
    for step in [None, Some(EditStep::Submit)] {
        if let Some(step) = step {
            desk.edit_step(id, step).await??;
        }
        let at = (id, desk.get(id).await?.revision);
        let refused = article_shelf::confirm(&mut desk.conn, &desk.writer, at, later).await;
        assert_eq!(refused.err(), Some(ArticlesError::Refused(ArticleError::State)), "{step:?}");
        if step.is_some() {
            articles::publish(&mut desk.conn, &desk.publisher, at, now()?).await?;
        }
    }
    Ok(())
}

/// L'adresse ne change qu'avant la première publication ; une traduction reste dans la collection de son original.
#[tokio::test]
async fn ac_p4_t1c_address_fixed_once_published() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let other = desk.collection("autre").await?;
    let (id, taken) = (desk.original("a").await?, desk.original("pris").await?);
    desk.edit_step(id, EditStep::Submit).await??;
    desk.relocate(id, other, "b").await??;
    let moved = desk.get(id).await?;
    assert_eq!((moved.collection, moved.slug.as_str()), (other, "b"));
    assert_eq!(moved.state, ArticleState::Draft { live: None }, "l'adresse se relit aussi");
    assert_eq!(audit(&pool).await?.last().map(|(a, _, _)| a.clone()).as_deref(), Some("article.relocated"));
    assert_eq!(desk.relocate(taken, other, "b").await?, Err(ArticlesError::SlugTaken));
    assert_eq!(desk.relocate(id, CollectionId::parse(UNKNOWN)?, "c").await?, Err(ArticlesError::UnknownCollection));

    desk.publish(id).await?;
    let en = desk.create(Place::Translation { of: id, source: v(1)? }, "en", "x").await??;
    assert_eq!(desk.relocate(en, desk.collection, "y").await?, Err(ArticlesError::AddressFixed));
    desk.relocate(en, other, "y").await??;
    assert_eq!(desk.get(en).await?.slug.as_str(), "y");
    desk.publish_step(id, PublishStep::Unpublish).await??;
    assert_eq!(desk.relocate(id, other, "z").await?, Err(ArticlesError::AddressFixed), "publié une fois");
    Ok(())
}

/// La liste suit l'ordre des collections et garde l'original devant ses traductions, avec leur signal.
#[tokio::test]
async fn ac_p4_t1c_list_ordered_with_flags() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let second = desk.collection("autre").await?;
    let far = desk.create(Place::Original(second), "fr", "loin").await??;
    let fr = desk.original("a").await?;
    desk.publish(fr).await?;
    let to_v1 = Place::Translation { of: fr, source: v(1)? };
    let en = desk.create(to_v1, "en", "a").await??;
    let ar = desk.create(to_v1, "ar", "a").await??;
    desk.write(fr, "deux", None).await??;
    desk.publish(fr).await?;
    desk.write(ar, "deux", Some(2)).await??;
    let list = article_shelf::list(&mut desk.conn).await?;
    assert_eq!(list.unreadable, 0);
    let list = list.articles;
    assert_eq!(list.iter().map(|a| a.id).collect::<Vec<_>>(), [fr, ar, en, far]);
    for listed in &list {
        let full = desk.get(listed.id).await?;
        assert_eq!((listed.link, listed.state, listed.revision), (full.link, full.state, full.revision));
        assert_eq!((listed.locale, &listed.slug, &listed.title), (full.locale, &full.slug, &full.text.title));
        assert_eq!((listed.collection, listed.last_reviewed_at), (full.collection, full.last_reviewed_at));
    }
    let current = Link::Translation { of: fr, source: v(2)?, freshness: Freshness::UpToDate };
    let late = Link::Translation { of: fr, source: v(1)?, freshness: Freshness::Late };
    assert_eq!(list.iter().map(|a| a.link).collect::<Vec<_>>(), [Link::Original, current, late, Link::Original]);

    let publisher = &desk.publisher;
    article_shelf::order_collections(
        &mut desk.conn,
        publisher,
        (&[desk.collection, second], &[second, desk.collection]),
        now()?,
    )
    .await?;
    assert_eq!(article_shelf::list(&mut desk.conn).await?.articles.first().map(|a| a.id), Some(far));
    Ok(())
}

/// Renommer et ordonner les collections : droit de publier relu, révision lue, ordre complet exigé.
#[tokio::test]
async fn ac_p4_t1c_collections_renamed_and_ordered() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let (first, second) = (desk.collection, desk.collection("autre").await?);
    let ids = |all: &[article_shelf::Collection]| all.iter().map(|c| c.id).collect::<Vec<_>>();
    let before = article_shelf::collections(&mut desk.conn).await?;
    assert_eq!(ids(&before), [first, second]);
    assert_eq!((before[0].slug.as_str(), before[0].revision), ("debuter", Version::INITIAL));

    let titles = vec![
        (Locale::parse("ar")?, ArticleTitle::parse("البداية")?),
        (Locale::parse("fr")?, ArticleTitle::parse("Commencer")?),
    ];
    let (conn, cap, when) = (&mut desk.conn, &desk.publisher, now()?);
    let at = (first, Version::INITIAL);
    assert_eq!(article_shelf::rename_collection(conn, cap, at, &titles, when).await, Ok(rev(1)?));
    assert_eq!(article_shelf::rename_collection(conn, cap, at, &titles, when).await, Err(ArticlesError::Conflict));
    let unknown = (CollectionId::parse(UNKNOWN)?, Version::INITIAL);
    let missing = article_shelf::rename_collection(conn, cap, unknown, &titles, when).await;
    assert_eq!(missing, Err(ArticlesError::UnknownCollection));
    let empty = article_shelf::rename_collection(conn, cap, (first, rev(1)?), &[], when).await;
    assert_eq!(empty, Err(ArticlesError::Refused(ArticleError::Title)));

    for wrong in [vec![], vec![first], vec![first, first], vec![first, second, second]] {
        let done = article_shelf::order_collections(conn, cap, (&[first, second], &wrong), when).await;
        assert_eq!(done, Err(ArticlesError::Conflict));
    }
    // L'ordre lu n'est plus celui de la base : quelqu'un a rangé, ou créé une collection.
    for seen in [vec![second, first], vec![first], vec![]] {
        let done = article_shelf::order_collections(conn, cap, (&seen, &[second, first]), when).await;
        assert_eq!(done, Err(ArticlesError::Conflict));
    }
    let many = vec![first; limits::KB_COLLECTIONS_MAX + 1];
    assert_eq!(
        article_shelf::order_collections(conn, cap, (&[first, second], &many), when).await,
        Err(ArticlesError::TooMany)
    );
    let full = vec![first; limits::KB_COLLECTIONS_MAX];
    assert_eq!(
        article_shelf::order_collections(conn, cap, (&[first, second], &full), when).await,
        Err(ArticlesError::Conflict)
    );
    article_shelf::order_collections(conn, cap, (&[first, second], &[second, first]), when).await?;
    let after = article_shelf::collections(conn).await?;
    assert_eq!(article_shelf::readable_collections(conn).await?, after, "toutes lisibles");
    assert_eq!(ids(&after), [second, first]);
    assert_eq!((&after[1].titles, after[1].revision), (&titles, rev(1)?));
    // Un titre abîmé refuse la lecture stricte ; l'autre laisse la collection de côté.
    sqlx::query("UPDATE kb_collections SET titles = '{\"fr\": \"\"}' WHERE id = $1::uuid")
        .bind(second.as_uuid().to_string())
        .execute(&pool)
        .await?;
    assert_eq!(article_shelf::collections(conn).await, Err(ArticlesError::Corrupt));
    assert_eq!(ids(&article_shelf::readable_collections(conn).await?), [first]);
    let log = audit(&pool).await?;
    let changed: Vec<_> = log.iter().filter(|(a, _, _)| a != "kb_collection.created").collect();
    assert_eq!(changed.len(), 2);
    assert_eq!((changed[0].0.as_str(), changed[1].0.as_str()), ("kb_collection.renamed", "kb_collection.ordered"));
    assert_eq!(changed[1].2, serde_json::json!({ "count": 2 }));

    sqlx::query("DELETE FROM agent_grants WHERE grant_name = 'kb_publish'").execute(&pool).await?;
    let renamed = article_shelf::rename_collection(conn, cap, (first, rev(1)?), &titles, when).await;
    assert_eq!(renamed, Err(ArticlesError::Denied));
    let ordered = article_shelf::order_collections(conn, cap, (&[second, first], &[first, second]), when).await;
    assert_eq!(ordered, Err(ArticlesError::Denied));
    Ok(())
}

/// Avec les seuls droits de l'application, chaque geste de P4-T1c passe ; la base refuse des métadonnées impossibles.
#[tokio::test]
async fn ac_p4_t1c_database_rights_and_checks() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *desk.conn).await?;
    desk.describe(id, &sample_info()?).await??;
    desk.relocate(id, desk.collection, "b").await??;
    desk.publish(id).await?;
    let at = (id, desk.get(id).await?.revision);
    article_shelf::confirm(&mut desk.conn, &desk.writer, at, now()?).await?;
    let titles = [(Locale::parse("fr")?, ArticleTitle::parse("B")?)];
    let first = (desk.collection, Version::INITIAL);
    article_shelf::rename_collection(&mut desk.conn, &desk.publisher, first, &titles, now()?).await?;
    article_shelf::order_collections(&mut desk.conn, &desk.publisher, (&[desk.collection], &[desk.collection]), now()?)
        .await?;
    sqlx::query("RESET ROLE").execute(&mut *desk.conn).await?;
    for sql in [
        "UPDATE articles SET valid_until = valid_from",
        "UPDATE articles SET app_version_range = ''",
        "UPDATE articles SET app_version_range = '6.2'",
        "UPDATE articles SET products = array_fill('a'::text, ARRAY[11])",
        "UPDATE article_versions SET products = array_fill('a'::text, ARRAY[11])",
        "UPDATE article_versions SET platforms = array_fill('a'::text, ARRAY[11])",
        "UPDATE article_versions SET app_version_range = '6.2'",
        "UPDATE article_versions SET valid_until = valid_from",
    ] {
        assert_eq!(sqlstate(sqlx::query(sql).execute(&pool).await)?.as_deref(), Some(CHECK_VIOLATION), "{sql}");
    }
    sqlx::query("UPDATE articles SET products = '{web,app}'").execute(&pool).await?;
    assert_eq!(articles::get(&mut desk.conn, id).await, Err(ArticlesError::Corrupt), "codes en désordre");
    Ok(())
}

/// La base elle-même garde l'adresse d'un article publié une fois, même face à une requête directe de l'application.
#[tokio::test]
async fn ac_p4_t1c_database_keeps_published_address() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    desk.collection("autre").await?;
    let id = desk.original("a").await?;
    let slug = "UPDATE articles SET slug = slug || '-b'";
    let shelf = "UPDATE articles SET collection_id = (SELECT id FROM kb_collections WHERE slug = 'autre')";
    assert_eq!(as_role(&mut desk.conn, "app_rw", slug).await?, None, "jamais publié");
    desk.publish(id).await?;
    desk.publish_step(id, PublishStep::Unpublish).await??;
    for sql in [slug, shelf] {
        assert_eq!(as_role(&mut desk.conn, "app_rw", sql).await?.as_deref(), Some("23000"), "{sql}");
    }
    // Réécrire la même adresse n'est pas la changer.
    assert_eq!(as_role(&mut desk.conn, "app_rw", "UPDATE articles SET slug = slug").await?, None);
    Ok(())
}

/// Une ligne abîmée est comptée à part : le reste de la liste se lit.
#[tokio::test]
async fn ac_p4_t1c_list_survives_corrupt_row() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let (kept, broken) = (desk.original("a").await?, desk.original("b").await?);
    sqlx::query("UPDATE articles SET title = ' T' WHERE id = $1::uuid")
        .bind(broken.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let list = article_shelf::list(&mut desk.conn).await?;
    assert_eq!((list.articles.iter().map(|a| a.id).collect::<Vec<_>>(), list.unreadable), (vec![kept], 1));
    Ok(())
}

/// F-KB-2 : l'historique, de la plus récente à la plus ancienne, avec auteur, relecteur et version en ligne.
#[tokio::test]
async fn ac_p4_t1g_versions_newest_first_with_people() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    sqlx::query("UPDATE agents SET display_name = 'Publieur' WHERE id = $1::uuid")
        .bind(PUBLISHER)
        .execute(&pool)
        .await?;
    let id = desk.original("a").await?;
    assert_eq!(articles::versions(&mut desk.conn, id, None).await?.versions, []);
    desk.publish(id).await?;
    desk.write(id, "deux", None).await??;
    desk.publish(id).await?;

    let writer = Person { id: AgentId::parse(WRITER)?, name: "A".to_owned() };
    let publisher = Person { id: AgentId::parse(PUBLISHER)?, name: "Publieur".to_owned() };
    let line = |n: i64, live: bool| -> R<VersionLine> {
        Ok(VersionLine {
            number: v(n)?,
            title: ArticleTitle::parse("T")?,
            published_at: now()?,
            author: writer.clone(),
            reviewed_by: Some(publisher.clone()),
            source: None,
            live,
        })
    };
    let history = articles::versions(&mut desk.conn, id, None).await?;
    assert_eq!(history, History { versions: vec![line(2, true)?, line(1, false)?], unreadable: 0, next: None });

    // Une traduction cite sa version de l'original ; publiée par la seule personne qui l'a écrite, sans relecteur.
    let translation = desk.create(Place::Translation { of: id, source: v(2)? }, "ar", "a").await??;
    let own = text("Titre", "texte")?;
    let at = (translation, desk.get(translation).await?.revision);
    let editor = can_edit_help_center(&testkit::active_principal_with(
        AgentId::parse(PUBLISHER)?,
        Role::Agent,
        Extras::from_list(&[Extra::EditHelpCenter]),
    )?)?;
    articles::revise(&mut desk.conn, &editor, at, &own, Some(v(2)?), now()?).await?;
    desk.publish(translation).await?;
    let lines = articles::versions(&mut desk.conn, translation, None).await?.versions;
    let expected = VersionLine {
        title: own.title,
        author: publisher.clone(),
        reviewed_by: None,
        source: Some(v(2)?),
        ..line(1, true)?
    };
    assert_eq!(lines, [expected]);

    // Dépublié : plus aucune version en ligne.
    desk.publish_step(id, PublishStep::Unpublish).await??;
    let lines = articles::versions(&mut desk.conn, id, None).await?.versions;
    assert_eq!(lines.iter().map(|l| l.live).collect::<Vec<_>>(), [false, false]);
    Ok(())
}

/// Copie `count` fois la version 1 sous les numéros suivants.
async fn more_versions(pool: &PgPool, id: ArticleId, count: usize) -> R {
    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT article_id, n, title, body_md, author_id, created_at FROM article_versions, generate_series(2, $2::int + 1) AS n
         WHERE article_id = $1::uuid AND number = 1",
    )
    .bind(id.as_uuid().to_string())
    .bind(i32::try_from(count)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// Au plus `ARTICLE_VERSIONS_PAGE_SIZE` par page ; le curseur est le numéro, et une page juste pleine n'en a pas.
#[tokio::test]
async fn ac_p4_t1g_versions_paginated() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    desk.publish(id).await?;
    let page = limits::ARTICLE_VERSIONS_PAGE_SIZE;
    more_versions(&pool, id, page - 1).await?;
    let numbers = |h: &History| h.versions.iter().map(|l| l.number.get()).collect::<Vec<_>>();
    let full = articles::versions(&mut desk.conn, id, None).await?;
    assert_eq!((full.versions.len(), full.next), (page, None));

    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT article_id, $2, title, body_md, author_id, created_at FROM article_versions WHERE article_id = $1::uuid AND number = 1",
    )
    .bind(id.as_uuid().to_string())
    .bind(i32::try_from(page + 1)?)
    .execute(&pool)
    .await?;
    let first = articles::versions(&mut desk.conn, id, None).await?;
    assert_eq!((first.versions.len(), first.next), (page, Some(v(2)?)));
    assert_eq!(numbers(&first).first().copied(), Some(i32::try_from(page + 1)?));
    let rest = articles::versions(&mut desk.conn, id, first.next).await?;
    assert_eq!((numbers(&rest), rest.next), (vec![1], None));
    Ok(())
}

/// Une version abîmée est comptée à part ; le curseur avance quand même.
#[tokio::test]
async fn ac_p4_t1g_versions_survive_corrupt_row() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    desk.publish(id).await?;
    more_versions(&pool, id, limits::ARTICLE_VERSIONS_PAGE_SIZE).await?;
    // La dernière ligne de la première page (numéro 2) est abîmée.
    sqlx::query("UPDATE article_versions SET title = ' T' WHERE number = 2").execute(&pool).await?;
    let first = articles::versions(&mut desk.conn, id, None).await?;
    assert_eq!(
        (first.versions.len(), first.unreadable, first.next),
        (limits::ARTICLE_VERSIONS_PAGE_SIZE - 1, 1, Some(v(2)?))
    );
    Ok(())
}

/// Écrire relit le droit D13 dans la transaction (AC-RBAC-6-4) : compte désactivé, rôle ou droit en plus retiré depuis la page.
#[tokio::test]
async fn ac_p2_t39_writing_an_article_rechecks_the_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.original("a").await?;
    let at = (id, desk.get(id).await?.revision);
    let (when, logged, before) = (now()?, audit(&pool).await?.len(), desk.get(id).await?);
    let (slug, place) = (ArticleSlug::parse("b")?, Place::Original(desk.collection));
    let new = NewArticle { place, locale: Locale::parse("fr")?, slug: slug.clone(), text: text("T", "un")? };
    for (lose, back) in [
        ("UPDATE agents SET disabled_at = now()", "UPDATE agents SET disabled_at = NULL"),
        ("UPDATE agents SET role = 'viewer'", "UPDATE agents SET role = 'agent'"),
        ("DELETE FROM agent_grants WHERE grant_name IN ('kb_edit', 'kb_publish')", "SELECT 1"),
    ] {
        sqlx::query(lose).execute(&pool).await?;
        let (conn, cap) = (&mut desk.conn, &desk.writer);
        assert_eq!(articles::create(conn, cap, &new, when).await, Err(ArticlesError::Denied), "{lose}");
        let revised = articles::revise(conn, cap, at, &text("T", "deux")?, None, when).await;
        assert_eq!(revised, Err(ArticlesError::Denied), "{lose}");
        let submitted = articles::edit_step(conn, cap, at, EditStep::Submit, when).await;
        assert_eq!(submitted, Err(ArticlesError::Denied), "{lose}");
        assert_eq!(
            article_shelf::describe(conn, cap, at, &before.info, when).await,
            Err(ArticlesError::Denied),
            "{lose}"
        );
        assert_eq!(article_shelf::confirm(conn, cap, at, when).await, Err(ArticlesError::Denied), "{lose}");
        let moved = article_shelf::relocate(conn, cap, at, (desk.collection, &slug), when).await;
        assert_eq!(moved, Err(ArticlesError::Denied), "{lose}");
        // Sur la même connexion : l'annulation de la transaction refusée (et son verrou) n'y part qu'à l'usage suivant.
        sqlx::query(back).execute(&mut **conn).await?;
    }
    assert_eq!((desk.get(id).await?, audit(&pool).await?.len()), (before, logged));
    // Tableau des droits tenu par un changement : occupé, pas une donnée abîmée.
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM role_rights FOR UPDATE").execute(&mut *held).await?;
    let waited = articles::edit_step(&mut desk.conn, &desk.writer, at, EditStep::Submit, when).await;
    assert_eq!(waited, Err(ArticlesError::Busy));
    held.rollback().await?;
    Ok(())
}
