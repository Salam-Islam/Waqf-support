//! P4-T2a : ce que le public lit du centre d'aide. Seule la version en ligne, dans sa période, sort de la base.

use domain::article::{ArticleBody, ArticleSlug, ArticleText, ArticleTitle, EditStep, PublishStep};
use domain::article_image::{ArticleImageFile, address};
use domain::article_info::{ArticleInfo, Authority, Codes, Validity};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter, can_edit_help_center, can_publish_help_center};
use domain::rights::{Extra, Extras};
use domain::{AgentId, ArticleId, ArticleImageId, CollectionId, Locale, Role, Timestamp, Version};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::articles::{self, NewArticle, Place};
use store::help_public::{self, PublicArticle};
use store::{article_images, article_shelf};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PUBLISHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_798_000_000_000_001;

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + micros)?)
}

fn slug(text: &str) -> R<ArticleSlug> {
    Ok(ArticleSlug::parse(text)?)
}

fn text(title: &str, body: &str) -> R<ArticleText> {
    Ok(ArticleText { title: ArticleTitle::parse(title)?, body: ArticleBody::parse(body)? })
}

struct Desk {
    conn: PoolConnection<sqlx::Postgres>,
    editor: CanEditHelpCenter,
    publisher: CanPublishHelpCenter,
    shelf: CollectionId,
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
    let titles =
        [(Locale::parse("fr")?, ArticleTitle::parse("Écran")?), (Locale::parse("ar")?, ArticleTitle::parse("شاشة")?)];
    let shelf = articles::create_collection(&mut conn, &publisher, &slug("ecran")?, &titles, at(0)?).await?;
    Ok(Desk { conn, editor, publisher, shelf })
}

impl Desk {
    async fn write(&mut self, place: Place, lang: &str, name: &str) -> R<ArticleId> {
        let new = NewArticle {
            place,
            locale: Locale::parse(lang)?,
            slug: slug(name)?,
            text: text("Brouillon", "brouillon")?,
        };
        Ok(articles::create(&mut self.conn, &self.editor, &new, at(0)?).await?)
    }
    async fn revision(&mut self, id: ArticleId) -> R<(ArticleId, Version)> {
        Ok((id, articles::get(&mut self.conn, id).await?.revision))
    }
    async fn describe(&mut self, id: ArticleId, info: &ArticleInfo) -> R {
        let from = self.revision(id).await?;
        article_shelf::describe(&mut self.conn, &self.editor, from, info, at(0)?).await?;
        Ok(())
    }
    /// Écrit ce texte, traduit de la version `source`, puis le publie.
    async fn publish(&mut self, id: ArticleId, written: &ArticleText, source: Option<i64>) -> R {
        let source = source.map(domain::article::ArticleVersion::new).transpose()?;
        let from = self.revision(id).await?;
        articles::revise(&mut self.conn, &self.editor, from, written, source, at(0)?).await?;
        let from = self.revision(id).await?;
        articles::edit_step(&mut self.conn, &self.editor, from, EditStep::Submit, at(0)?).await?;
        let from = self.revision(id).await?;
        articles::publish(&mut self.conn, &self.publisher, from, at(0)?).await?;
        Ok(())
    }
    async fn step(&mut self, id: ArticleId, step: PublishStep) -> R {
        let from = self.revision(id).await?;
        articles::publish_step(&mut self.conn, &self.publisher, from, step, at(0)?).await?;
        Ok(())
    }
    /// Le public voit-il cette image ? La réponse et la copie vont ensemble.
    async fn sees(&mut self, image: ArticleImageId, micros: i64) -> R<bool> {
        let seen = article_images::is_public(&mut self.conn, image, at(micros)?).await?;
        let copy = article_images::for_public(&mut self.conn, image, at(micros)?).await?;
        assert_eq!(copy.is_some(), seen, "{micros}");
        Ok(seen)
    }
    async fn read(&mut self, lang: &str, name: &str) -> R<Option<PublicArticle>> {
        self.read_at("ecran", lang, name, 0).await
    }
    async fn read_at(&mut self, shelf: &str, lang: &str, name: &str, micros: i64) -> R<Option<PublicArticle>> {
        let address = (&slug(shelf)?, &slug(name)?);
        Ok(help_public::article(&mut self.conn, Locale::parse(lang)?, address, at(micros)?).await?)
    }
}

/// Brouillon, relecture, correction en cours, dépublié, archivé : jamais rien d'autre que la version en ligne.
#[tokio::test]
async fn ac_p4_t2_public_reads_only_the_live_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.write(Place::Original(desk.shelf), "fr", "veille").await?;
    assert_eq!(desk.read("fr", "veille").await?, None, "brouillon jamais publié");
    desk.publish(id, &text("Veille", "un")?, None).await?;
    let live = desk.read("fr", "veille").await?.ok_or("en ligne")?;
    assert_eq!((live.id, live.version.get(), live.text.clone()), (id, 1, text("Veille", "un")?));
    assert_eq!((live.updated_at, live.late), (at(0)?, false));
    assert_eq!((live.collection.0.as_str(), live.collection.1.as_str()), ("fr", "Écran"));
    for (shelf, lang, name) in [("autre", "fr", "veille"), ("ecran", "ar", "veille"), ("ecran", "fr", "veill")] {
        assert_eq!(desk.read_at(shelf, lang, name, 0).await?, None, "{shelf} {lang} {name}");
    }
    // Une correction en cours ne change rien au public.
    let from = desk.revision(id).await?;
    articles::revise(&mut desk.conn, &desk.editor, from, &text("Secret", "secret")?, None, at(0)?).await?;
    assert_eq!(desk.read("fr", "veille").await?, Some(live));
    desk.step(id, PublishStep::Unpublish).await?;
    assert_eq!(desk.read("fr", "veille").await?, None, "dépublié");
    desk.publish(id, &text("Veille", "deux")?, None).await?;
    assert_eq!(desk.read("fr", "veille").await?.map(|a| a.version.get()), Some(2));
    desk.step(id, PublishStep::Archive).await?;
    assert_eq!(desk.read("fr", "veille").await?, None, "archivé");
    Ok(())
}

/// « En retard » se juge sur la version en ligne de la traduction ; l'original retiré, la traduction reste.
#[tokio::test]
async fn ac_p4_t2_translation_late_and_languages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let of = desk.write(Place::Original(desk.shelf), "fr", "veille").await?;
    desk.publish(of, &text("Veille", "un")?, None).await?;
    let source = domain::article::ArticleVersion::new(1)?;
    let arabic = desk.write(Place::Translation { of, source }, "ar", "sukun").await?;
    let german = desk.write(Place::Translation { of, source }, "de", "ruhe").await?;
    let codes = |found: &PublicArticle| -> Vec<(String, String, bool)> {
        found.languages.iter().map(|l| (l.locale.to_string(), l.slug.as_str().to_owned(), l.original)).collect()
    };
    let french = ("fr".to_owned(), "veille".to_owned(), true);
    assert_eq!(codes(&desk.read("fr", "veille").await?.ok_or("fr")?), std::slice::from_ref(&french), "brouillons tus");
    desk.publish(german, &text("Ruhe", "eins")?, Some(1)).await?;
    desk.publish(arabic, &text("سكون", "واحد")?, Some(1)).await?;
    let (ar, de) = (("ar".to_owned(), "sukun".to_owned(), false), ("de".to_owned(), "ruhe".to_owned(), false));
    let found = desk.read("ar", "sukun").await?.ok_or("ar")?;
    assert_eq!(codes(&found), [french, ar.clone(), de.clone()]);
    assert_eq!((found.late, found.collection.1.as_str()), (false, "شاشة"));
    let german_page = desk.read("de", "ruhe").await?.ok_or("de")?;
    assert_eq!((german_page.collection.0.as_str(), german_page.collection.1.as_str()), ("fr", "Écran"), "repli");

    desk.publish(of, &text("Veille", "un")?, None).await?;
    assert!(!desk.read("ar", "sukun").await?.ok_or("ar")?.late, "même texte republié");
    desk.publish(of, &text("Veille", "deux")?, None).await?;
    assert!(desk.read("ar", "sukun").await?.ok_or("ar")?.late);
    assert!(!desk.read("fr", "veille").await?.ok_or("fr")?.late, "un original n'est jamais en retard");
    // La copie de travail remise à jour ne suffit pas : seule la version en ligne compte.
    let from = desk.revision(arabic).await?;
    let newest = Some(domain::article::ArticleVersion::new(3)?);
    articles::revise(&mut desk.conn, &desk.editor, from, &text("سكون", "اثنان")?, newest, at(0)?).await?;
    assert!(desk.read("ar", "sukun").await?.ok_or("ar")?.late);
    desk.publish(arabic, &text("سكون", "اثنان")?, Some(3)).await?;
    assert!(!desk.read("ar", "sukun").await?.ok_or("ar")?.late);

    desk.step(of, PublishStep::Unpublish).await?;
    assert_eq!(codes(&desk.read("ar", "sukun").await?.ok_or("la traduction reste")?), [ar, de], "aucun original");
    Ok(())
}

/// Hors de sa période (début compris, fin exclue), un article et ses images n'existent pas pour le public ; une autre
/// langue ne le cite pas non plus. Les métadonnées lues sont celles de la version en ligne.
#[tokio::test]
async fn ac_p4_t2_validity_hides_page_and_images() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    let image = article_images::add(&mut desk.conn, &desk.editor, &file, at(0)?).await?;
    sqlx::query(
        "UPDATE article_images SET state = 'ready', source = NULL, png = 'copie', width = 3, height = 2, settled_at = now()",
    )
    .execute(&pool)
    .await?;
    let of = desk.write(Place::Original(desk.shelf), "fr", "veille").await?;
    let info = ArticleInfo {
        products: Codes::parse(&["tv"])?,
        authority: Authority::Official,
        validity: Validity::new(Some(at(10)?), Some(at(20)?))?,
        ..ArticleInfo::default()
    };
    desk.describe(of, &info).await?;
    desk.publish(of, &text("Veille", &format!("![a]({})", address(image)))?, None).await?;
    let source = domain::article::ArticleVersion::new(1)?;
    let arabic = desk.write(Place::Translation { of, source }, "ar", "sukun").await?;
    desk.describe(arabic, &ArticleInfo::default()).await?;
    desk.publish(arabic, &text("سكون", "واحد")?, Some(1)).await?;
    // Une correction en cours sans période ne change rien au public.
    desk.describe(of, &ArticleInfo::default()).await?;
    for (micros, seen) in [(9, false), (10, true), (19, true), (20, false)] {
        let page = desk.read_at("ecran", "fr", "veille", micros).await?;
        assert_eq!(page.as_ref().map(|page| &page.info), seen.then_some(&info), "{micros}");
        assert_eq!(desk.sees(image, micros).await?, seen, "{micros}");
        let other = desk.read_at("ecran", "ar", "sukun", micros).await?.ok_or("ar")?;
        assert_eq!(other.languages.len(), 1 + usize::from(seen), "{micros}");
    }
    Ok(())
}

/// Une image ne sort que si une version en ligne la cite : un cas par condition. Sinon, une image pas encore publiée
/// serait lisible par tous.
#[tokio::test]
async fn ac_p4_t2_image_public_only_when_live_version_cites_it() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let file = ArticleImageFile::parse(b"GIF89a".to_vec())?;
    let image = article_images::add(&mut desk.conn, &desk.editor, &file, at(0)?).await?;
    let waiting = article_images::add(&mut desk.conn, &desk.editor, &file, at(0)?).await?;
    sqlx::query(
        "UPDATE article_images SET state = 'ready', source = NULL, png = 'copie', width = 3, height = 2,
                settled_at = now() WHERE id = $1::uuid",
    )
    .bind(image.as_uuid().to_string())
    .execute(&pool)
    .await?;
    let id = desk.write(Place::Original(desk.shelf), "fr", "veille").await?;
    let citing = text("Veille", &format!("![a]({})", address(image)))?;
    let from = desk.revision(id).await?;
    articles::revise(&mut desk.conn, &desk.editor, from, &citing, None, at(0)?).await?;
    assert!(!desk.sees(image, 0).await?, "citée par un brouillon seulement");
    desk.publish(id, &citing, None).await?;
    assert!(desk.sees(image, 0).await?, "citée par la version en ligne");
    let unknown = ArticleImageId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert!(!desk.sees(unknown, 0).await?, "identifiant inconnu");
    // Liée à la version en ligne, mais sa copie n'est pas prête (la publication le refuse : écrit ici à la main).
    sqlx::query("INSERT INTO article_version_images (article_id, number, image_id) VALUES ($1::uuid, 1, $2::uuid)")
        .bind(id.as_uuid().to_string())
        .bind(waiting.as_uuid().to_string())
        .execute(&pool)
        .await?;
    assert!(!desk.sees(waiting, 0).await?, "copie pas encore prête");
    for (from, until, seen) in [
        (Some(1), None, false),
        (Some(0), None, true),
        (None, Some(0), false),
        (None, Some(1), true),
        (None, None, true),
    ] {
        sqlx::query(
            "UPDATE article_versions SET valid_from = 'epoch'::timestamptz + $1 * interval '1 microsecond',
                    valid_until = 'epoch'::timestamptz + $2 * interval '1 microsecond'",
        )
        .bind(from.map(|micros: i64| NOW + micros))
        .bind(until.map(|micros: i64| NOW + micros))
        .execute(&pool)
        .await?;
        assert_eq!(desk.sees(image, 0).await?, seen, "de {from:?} à {until:?}");
    }
    desk.publish(id, &text("Veille", "sans image")?, None).await?;
    assert!(!desk.sees(image, 0).await?, "citée par une version remplacée");
    desk.publish(id, &citing, None).await?;
    assert!(desk.sees(image, 0).await?, "de nouveau citée");
    desk.step(id, PublishStep::Unpublish).await?;
    assert!(!desk.sees(image, 0).await?, "article dépublié");
    Ok(())
}

/// Titre de collection : langue de l'article, sinon anglais, sinon français, sinon la première écrite.
#[tokio::test]
async fn ac_p4_t2_collection_title_falls_back() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.write(Place::Original(desk.shelf), "tr", "bekleme").await?;
    desk.publish(id, &text("Bekleme", "bir")?, None).await?;
    for (titles, lang) in [
        (r#"{"ar":"a","en":"e","fr":"f","tr":"t"}"#, "tr"),
        (r#"{"ar":"a","en":"e","fr":"f"}"#, "en"),
        (r#"{"ar":"a","fr":"f"}"#, "fr"),
        (r#"{"ar":"a","es":"s"}"#, "ar"),
    ] {
        sqlx::query("UPDATE kb_collections SET titles = $1::jsonb").bind(titles).execute(&pool).await?;
        let found = desk.read("tr", "bekleme").await?.ok_or("tr")?;
        assert_eq!(found.collection.0.as_str(), lang, "{titles}");
    }
    Ok(())
}

/// Listes : collections dans l'ordre de l'outil, sans celles qui n'ont rien en ligne dans la langue ; langues trouvées.
#[tokio::test]
async fn ac_p4_t2_lists_follow_shelf_order() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let titles = [(Locale::parse("fr")?, ArticleTitle::parse("Compte")?)];
    let second =
        articles::create_collection(&mut desk.conn, &desk.publisher, &slug("compte")?, &titles, at(0)?).await?;
    let first = desk.shelf;
    let ids = [
        desk.write(Place::Original(second), "fr", "c").await?,
        desk.write(Place::Original(first), "fr", "a").await?,
        desk.write(Place::Original(first), "fr", "b").await?,
        desk.write(Place::Original(second), "ar", "d").await?,
    ];
    desk.write(Place::Original(first), "de", "brouillon").await?;
    let soon = ArticleInfo { validity: Validity::new(Some(at(10)?), Some(at(20)?))?, ..ArticleInfo::default() };
    desk.describe(ids[2], &soon).await?;
    for (id, title) in ids.into_iter().zip(["C", "A", "B", "D"]) {
        desk.publish(id, &text(title, "x")?, None).await?;
    }
    // Copie de travail corrigée : le titre en ligne reste.
    let from = desk.revision(ids[1]).await?;
    articles::revise(&mut desk.conn, &desk.editor, from, &text("Secret", "secret")?, None, at(0)?).await?;
    for (lang, only, micros, expected, languages) in [
        ("fr", None, 0, "ecran:A compte:C", "ar fr"),
        ("fr", None, 10, "ecran:AB compte:C", "ar fr"),
        ("fr", None, 20, "ecran:A compte:C", "ar fr"),
        ("ar", None, 0, "compte:D", "ar fr"),
        ("de", None, 0, "", "ar fr"),
        ("fr", Some("ecran"), 0, "ecran:A", "fr"),
        ("ar", Some("ecran"), 0, "", "fr"),
        ("fr", Some("autre"), 0, "", ""),
    ] {
        let only = only.map(slug).transpose()?;
        let found = help_public::list(&mut desk.conn, Locale::parse(lang)?, only.as_ref(), at(micros)?).await?;
        let shelf = |shelf: &help_public::Shelf| {
            let titles: String = shelf.articles.iter().map(|(_, title)| title.as_str()).collect();
            format!("{}:{titles}", shelf.slug.as_str())
        };
        assert_eq!(found.shelves.iter().map(shelf).collect::<Vec<_>>().join(" "), expected, "{lang} {micros}");
        let codes: Vec<String> = found.languages.iter().map(Locale::to_string).collect();
        assert_eq!(codes.join(" "), languages, "{lang}");
    }
    Ok(())
}
