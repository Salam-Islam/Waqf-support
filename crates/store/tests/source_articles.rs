//! P6-T2b2 : articles du centre d'aide et bulletins parmi les fiches de l'IA (AI §3). Données inventées.

use domain::article::{ArticleBody, ArticleSlug, ArticleText, ArticleTitle, ArticleVersion, EditStep, PublishStep};
use domain::article_info::{ArticleInfo, Authority, Codes, Validity};
use domain::authz::{
    CanEditHelpCenter, CanEditSharedResponses, CanPublishHelpCenter, can_edit_help_center, can_edit_shared_responses,
    can_publish_help_center,
};
use domain::bulletin::{BulletinText, ExpectedHours, Phase, Severity};
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::rights::{Extra, Extras};
use domain::source::{Source, SourceId};
use domain::{AgentId, ArticleId, BulletinId, CollectionId, Locale, Role, Timestamp, Version, limits};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::articles::{self, NewArticle, Place};
use store::bulletins::{self, NewBulletin, Step};
use store::responses::{self, Editor, NewResponse};
use store::{article_shelf, sources};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WHO: &str = "0190a8f0-0000-7000-8000-00000000000b";

/// `hours` heures après le début du test.
fn at(hours: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_798_000_000_000_001 + hours * 3_600_000_000)?)
}

fn locale(code: &str) -> R<Locale> {
    Ok(Locale::parse(code)?)
}

/// Écrit comme l'équipe, lit comme l'application (`app_rw`).
struct Desk {
    conn: PoolConnection<sqlx::Postgres>,
    reader: PoolConnection<sqlx::Postgres>,
    editor: CanEditHelpCenter,
    publisher: CanPublishHelpCenter,
    shared: CanEditSharedResponses,
    shelf: CollectionId,
    written: u32,
}

async fn desk(pool: &PgPool) -> R<Desk> {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(WHO)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_at)
         SELECT $1::uuid, g::agent_grant, now() FROM unnest(ARRAY['kb_edit', 'kb_publish']) AS g",
    )
    .bind(WHO)
    .execute(pool)
    .await?;
    let extras = Extras::from_list(&[Extra::EditHelpCenter, Extra::PublishHelpCenter, Extra::SharedMacros]);
    let who = testkit::active_principal_with(AgentId::parse(WHO)?, Role::Agent, extras)?;
    let (editor, publisher) = (can_edit_help_center(&who)?, can_publish_help_center(&who)?);
    let shared = can_edit_shared_responses(&who)?;
    let (mut conn, mut reader) = (pool.acquire().await?, pool.acquire().await?);
    sqlx::query("SET ROLE app_rw").execute(&mut *reader).await?;
    let titles = [(locale("fr")?, ArticleTitle::parse("Aide")?)];
    let shelf =
        articles::create_collection(&mut conn, &publisher, &ArticleSlug::parse("aide")?, &titles, at(0)?).await?;
    Ok(Desk { conn, reader, editor, publisher, shared, shelf, written: 0 })
}

impl Desk {
    async fn draft(&mut self, place: Place, lang: &str) -> R<ArticleId> {
        self.written += 1;
        let text = ArticleText { title: ArticleTitle::parse("Brouillon")?, body: ArticleBody::parse("brouillon")? };
        let slug = ArticleSlug::parse(&format!("page-{}", self.written))?;
        let new = NewArticle { place, locale: locale(lang)?, slug, text };
        Ok(articles::create(&mut self.conn, &self.editor, &new, at(0)?).await?)
    }

    async fn from(&mut self, id: ArticleId) -> R<(ArticleId, Version)> {
        Ok((id, articles::get(&mut self.conn, id).await?.revision))
    }

    async fn publish(&mut self, id: ArticleId, (title, body): (&str, &str), source: Option<i64>, hours: i64) -> R {
        let source = source.map(ArticleVersion::new).transpose()?;
        let text = ArticleText { title: ArticleTitle::parse(title)?, body: ArticleBody::parse(body)? };
        let from = self.from(id).await?;
        articles::revise(&mut self.conn, &self.editor, from, &text, source, at(hours)?).await?;
        let from = self.from(id).await?;
        articles::edit_step(&mut self.conn, &self.editor, from, EditStep::Submit, at(hours)?).await?;
        let from = self.from(id).await?;
        articles::publish(&mut self.conn, &self.publisher, from, at(hours)?).await?;
        Ok(())
    }

    /// Un original en ligne, en français.
    async fn page(&mut self, title: &str, body: &str, hours: i64) -> R<ArticleId> {
        let id = self.draft(Place::Original(self.shelf), "fr").await?;
        self.publish(id, (title, body), None, hours).await?;
        Ok(id)
    }

    async fn translate(&mut self, of: ArticleId, lang: &str, text: (&str, &str)) -> R<ArticleId> {
        let id = self.draft(Place::Translation { of, source: ArticleVersion::new(1)? }, lang).await?;
        self.publish(id, text, Some(1), 0).await?;
        Ok(id)
    }

    async fn step(&mut self, id: ArticleId, step: PublishStep) -> R {
        let from = self.from(id).await?;
        articles::publish_step(&mut self.conn, &self.publisher, from, step, at(0)?).await?;
        Ok(())
    }

    /// Un bulletin publié à l'heure 0, en ligne `lasts` heures.
    async fn bulletin(&mut self, severity: i64, lasts: i64, texts: &[(&str, &str, &str, &str)]) -> R<BulletinId> {
        let text = |(lang, title, message, workaround): &(&str, &str, &str, &str)| -> R<(Locale, BulletinText)> {
            Ok((locale(lang)?, BulletinText::parse(title, message, workaround)?))
        };
        let new = NewBulletin {
            severity: Severity::new(severity)?,
            symptoms: Vec::new(),
            lasts: Some(ExpectedHours::new(lasts)?),
            texts: texts.iter().map(text).collect::<R<_>>()?,
            products: std::collections::BTreeSet::new(),
        };
        let id = bulletins::create(&mut self.conn, &self.editor, &new, at(0)?).await?;
        let publish = Step::Publish(Phase::Investigating);
        bulletins::step(&mut self.conn, &self.publisher, (id, Version::INITIAL), publish, at(0)?).await?;
        Ok(id)
    }

    async fn response(&mut self, title: &str, hours: i64) -> R<SourceId> {
        let allowed = AllowedLinks::parse(&["example.org/aide"])?;
        let new = NewResponse {
            title: ResponseTitle::parse(title)?,
            scope: ResponseScope::Public,
            official: false,
            origin: locale("fr")?,
            original: Translation::new(ResponseText::parse("Texte.", TextKind::Common, &allowed)?, None)?,
        };
        let editor = Editor::Kb(&self.shared);
        Ok(SourceId::Response(responses::create(&mut self.conn, editor, &new, at(hours)?).await?))
    }

    async fn cards(&mut self, hours: i64, since: Option<i64>) -> R<sources::Cards> {
        Ok(sources::cards(&mut self.reader, at(hours)?, since.map(at).transpose()?).await?)
    }

    async fn chosen(&mut self, ids: &[SourceId], lang: &str, hours: i64) -> R<Vec<Source>> {
        Ok(sources::chosen(&mut self.reader, ids, locale(lang)?, at(hours)?, None).await?)
    }
}

fn ids(sources: &[Source]) -> Vec<SourceId> {
    sources.iter().map(Source::id).collect()
}

fn page(id: ArticleId, version: i64, section: Option<u16>) -> R<SourceId> {
    Ok(SourceId::Article { id, version: ArticleVersion::new(version)?, section })
}

/// Métadonnées d'un article valable de l'heure `from` à l'heure `until`.
fn period(from: i64, until: i64) -> R<ArticleInfo> {
    Ok(ArticleInfo {
        products: Codes::parse(&[])?,
        platforms: Codes::parse(&[])?,
        app_range: None,
        authority: Authority::Team,
        validity: Validity::new(Some(at(from)?), Some(at(until)?))?,
    })
}

/// Un article assez long pour être découpé en deux sections.
fn two_sections(first: &str, second: &str) -> String {
    format!("Intro.\n\n## Un\n\n{first}{}\n\n## Deux\n\n{second}", "a".repeat(limits::AI_ARTICLE_WHOLE_MAX_CHARS))
}

/// Seulement la version en ligne des originaux, dans leur période, avec les réponses, le plus récemment vérifié d'abord.
#[tokio::test]
async fn ac_p6_t2_only_live_articles_are_cards() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let old = desk.page("Écran", "Ancien texte.", 1).await?;
    let response = desk.response("Réponse", 2).await?;
    let recent = desk.page("Son", "Montez le volume.", 3).await?;
    desk.translate(recent, "en", ("Sound", "Turn it up.")).await?;
    desk.draft(Place::Original(desk.shelf), "fr").await?;
    for step in [PublishStep::Unpublish, PublishStep::Archive] {
        let gone = desk.page("Retiré", "Texte retiré.", 4).await?;
        desk.translate(gone, "en", ("Gone", "Gone.")).await?;
        desk.step(gone, step).await?;
    }
    // Une correction pas encore publiée ne se voit pas.
    let from = desk.from(old).await?;
    let secret = ArticleText { title: ArticleTitle::parse("Secret")?, body: ArticleBody::parse("secret")? };
    articles::revise(&mut desk.conn, &desk.editor, from, &secret, None, at(4)?).await?;

    let all = desk.cards(5, None).await?;
    assert_eq!(ids(&all.cards), [page(recent, 1, None)?, response, page(old, 1, None)?]);
    let texts: Vec<(&str, &str)> = all.cards.iter().map(|card| (card.title(), card.text())).collect();
    assert_eq!(texts, [("Son", "Montez le volume."), ("Réponse", "Texte."), ("Écran", "Ancien texte.")]);
    assert_eq!((all.stale, all.unread, all.too_long), (0, 0, 0));
    // Vérifié depuis l'heure 2, borne comprise.
    let fresh = desk.cards(5, Some(2)).await?;
    assert_eq!((ids(&fresh.cards), fresh.stale, fresh.unread), (vec![page(recent, 1, None)?, response], 1, 0));
    // « Toujours juste » compte comme une vérification.
    assert!(desk.cards(5, Some(4)).await?.cards.is_empty());
    let from = desk.from(recent).await?;
    article_shelf::confirm(&mut desk.conn, &desk.editor, from, at(4)?).await?;
    assert_eq!(ids(&desk.cards(5, Some(4)).await?.cards), [page(recent, 1, None)?]);
    Ok(())
}

/// Hors de sa période, un article n'est ni au sommaire ni relu.
#[tokio::test]
async fn ac_p6_t2_article_out_of_its_period_is_no_card() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.draft(Place::Original(desk.shelf), "fr").await?;
    let from = desk.from(id).await?;
    article_shelf::describe(&mut desk.conn, &desk.editor, from, &period(2, 4)?, at(0)?).await?;
    desk.publish(id, ("Ramadan", "Horaires de la mosquée."), None, 0).await?;
    let asked = [page(id, 1, None)?];
    for (hours, seen) in [(1, 0), (2, 1), (3, 1), (4, 0)] {
        assert_eq!(desk.cards(hours, None).await?.cards.len(), seen, "{hours}");
        assert_eq!(desk.chosen(&asked, "fr", hours).await?.len(), seen, "{hours}");
    }
    Ok(())
}

/// Un long article donne une fiche par section ; une section trop longue est comptée.
#[tokio::test]
async fn ac_p6_t2_long_article_gives_its_sections() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.page("Boîtier", &two_sections("Branchez. ", "Débranchez."), 1).await?;
    let huge = "b".repeat(limits::AI_SECTION_MAX_CHARS + 1);
    let half = desk.page("Autre", &format!("## A\n\nCourt.\n\n## B\n\n{huge}"), 0).await?;
    desk.page("Illisible", &format!("{}a", "> ".repeat(40)), 0).await?;
    let found = desk.cards(5, None).await?;
    assert_eq!(ids(&found.cards), [page(id, 1, Some(1))?, page(id, 1, Some(2))?, page(half, 1, Some(1))?]);
    assert_eq!((found.too_long, found.unread), (2, 0));
    let second = &found.cards[1];
    assert_eq!((second.title(), second.text()), ("Boîtier › Deux", "Intro.\n\nDébranchez."));
    assert_eq!((second.subject(), second.is_extract()), ("Débranchez.", true));
    // Dans l'ordre du choix ; une section inconnue manque.
    let asked = [page(half, 1, Some(1))?, page(id, 1, Some(9))?, page(id, 1, Some(2))?];
    let read = desk.chosen(&asked, "fr", 5).await?;
    assert_eq!(ids(&read), [asked[0], asked[2]]);
    assert_eq!(read[1].text(), "Intro.\n\nDébranchez.");
    // Republié entre le sommaire et la rédaction : le numéro peut désigner autre chose.
    desk.publish(id, ("Boîtier", &two_sections("Autre. ", "Autre.")), None, 2).await?;
    assert_eq!(ids(&desk.chosen(&asked, "fr", 5).await?), [asked[0]]);
    desk.step(half, PublishStep::Unpublish).await?;
    assert!(desk.chosen(&asked, "fr", 5).await?.is_empty());
    Ok(())
}

/// Langue demandée, sinon anglais, sinon original ; jamais une traduction en retard ni la section d'un autre plan.
#[tokio::test]
async fn ac_p6_t2_article_language_choice() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let id = desk.page("Boîtier", &two_sections("Branchez. ", "Débranchez."), 0).await?;
    let arabic = desk.translate(id, "ar", ("الجهاز", "مقدمة\n\n## واحد\n\nنص\n\n## اثنان\n\nافصل الجهاز.")).await?;
    let english = desk.translate(id, "en", ("Box", "## One\n\nPlug.\n\n## Two\n\nUnplug.")).await?;
    let german = desk.translate(id, "de", ("Gerät", "## Eins\n\nEin.")).await?;
    let asked = [page(id, 1, Some(2))?];
    for (lang, expected, title, text) in [
        ("fr", id, "Boîtier › Deux", "Intro.\n\nDébranchez."),
        ("ar", arabic, "الجهاز › اثنان", "مقدمة\n\nافصل الجهاز."),
        ("en", english, "Box › Two", "Unplug."),
        ("de", english, "Box › Two", "Unplug."),
        ("it", english, "Box › Two", "Unplug."),
    ] {
        let found = desk.chosen(&asked, lang, 1).await?;
        assert_eq!(ids(&found), [page(expected, 1, Some(2))?], "{lang}");
        assert_eq!((found[0].title(), found[0].text()), (title, text), "{lang}");
    }
    desk.step(english, PublishStep::Unpublish).await?;
    assert_eq!(ids(&desk.chosen(&asked, "de", 1).await?), asked, "ni les mêmes titres ni anglais");
    // Court et entier : le plan de la traduction ne compte pas. L'original changé, elle est en retard.
    let short = desk.page("Son", "## Volume\n\nMontez.", 0).await?;
    let translated = desk.translate(short, "de", ("Ton", "Lauter.")).await?;
    assert_eq!(ids(&desk.chosen(&[page(short, 1, None)?], "de", 1).await?), [page(translated, 1, None)?]);
    desk.publish(short, ("Son", "## Volume\n\nMontez."), None, 0).await?;
    assert_eq!(ids(&desk.chosen(&[page(short, 2, None)?], "de", 1).await?), [page(translated, 1, None)?], "même texte");
    desk.publish(short, ("Son", "Baissez."), None, 0).await?;
    assert_eq!(ids(&desk.chosen(&[page(short, 3, None)?], "de", 1).await?), [page(short, 3, None)?]);
    desk.step(german, PublishStep::Archive).await?;
    // Une traduction hors de sa propre période laisse la place à l'original ; un original retiré emporte la sienne.
    let page_id = desk.page("Image", "Ouvrez.", 0).await?;
    let limited = desk.draft(Place::Translation { of: page_id, source: ArticleVersion::new(1)? }, "de").await?;
    let from = desk.from(limited).await?;
    article_shelf::describe(&mut desk.conn, &desk.editor, from, &period(2, 4)?, at(0)?).await?;
    desk.publish(limited, ("Bild", "Offen."), Some(1), 0).await?;
    let asked = [page(page_id, 1, None)?];
    for (hours, expected) in [(1, page_id), (2, limited), (3, limited), (4, page_id)] {
        assert_eq!(ids(&desk.chosen(&asked, "de", hours).await?), [page(expected, 1, None)?], "{hours}");
    }
    desk.step(page_id, PublishStep::Unpublish).await?;
    assert!(desk.chosen(&asked, "de", 2).await?.is_empty());
    Ok(())
}

/// Les bulletins en cours passent devant, du plus grave au moins grave ; échu ou clos, un bulletin manque.
#[tokio::test]
async fn ac_p6_t2_only_current_bulletins_are_cards() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let response = desk.response("Réponse", 0).await?;
    let texts =
        [("ar", "عطل", "نبحث.", ""), ("en", "Outage", "We are looking.", "Restart."), ("fr", "Panne", "Oui.", "")];
    let minor = desk.bulletin(2, 5, &texts).await?;
    let major = desk.bulletin(4, 2, &[("ar", "عطل", "نبحث.", ""), ("fr", "Panne", "Nous cherchons.", "")]).await?;
    let (minor_id, major_id) = (SourceId::Bulletin(minor), SourceId::Bulletin(major));
    // Une fiche jamais vérifiée depuis longtemps est écartée ; un bulletin a sa propre fin.
    let found = desk.cards(1, Some(1)).await?;
    assert_eq!((ids(&found.cards).len(), found.stale), (2, 1));
    let found = desk.cards(1, None).await?;
    assert_eq!(ids(&found.cards), [major_id, minor_id, response]);
    let card = &found.cards[1];
    assert_eq!((card.lang(), card.title()), (locale("en")?, "Incident en cours : Outage"));
    assert_eq!((card.text(), card.is_extract()), ("We are looking.\nRestart.", false));
    assert_eq!(found.cards[0].lang(), locale("ar")?, "sans anglais : la première par code");
    let read = desk.chosen(&[minor_id, response, major_id], "fr", 1).await?;
    assert_eq!(ids(&read), [minor_id, response, major_id]);
    assert_eq!((read[0].title(), read[2].text()), ("Incident en cours : Panne", "Nous cherchons."));
    assert_eq!(ids(&desk.cards(2, None).await?.cards), [minor_id, response], "échu");
    assert_eq!(ids(&desk.chosen(&[major_id, minor_id], "it", 2).await?), [minor_id]);
    bulletins::step(&mut desk.conn, &desk.publisher, (minor, Version::new(1)?), Step::Resolve, at(2)?).await?;
    assert_eq!(ids(&desk.cards(2, None).await?.cards), [response], "clos");
    Ok(())
}

/// Au-delà de `AI_SOURCES_SCANNED_MAX` fiches, le reste n'est pas lu, et il est compté.
#[tokio::test]
async fn ac_p6_t2_cards_bounded_and_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let sections: String = (0..40).map(|n| format!("## T{n}\n\n{}\n\n", "a".repeat(100))).collect();
    for n in 0..14 {
        desk.page(&format!("Page {n}"), &sections, n).await?;
    }
    let found = desk.cards(20, None).await?;
    // 13 pages de 40 sections : la dernière lue dépasse la borne, la suivante ne l'est pas.
    assert_eq!((found.cards.len(), found.unread, found.stale), (520, 1, 0));
    Ok(())
}
