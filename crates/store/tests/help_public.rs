//! P4-T2a : ce que le public lit du centre d'aide. Seule la version en ligne, dans sa période, sort de la base.

use domain::article::{ArticleBody, ArticleSlug, ArticleText, ArticleTitle, EditStep, PublishStep};
use domain::article_image::{ArticleImageFile, address};
use domain::article_info::{ArticleInfo, Authority, Codes, Validity};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter, can_edit_help_center, can_publish_help_center};
use domain::old_path::OldPath;
use domain::rights::{Extra, Extras};
use domain::search::{SearchText, Words};
use domain::{AgentId, ArticleId, ArticleImageId, CollectionId, Locale, Role, Timestamp, Version, limits};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::articles::{self, NewArticle, Place};
use store::help_public::{self, PublicArticle};
use store::{article_images, article_shelf};

const HELP: article_images::Open = article_images::Open { help: true, bot: false };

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
        let seen = article_images::is_public(&mut self.conn, image, HELP, at(micros)?).await?;
        let copy = article_images::for_public(&mut self.conn, image, HELP, at(micros)?).await?;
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

/// P4-T3b : une ancienne adresse mène à la page de son article, seulement tant qu'il est en ligne et dans sa période.
#[tokio::test]
async fn ac_p4_t3_old_address_leads_to_the_live_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.write(Place::Original(desk.shelf), "fr", "veille").await?;
    sqlx::query("INSERT INTO redirects (from_path, article_id) VALUES ('/articles/12', $1::uuid)")
        .bind(id.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let old = OldPath::parse("/articles/12")?;
    assert_eq!(help_public::moved(&mut desk.conn, &old, at(0)?).await?, None, "brouillon");
    let validity = Validity::new(None, Some(at(1)?))?;
    desk.describe(id, &ArticleInfo { validity, ..ArticleInfo::default() }).await?;
    desk.publish(id, &text("Veille", "un")?, None).await?;
    assert_eq!(help_public::moved(&mut desk.conn, &old, at(0)?).await?.as_deref(), Some("/fr/ecran/veille"));
    assert_eq!(help_public::moved(&mut desk.conn, &old, at(1)?).await?, None, "période finie");
    assert_eq!(help_public::moved(&mut desk.conn, &OldPath::parse("/articles/1")?, at(0)?).await?, None);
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
    let image = article_images::add(&mut desk.conn, &desk.editor.images(), &file, at(0)?).await?;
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
    let image = article_images::add(&mut desk.conn, &desk.editor.images(), &file, at(0)?).await?;
    let waiting = article_images::add(&mut desk.conn, &desk.editor.images(), &file, at(0)?).await?;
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
    // La période d'un article compte aussi pour les langues en ligne ; un brouillon, jamais.
    let late = desk.write(Place::Original(first), "en", "e").await?;
    desk.describe(late, &soon).await?;
    desk.publish(late, &text("E", "x")?, None).await?;
    for (micros, live) in [(9, "ar fr"), (10, "ar en fr"), (19, "ar en fr"), (20, "ar fr")] {
        let codes = help_public::languages(&mut desk.conn, at(micros)?).await?;
        assert_eq!(codes.iter().map(Locale::to_string).collect::<Vec<_>>().join(" "), live, "{micros}");
    }
    sqlx::query("UPDATE articles SET status = 'archived', live_version = NULL WHERE id = $1::uuid")
        .bind(late.as_uuid().to_string())
        .execute(&pool)
        .await?;
    for (lang, only, micros, expected, languages) in [
        ("fr", None, 0, "ecran:A compte:C", "ar fr"),
        ("fr", None, 10, "ecran:AB compte:C", "ar fr"),
        ("fr", None, 20, "ecran:A compte:C", "ar fr"),
        ("ar", None, 0, "compte:D", "ar fr"),
        ("de", None, 0, "", ""),
        ("fr", Some("ecran"), 0, "ecran:A", "fr"),
        ("ar", Some("ecran"), 0, "", ""),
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

/// Adresses trouvées pour ces mots, puis « + » s'il en reste ; `None` : aucun article en ligne dans cette langue.
async fn find(desk: &mut Desk, lang: &str, text: &str, micros: i64) -> R<Option<String>> {
    let words = SearchText::parse(text)?.as_ref().and_then(Words::parse);
    let found = help_public::search(&mut desk.conn, Locale::parse(lang)?, words.as_ref(), at(micros)?).await?;
    Ok(found.map(|answers| {
        let paths = answers.found.iter().map(|f| format!("{}/{}", f.collection.as_str(), f.slug.as_str()));
        paths.chain(answers.more.then(|| "+".to_owned())).collect::<Vec<_>>().join(" ")
    }))
}

/// Recherche en arabe : voyelles, tatweel, alif, hamza, ta marbouta et ya ne séparent pas la saisie du texte, dans les
/// deux sens ; un mot colle à son article.
#[tokio::test]
async fn ac_p4_t2b_search_arabic_forms() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let first = desk.write(Place::Original(desk.shelf), "ar", "a").await?;
    desk.publish(first, &text("أَوْقَاتُ الصَّلَاةِ", "إعداداتُ المسـجدِ الكبرى، ومؤذن ومسائل، رقم ٤٢")?, None).await?;
    let second = desk.write(Place::Original(desk.shelf), "ar", "b").await?;
    desk.publish(second, &text("الشاشه", "انطفاء التلفاز")?, None).await?;
    for (typed, found) in [
        ("أوقات الصلاة", "ecran/a"),
        ("اوقات الصلاه", "ecran/a"),
        ("الصلاة أوقات", "ecran/a"),
        ("صَلاة", "ecran/a"),
        ("مسجد", "ecran/a"),
        ("اعدادات", "ecran/a"),
        ("الكبري", "ecran/a"),
        ("موذن مسايل", "ecran/a"),
        ("42", "ecran/a"),
        ("الشاشة", "ecran/b"),
        ("إنطفاء", "ecran/b"),
        ("الصلاة التلفاز", ""),
    ] {
        assert_eq!(find(&mut desk, "ar", typed, 0).await?.as_deref(), Some(found), "{typed}");
    }
    Ok(())
}

/// Seule la version en ligne, dans sa période et dans la langue demandée, se cherche ; titre trouvé d'abord, puis l'ordre
/// de l'outil. `%`, `_` et `\\` se cherchent tels quels.
#[tokio::test]
async fn ac_p4_t2b_search_only_live_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    assert_eq!(find(&mut desk, "fr", "x", 0).await?, None, "aucun article");
    let titles = [(Locale::parse("fr")?, ArticleTitle::parse("Avant")?)];
    let other = articles::create_collection(&mut desk.conn, &desk.publisher, &slug("compte")?, &titles, at(0)?).await?;
    let ids = [
        desk.write(Place::Original(other), "fr", "corps-loin").await?,
        desk.write(Place::Original(desk.shelf), "fr", "corps").await?,
        desk.write(Place::Original(other), "fr", "titre").await?,
        desk.write(Place::Original(desk.shelf), "en", "english").await?,
    ];
    let soon = ArticleInfo { validity: Validity::new(Some(at(10)?), Some(at(20)?))?, ..ArticleInfo::default() };
    desk.describe(ids[1], &soon).await?;
    for (id, title, body) in [
        (ids[0], "Un", "Votre écran à 100%_a\\b"),
        (ids[1], "Deux", "Votre Écran"),
        (ids[2], "L'ÉCRAN noir", "rien"),
        (ids[3], "Screen", "écran"),
    ] {
        desk.publish(id, &text(title, body)?, None).await?;
    }
    let from = desk.revision(ids[2]).await?;
    articles::revise(&mut desk.conn, &desk.editor, from, &text("Secret", "secret")?, None, at(0)?).await?;
    for (lang, typed, micros, found) in [
        ("fr", "ecran", 9, Some("compte/titre compte/corps-loin")),
        ("fr", "ecran", 10, Some("compte/titre ecran/corps compte/corps-loin")),
        ("fr", "ecran", 20, Some("compte/titre compte/corps-loin")),
        ("fr", "votre ecran", 10, Some("ecran/corps compte/corps-loin")),
        ("fr", "noir rien", 10, Some("compte/titre")),
        ("fr", "noirrien", 10, Some("")),
        ("fr", "secret", 10, Some("")),
        ("fr", "0%_a\\b", 10, Some("compte/corps-loin")),
        ("fr", "0%a", 10, Some("")),
        ("fr", "ecr_n", 10, Some("")),
        ("fr", "", 10, Some("")),
        ("en", "ecran", 10, Some("ecran/english")),
        ("ar", "ecran", 10, None),
    ] {
        assert_eq!(find(&mut desk, lang, typed, micros).await?.as_deref(), found, "{lang} {typed} {micros}");
    }
    desk.step(ids[2], PublishStep::Unpublish).await?;
    assert_eq!(find(&mut desk, "fr", "noir", 0).await?.as_deref(), Some(""), "dépublié");
    Ok(())
}

/// Au plus `HELP_SEARCH_RESULTS_MAX` réponses, et le dire.
#[tokio::test]
async fn ac_p4_t2b_search_results_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    for n in 0..=limits::HELP_SEARCH_RESULTS_MAX {
        let id = desk.write(Place::Original(desk.shelf), "fr", &format!("a{n}")).await?;
        desk.publish(id, &text("Veille", "x")?, None).await?;
        let found = find(&mut desk, "fr", "veille", 0).await?.ok_or("fr")?;
        let words: Vec<&str> = found.split(' ').collect();
        assert_eq!(words.last() == Some(&"+"), n == limits::HELP_SEARCH_RESULTS_MAX, "{n}");
        assert_eq!(words.iter().filter(|w| **w != "+").count(), (n + 1).min(limits::HELP_SEARCH_RESULTS_MAX));
    }
    Ok(())
}

/// Plan du site : un groupe par article, l'original d'abord ; ni brouillon, ni article hors période.
#[tokio::test]
async fn ac_p4_t2b_sitemap_lists_live_pages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let of = desk.write(Place::Original(desk.shelf), "fr", "veille").await?;
    desk.publish(of, &text("Veille", "un")?, None).await?;
    let source = domain::article::ArticleVersion::new(1)?;
    let arabic = desk.write(Place::Translation { of, source }, "ar", "sukun").await?;
    desk.write(Place::Translation { of, source }, "de", "brouillon").await?;
    let alone = desk.write(Place::Original(desk.shelf), "en", "alone").await?;
    let soon = ArticleInfo { validity: Validity::new(Some(at(10)?), Some(at(20)?))?, ..ArticleInfo::default() };
    desk.describe(alone, &soon).await?;
    desk.publish(arabic, &text("سكون", "واحد")?, Some(1)).await?;
    desk.publish(alone, &text("Alone", "one")?, None).await?;
    let group = "ecran: fr/veille* ar/sukun";
    for (micros, expected) in [(9, vec![group]), (10, vec![group, "ecran: en/alone*"]), (20, vec![group])] {
        let topics = help_public::sitemap(&mut desk.conn, at(micros)?).await?;
        let line = |topic: &help_public::Topic| {
            let page = |(l, updated): &(help_public::Language, Timestamp)| {
                assert_eq!(Some(*updated), at(0).ok());
                format!(" {}/{}{}", l.locale, l.slug.as_str(), if l.original { "*" } else { "" })
            };
            format!("{}:{}", topic.collection.as_str(), topic.pages.iter().map(page).collect::<String>())
        };
        assert_eq!(topics.iter().map(line).collect::<Vec<_>>(), expected, "{micros}");
    }
    desk.step(of, PublishStep::Unpublish).await?;
    let topics = help_public::sitemap(&mut desk.conn, at(0)?).await?;
    assert!(topics.iter().all(|t| t.pages.iter().all(|(l, _)| !l.original)), "original retiré");
    assert_eq!(topics.len(), 1);
    Ok(())
}

/// Sans mot à chercher, aucun texte n'est normalisé.
#[tokio::test]
async fn ac_p4_t2b_nothing_normalized_without_words() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.write(Place::Original(desk.shelf), "fr", "a").await?;
    desk.publish(id, &text("Veille", "x")?, None).await?;
    let words = SearchText::parse("veille")?.as_ref().and_then(Words::parse);
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL track_functions = 'all'").execute(&mut *tx).await?;
    // Plan sur mesure, puis plan générique.
    for plan in ["force_custom_plan", "force_generic_plan"] {
        sqlx::query("SELECT set_config('plan_cache_mode', $1, true)").bind(plan).execute(&mut *tx).await?;
        for (words, calls) in [(None, false), (words.as_ref(), true)] {
            let count = "SELECT coalesce(pg_stat_get_xact_function_calls('search_normalize(text)'::regprocedure), 0)";
            let before: i64 = sqlx::query_scalar(count).fetch_one(&mut *tx).await?;
            let found = help_public::search(&mut tx, Locale::parse("fr")?, words, at(0)?).await?.ok_or("fr")?;
            assert_eq!(found.found.len(), usize::from(calls));
            let after: i64 = sqlx::query_scalar(count).fetch_one(&mut *tx).await?;
            assert_eq!(after > before, calls, "{plan} : {before} puis {after}");
        }
    }
    Ok(())
}

/// Recherche des agents (P2-T29a) : toutes les langues ou une seule, seulement ce qui est en ligne et dans sa période,
/// titres d'abord, au plus `AGENT_SEARCH_ARTICLES_MAX`.
#[tokio::test]
async fn ac_p2_t29_agent_search_reads_live_articles_of_every_language() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let words = SearchText::parse("veille")?.as_ref().and_then(Words::parse).ok_or("mots")?;
    let mut ids = Vec::new();
    for (lang, name, title, body) in [
        ("fr", "corps", "Un", "la veille"),
        ("en", "title", "Veille", "x"),
        ("ar", "arabe", "veille عربي", "x"),
        ("fr", "autre", "Autre", "rien"),
    ] {
        let id = desk.write(Place::Original(desk.shelf), lang, name).await?;
        desk.publish(id, &text(title, body)?, None).await?;
        ids.push(id);
    }
    desk.write(Place::Original(desk.shelf), "fr", "veille-brouillon").await?;
    let later = desk.write(Place::Original(desk.shelf), "fr", "plus-tard").await?;
    let soon = ArticleInfo { validity: Validity::new(Some(at(10)?), Some(at(20)?))?, ..ArticleInfo::default() };
    desk.describe(later, &soon).await?;
    desk.publish(later, &text("Veille", "x")?, None).await?;
    let slugs = |found: &[help_public::Found]| {
        found.iter().map(|f| format!("{}/{}", f.locale, f.slug.as_str())).collect::<Vec<_>>().join(" ")
    };
    let found = help_public::search_all(&mut desk.conn, None, &words, at(0)?).await?;
    assert_eq!(slugs(&found), "en/title ar/arabe fr/corps");
    assert_eq!(found.first().map(|f| f.id), ids.get(1).copied());
    for (lang, expected) in [("fr", "fr/corps"), ("ar", "ar/arabe"), ("de", "")] {
        let found = help_public::search_all(&mut desk.conn, Some(Locale::parse(lang)?), &words, at(0)?).await?;
        assert_eq!(slugs(&found), expected, "{lang}");
    }
    for n in 0..limits::AGENT_SEARCH_ARTICLES_MAX {
        let id = desk.write(Place::Original(desk.shelf), "fr", &format!("a{n}")).await?;
        desk.publish(id, &text("Veille", "x")?, None).await?;
    }
    let found = help_public::search_all(&mut desk.conn, None, &words, at(0)?).await?;
    assert_eq!(found.len(), limits::AGENT_SEARCH_ARTICLES_MAX);
    Ok(())
}
