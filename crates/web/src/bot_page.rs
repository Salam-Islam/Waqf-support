//! Parcours public du bot (P5-T4a, BOT §3 et §9, ADR 0024) : `GET /w/v1/bot`, dans le cadre du formulaire. Le serveur choisit le
//! parcours et rend tous ses écrans d'un coup, le formulaire en dernier (P5-T15c, ADR 0027) ; un clic suit un lien dans la page, sans
//! requête. Les réponses du visiteur ne partent qu'avec sa demande. Ni cookie, ni session, ni paramètre de version. Tout ce qui n'est pas un parcours à montrer mène au formulaire, sans dire pourquoi.
//!
//! Deux sources : le bot d'exemple du dépôt, écrit dans le binaire et servi sans base, ou la version en marche (P5-T4b),
//! contrôlée comme au démarrage.

use std::collections::BTreeMap;
use std::sync::Arc;

use askama::Template;
use axum::extract::State;
use axum::http::header::{CONTENT_SECURITY_POLICY, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use domain::article_image::address;
use domain::bot::Label;
use domain::bot::graph::trail::{Trail, VersionMark};
use domain::bot::graph::walk::{Origin, Visit, choose};
use domain::bot::graph::{
    AnswerKind, Body, Channel, Choice, DIGIT_ZEROS, Flow, FlowId, FlowKind, Go, Graph, Said, Screens, ScreensError,
    View, VisitPage, Word,
};
use domain::public_site::PublicBot;
use domain::response::AllowedLinks;
use domain::richtext::{Block, Inline};
use domain::{ArticleId, ArticleImageId, Locale, Timestamp, limits};
use kb::bot_format::{GraphExchange, read_graph};
use sqlx::PgPool;
use store::bot::BotStoreError;
use store::bot_live::{self, Pointer};
use store::service_settings::PublicSite;
use tokio::sync::Mutex;
use tracing::Instrument;

use crate::bot_cards::{self, Card, Cards};
use crate::contact_page::{Form, asked_language, language_codes};
use crate::frame::OwnPolicy;
use crate::help_media::Peer;
use crate::{AppState, BotSource, assets, i18n, no_store, render};

/// La page de démonstration (P5-T4d), que le bouton nomme à l'outil comme toute page visitée.
pub(crate) const DEMO: &str = "/demo";

/// Le bot d'exemple, neutre, seul bot du dépôt (F-BOT-1).
pub(crate) const EXAMPLE: &[u8] = include_bytes!("../../../docs/bot-exemple.json");

/// Langues que la page sait parler (boutons fixes) : code, sens, nom.
pub(crate) const LANGUAGES: [(&str, &str, &str); 3] =
    [("fr", "ltr", "Français"), ("ar", "rtl", "العربية"), ("en", "ltr", "English")];

/// Un bot prêt à servir : les écrans de chaque parcours, dans chaque langue servie que la page parle.
pub(crate) struct Bot {
    graph: Graph,
    languages: Vec<Locale>,
    pages: Vec<(FlowId, Locale, Screens)>,
    /// Désigne la version en marche dans le lien vers le formulaire ; `None` : bot d'exemple.
    mark: Option<VersionMark>,
    sizes: Sizes,
}

/// Largeur et hauteur des images : leur place est réservée, aucun bouton ne bouge sous le doigt quand elles arrivent.
pub(crate) type Sizes = BTreeMap<ArticleImageId, (i32, i32)>;

/// Images écrites dans la page (aperçu).
pub(crate) type Pictures = BTreeMap<ArticleImageId, String>;

impl Bot {
    /// Tout ou rien : un seul parcours impossible à montrer refuse le bot.
    fn new(exchange: &GraphExchange, served: &[Locale], mark: Option<VersionMark>) -> Result<Self, ScreensError> {
        let graph = exchange.draft().graph().clone();
        let languages = spoken(served);
        let mut pages = Vec::new();
        for flow in graph.flows().iter().filter(|flow| !matches!(flow.kind, FlowKind::Sub { .. })) {
            for locale in &languages {
                pages.push((flow.id, *locale, exchange.screens(flow.id, locale)?));
            }
        }
        Ok(Self { graph, languages, pages, mark, sizes: Sizes::new() })
    }

    fn speaks(&self, code: &str) -> bool {
        self.languages.iter().any(|l| l.as_str() == code)
    }

    pub(crate) fn meets(&self, visit: &Visit) -> Met<'_> {
        meets(&self.graph, &self.languages, visit)
    }

    fn screens(&self, visit: &Visit) -> Option<&Screens> {
        let Met::Flow(flow) = self.meets(visit) else { return None };
        self.pages.iter().find(|(id, locale, _)| *id == flow.id && *locale == visit.locale).map(|(.., screens)| screens)
    }
}

/// Parmi les langues servies, celles que la page parle.
pub(crate) fn spoken(served: &[Locale]) -> Vec<Locale> {
    served.iter().filter(|l| LANGUAGES.iter().any(|(code, ..)| *code == l.as_str())).copied().collect()
}

/// Ce qu'un visiteur trouve en ouvrant le bot.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Met<'g> {
    Form,
    /// Le bot ne parle pas sa langue : il en choisit une autre.
    OtherLanguage,
    Flow(&'g Flow),
}

/// La seule décision, pour la page publique comme pour « Qui voit quoi ? » (AC-BOT-11). `languages` : voir [`spoken`].
pub(crate) fn meets<'g>(graph: &'g Graph, languages: &[Locale], visit: &Visit) -> Met<'g> {
    if languages.is_empty() {
        return Met::Form;
    }
    if !languages.contains(&visit.locale) {
        return Met::OtherLanguage;
    }
    let flow = choose(graph, &[], visit);
    graph.flows().iter().find(|other| Some(other.id) == flow).map_or(Met::Form, Met::Flow)
}

/// Le bot que le public voit en ce moment ; `None` : le formulaire.
pub(crate) async fn today(state: &AppState, source: &Source) -> Option<Arc<Bot>> {
    tokio::time::timeout(limits::WIDGET_HOME_WAIT, source.bot(state)).await.ok().flatten()
}

/// Le dernier chargement de la version en marche : quand, pour quel pointeur et quels liens permis, et le bot s'il a réussi.
pub(crate) struct Kept {
    read_at: Timestamp,
    pointer: Pointer,
    links: AllowedLinks,
    bot: Option<Arc<Bot>>,
}

/// D'où vient le bot montré au public (voir [`Door`]).
#[derive(Clone)]
pub(crate) enum Source {
    Example(Arc<Bot>),
    Live(Arc<Mutex<Option<Kept>>>),
}

/// Qui décide de ce que le public trouve (P2-T37d).
pub(crate) enum Door {
    /// La configuration du serveur (`"off"` ou `"example"`) : l'écran n'y peut rien.
    Server(Option<Source>),
    /// L'écran « Site public » ; `start` vaut jusqu'à son premier enregistrement.
    Screen { start: PublicBot, live: Source, reader: bool },
}

impl Door {
    /// `reader` : la base se lit au rôle `app_ro`, sans quoi aucune version ne se contrôle. `None` : bot d'exemple illisible.
    pub(crate) fn new(file: Option<BotSource>, reader: bool) -> Option<Self> {
        let start = match file {
            Some(BotSource::Off) => return Some(Self::Server(None)),
            Some(BotSource::Example) => return Some(Self::Server(Some(Source::example()?))),
            Some(BotSource::Live) => PublicBot::Live,
            None => PublicBot::Off,
        };
        Some(Self::Screen { start, live: Source::live(), reader })
    }

    pub(crate) fn source(&self, site: &PublicSite) -> Option<&Source> {
        match self {
            Self::Server(source) => source.as_ref(),
            // Sans lecteur, aucune version ne se contrôle : ni page, ni image, ni chiffre, même déjà choisi.
            Self::Screen { live, reader, .. } => (*reader && self.chosen(site) == PublicBot::Live).then_some(live),
        }
    }

    /// Ce que l'écran a choisi, sinon le départ. Base muette depuis le démarrage : rien ne s'ouvre.
    pub(crate) fn chosen(&self, site: &PublicSite) -> PublicBot {
        match self {
            Self::Screen { start, .. } if !site.unread => site.bot.unwrap_or(*start),
            _ => PublicBot::Off,
        }
    }
}

impl Source {
    /// Le bot d'exemple du binaire ; `None` : illisible, le démarrage est refusé.
    pub(crate) fn example() -> Option<Self> {
        let exchange = read_graph(EXAMPLE, &AllowedLinks::default(), &Label::parse("Exemple").ok()?).ok()?;
        let served: Vec<Locale> = LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect();
        Some(Self::Example(Arc::new(Bot::new(&exchange, &served, None).ok()?)))
    }

    pub(crate) fn live() -> Self {
        Self::Live(Arc::default())
    }

    pub(crate) fn is_live(&self) -> bool {
        matches!(self, Self::Live(_))
    }

    /// `None` : rien à montrer. La version en marche se relit à chaque visite par son pointeur ; son contenu, gardé en
    /// mémoire, seulement quand le pointeur ou les liens permis ont changé, ou `BOT_LOAD_RETRY` après un échec.
    pub(crate) async fn bot(&self, state: &AppState) -> Option<Arc<Bot>> {
        let kept = match self {
            Self::Example(bot) => return Some(Arc::clone(bot)),
            Self::Live(kept) => kept,
        };
        // La liste des liens permis se relit avec lui : un site retiré arrête la version qui le cite.
        let server = state.settings.allowed_links.clone();
        let read = state.help.read(&state.pool, move |conn| {
            Box::pin(async move {
                let Some(pointer) = bot_live::pointer(&mut *conn).await? else { return Ok(None) };
                Ok::<_, BotStoreError>(Some((pointer, store::links::in_force(conn, &server).await?)))
            })
        });
        let (pointer, links) = read.await.ok()??;
        // Un seul chargement à la fois : les autres visites attendent le sien.
        let mut kept = Arc::clone(kept).lock_owned().await;
        let now = state.clock.now();
        if let Some(last) = kept.as_ref().filter(|last| last.pointer == pointer && last.links == links) {
            // Horloge revenue en arrière (`None`) : nouvel essai.
            let waits = now.duration_since(last.read_at).is_some_and(|age| age < limits::BOT_LOAD_RETRY);
            if last.bot.is_some() || waits {
                return last.bot.clone();
            }
        }
        let (pool, audit) = (state.pool.clone(), state.reports.clone());
        // Dans sa propre tâche : un visiteur parti n'interrompt pas un chargement que les suivants attendent.
        let load = async move {
            let loaded =
                tokio::time::timeout(limits::BOT_LOAD_TIMEOUT, loaded(&pool, audit.as_ref(), &links, now)).await;
            let (pointer, bot) = match loaded.unwrap_or_else(|_| Err("délai dépassé".to_owned())) {
                Ok(Some((pointer, bot))) => (pointer, Some(Arc::new(bot))),
                Ok(None) => (pointer, None),
                Err(error) => {
                    tracing::error!(%error, "bot public : version en marche impossible à charger");
                    (pointer, None)
                }
            };
            *kept = Some(Kept { read_at: now, pointer, links, bot: bot.clone() });
            bot
        };
        tokio::spawn(load.in_current_span()).await.ok().flatten()
    }
}

/// La version en marche, contrôlée, et ses écrans. L'erreur ne porte aucun texte du bot.
async fn loaded(
    pool: &PgPool,
    audit: Option<&PgPool>,
    links: &AllowedLinks,
    now: Timestamp,
) -> Result<Option<(Pointer, Bot)>, String> {
    // Le lecteur d'abord : en panne, il ne retient aucune connexion de l'équipe.
    let mut reader = audit.ok_or("journal d'audit non réglé")?.acquire().await.map_err(|e| e.to_string())?;
    let mut conn = pool.acquire().await.map_err(|e| e.to_string())?;
    let running = bot_live::load_running(&mut conn, &mut reader, links, now).await.map_err(|e| e.to_string())?;
    let Some(running) = running else { return Ok(None) };
    let made = move || {
        Bot::new(&running.exchange, &running.languages, Some(running.mark))
            .map(|bot| (running.pointer, Bot { sizes: running.sizes, ..bot }))
    };
    let made = tokio::task::spawn_blocking(made).await.map_err(|_| "écrans non calculés")?;
    made.map(Some).map_err(|e| e.to_string())
}

#[derive(Template)]
#[template(path = "parcours.html")]
pub(crate) struct Page<'a> {
    pub(crate) tr: i18n::Tr<'a>,
    /// Langues servies : code, sens, nom, adresse.
    pub(crate) languages: Vec<Offered>,
    pub(crate) asked: &'a Asked,
    /// `None` : langue non servie, la personne en choisit une autre.
    pub(crate) screens: Option<&'a Screens>,
    pub(crate) mark: Option<VersionMark>,
    pub(crate) sizes: &'a Sizes,
    pub(crate) cards: &'a Cards,
    /// `None` : démonstration, ou langue non servie.
    pub(crate) form: Option<Form<'a>>,
    /// L'aperçu de l'équipe, dans un cadre isolé : rien qui sorte de la page, images écrites dedans.
    pub(crate) preview: Option<&'a Pictures>,
}

/// Une langue que le visiteur peut prendre.
pub(crate) struct Offered {
    code: &'static str,
    dir: &'static str,
    name: &'static str,
    /// La même visite dans cette langue, au premier écran du parcours : la langue vient d'être choisie.
    href: String,
    /// « Choisissez votre langue », dans cette langue.
    invitation: String,
}

pub(crate) fn offered(i18n: &i18n::I18n, asked: &Asked, speaks: impl Fn(&str) -> bool) -> Vec<Offered> {
    let offer = |&(code, dir, name): &(&'static str, &'static str, &'static str)| Offered {
        code,
        dir,
        name,
        href: format!("{}#e0", asked.address(code)),
        invitation: i18n.of_address(code).msg("bot-choose"),
    };
    LANGUAGES.iter().filter(|(code, ..)| speaks(code)).map(offer).collect()
}

impl Page<'_> {
    /// Le visiteur choisit sa langue avant le parcours, sauf quand le bot n'en parle qu'une.
    fn chooses(&self) -> bool {
        self.screens.is_some() && self.languages.len() > 1
    }

    /// La sorte de champ que lit `waqf-parcours.js`, et le texte qui dit ce qu'on y écrit.
    fn field(&self, answer: &AnswerKind) -> (&'static str, &'static str) {
        match answer {
            AnswerKind::ShortText => ("court", "bot-field-short"),
            AnswerKind::LongText => ("long", "bot-field-long"),
            AnswerKind::Number | AnswerKind::Identifier => ("chiffres", "bot-field-digits"),
            AnswerKind::Date => ("date", "bot-field-date"),
            AnswerKind::Email => ("email", "bot-field-email"),
        }
    }

    /// `None` : l'aperçu ne l'a pas, sa description la remplace.
    fn picture(&self, image: &ArticleImageId) -> Option<String> {
        self.preview.map_or_else(|| Some(address(*image)), |pictures| pictures.get(image).cloned())
    }

    fn size(&self, image: &ArticleImageId) -> Option<(i32, i32)> {
        self.sizes.get(image).copied()
    }

    fn card(&self, article: &ArticleId) -> Option<&Card> {
        self.cards.get(article)
    }

    /// Ce qui se montre avant l'écran : un article sans carte n'y laisse aucune ligne.
    fn said<'s>(&self, view: &'s View) -> Vec<&'s Said> {
        let shown = |said: &&Said| if let Said::Article(id) = said { self.cards.contains_key(id) } else { true };
        view.said.iter().filter(shown).collect()
    }

    /// Le zéro de chaque écriture de chiffres que le domaine lit.
    fn zeros(&self) -> String {
        DIGIT_ZEROS.iter().collect()
    }

    /// Ce que le lien vers le formulaire dit du parcours suivi (P5-T4c2).
    fn from(&self, origin: &Origin) -> Option<String> {
        self.mark.map(|version| Trail { version, origin: *origin }.encode())
    }

    /// Le formulaire dont une liste emprunte la preuve de travail. `None` : rien ne peut y partir (démonstration, bot d'exemple).
    fn sends(&self) -> Option<&Form<'_>> {
        self.form.as_ref().filter(|_| self.mark.is_some())
    }

    /// La version dont les écrans se comptent (P5-T8a). `None` : démonstration, bot d'exemple ou aperçu.
    fn counts(&self) -> Option<VersionMark> {
        self.sends().and(self.mark)
    }

    /// Le premier écran en dernier (voir le gabarit).
    fn ordered<'s>(&self, screens: &'s Screens) -> impl Iterator<Item = (usize, &'s View)> {
        screens.views().iter().enumerate().skip(1).chain(screens.views().iter().enumerate().take(1))
    }
}

/// La même CSP, avec en plus les images servies par l'outil (ADR 0027).
pub(crate) fn with_images(policy: &HeaderValue) -> HeaderValue {
    let open = policy.to_str().map(|policy| policy.replacen("img-src data:", "img-src 'self' data:", 1));
    // Illisible (jamais) : la règle fermée, et l'image ne se montre pas.
    open.ok().and_then(|open| HeaderValue::from_str(&open).ok()).unwrap_or_else(|| policy.clone())
}

/// Ce que l'adresse dit de la visite, déclaré par le visiteur : il choisit un parcours, jamais un droit.
pub(crate) struct Asked {
    pub(crate) page: Option<VisitPage>,
    pub(crate) channel: Channel,
    /// Ouvert depuis la démonstration, avec le bot d'exemple seulement.
    pub(crate) demo: bool,
}

impl Asked {
    pub(crate) fn read(state: &AppState, uri: &Uri) -> Self {
        let query = uri.query().unwrap_or_default().as_bytes();
        let find = |wanted: &str| url::form_urlencoded::parse(query).find(|(name, _)| name == wanted).map(|(_, v)| v);
        let channel = if find("channel").as_deref() == Some("app") { Channel::App } else { Channel::Site };
        let page = find("page").and_then(|page| VisitPage::read(&page));
        let demo = matches!(state.bot(), Some(Source::Example(_)))
            && page.as_ref().is_some_and(|page| page.as_prefix().as_str() == DEMO);
        Self { page, channel, demo }
    }

    /// La même visite, dans cette langue : la requête d'une page du cadre.
    pub(crate) fn address(&self, lang: &str) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("lang", lang);
        if let Some(page) = &self.page {
            query.append_pair("page", page.as_prefix().as_str());
        }
        if self.channel == Channel::App {
            query.append_pair("channel", self.channel.code());
        }
        format!("?{}", query.finish())
    }

    /// L'adresse du formulaire. Venu de la démonstration, il le reste : rien ne s'y envoie.
    pub(crate) fn form(&self, lang: &str) -> String {
        if self.demo { format!("/w/v1/form?lang={lang}&page={DEMO}") } else { format!("/w/v1/form?lang={lang}") }
    }
}

pub(crate) async fn page(State(state): State<AppState>, uri: Uri, headers: HeaderMap, peer: Peer) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    let tr = asked_language(&state, &uri, &headers);
    let asked = Asked::read(&state, &uri);
    let form = no_store(Redirect::to(&asked.form(tr.lang())).into_response());
    let Some(source) = state.bot() else { return form };
    // Mêmes limites que les pages du centre d'aide, comptées à part.
    if state.help.bot.hit(&state, &headers, peer).is_err() {
        return form;
    }
    let Some(bot) = today(&state, source).await else { return form };
    // Le parcours a ses langues : celle qu'il sert se choisit, même si l'organisation ne la propose pas ailleurs (P2-T41).
    let served = language_codes(&uri).find(|code| bot.speaks(code));
    let tr = served.map_or(tr, |code| state.i18n.of_address(&code));
    let languages = offered(&state.i18n, &asked, |code| bot.speaks(code));
    let Ok(locale) = Locale::parse(tr.lang()) else { return form };
    let visit = Visit { channel: asked.channel, page: asked.page.clone(), locale };
    let screens = bot.screens(&visit);
    if screens.is_none() && bot.meets(&visit) != Met::OtherLanguage {
        return form;
    }
    let form = async {
        if screens.is_some() && !asked.demo {
            Some(Form::after_bot(&state, &desk, tr.lang(), asked.address(tr.lang())).await)
        } else {
            None
        }
    };
    // Ensemble : une base qui traîne ne fait attendre qu'une fois.
    let (form, cards) = tokio::join!(form, bot_cards::cards(&state, screens, tr.lang()));
    // Le formulaire appelle l'outil ; sans lui, la page n'appelle rien.
    let policy = if form.is_some() { desk.frame_policy() } else { desk.home_policy() };
    let said = screens.map_or(&[][..], Screens::views).iter().flat_map(|view| &view.said);
    let images = said.into_iter().any(|said| matches!(said, Said::Image(..)));
    let policy = if images || tr.logo().is_some() { with_images(&policy) } else { policy };
    let mut response = no_store(render(&Page {
        tr,
        languages,
        asked: &asked,
        screens,
        mark: bot.mark,
        sizes: &bot.sizes,
        cards: &cards,
        form,
        preview: None,
    }));
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, policy);
    own.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    response.extensions_mut().insert(OwnPolicy);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARTICLE: &str = "0193b5f0-0000-7000-8000-0000000000a1";

    /// Une langue servie que la page ne parle pas : son visiteur en choisit une autre, il ne lit pas une page sans texte.
    #[test]
    fn ac_p5_t12_unspoken_language_is_not_kept() -> Result<(), domain::LocaleError> {
        let [fr, de, ar] = ["fr", "de", "ar"].map(Locale::parse);
        let (fr, de, ar) = (fr?, de?, ar?);
        assert_eq!(spoken(&[fr, de, ar]), [fr, ar]);
        assert_eq!(spoken(&[de]), []);
        Ok(())
    }

    /// P5-T15g : une carte dit son titre et son résumé comme du texte, et tient dans ce que compte le domaine ; sans carte, il ne
    /// reste aucune ligne vide.
    #[test]
    fn ac_p5_t15_article_card_is_plain_text() -> Result<(), Box<dyn std::error::Error>> {
        let file = format!(
            r#"{{"format":3,"flows":[{{"id":1,"name":"A","kind":"default","blocks":[{{"id":1,"type":"start","next":2}},
            {{"id":2,"type":"article","article":"{ARTICLE}","next":3}},{{"id":3,"type":"team"}}]}}],"responses":[]}}"#
        );
        let exchange = read_graph(file.as_bytes(), &AllowedLinks::default(), &Label::parse("Essai")?)
            .map_err(|e| format!("{e:?}"))?;
        let locale = Locale::parse("fr")?;
        let bot = Bot::new(&exchange, &[locale], None)?;
        let screens = bot.screens(&Visit { channel: Channel::Site, page: None, locale });
        let asked = Asked { page: None, channel: Channel::Site, demo: false };
        let i18n = i18n::I18n::load()?;
        let shown = |cards: &Cards| {
            let (tr, languages, sizes) = (i18n.of_address("fr"), vec![], &bot.sizes);
            Page { tr, languages, asked: &asked, screens, mark: None, sizes, cards, form: None, preview: None }.render()
        };
        let card = |summary: &str| -> Result<Cards, domain::IdError> {
            let (path, title) = ("/fr/ecran/veille".to_owned(), "L'écran <noir>".to_owned());
            Ok(Cards::from([(ArticleId::parse(ARTICLE)?, Card { path, title, summary: summary.to_owned() })]))
        };
        let link =
            r#"<p><a href="/fr/ecran/veille" target="_blank" rel="noopener noreferrer">L&#39;écran &#60;noir&#62;</a>"#;
        assert_eq!(
            crate::bot_cards::bytes(&card("Un <mot>.")?),
            16 + 15 + 9,
            "adresse, titre et résumé, pour la mémoire"
        );
        let html = shown(&card("Un <mot>.")?)?;
        assert!(html.contains(&format!("{link}<br><small>Un &#60;mot&#62;.</small></p>")), "{html}");
        assert!(html.contains(r#"aria-describedby="s0""#) && html.contains(r#"<div id="s0">"#));
        assert!(shown(&card("")?)?.contains(&format!("{link}</p>")), "article sans texte simple");
        let html = shown(&Cards::new())?;
        // Entre guillemets : l'empreinte d'une feuille peut contenir « s0 » par hasard.
        assert!(!html.contains(r#""s0""#) && !html.contains("<p></p>") && html.contains(r#"<h2 id="t0">"#), "{html}");
        Ok(())
    }

    /// P5-T15e : un lien et une vidéo s'ouvrent ailleurs, disent où ils mènent, et tiennent dans ce que compte le domaine.
    #[test]
    fn ac_p5_t15_link_and_video_name_their_site() -> Result<(), Box<dyn std::error::Error>> {
        let file = r#"{"format":3,"flows":[{"id":1,"name":"A","kind":"default","blocks":[{"id":1,"type":"start","next":2},
            {"id":2,"type":"link","text":{"fr":"Lire <l'aide>"},"url":"https://example.org/aide/a","next":3},
            {"id":3,"type":"video","text":{"fr":"Voir"},"url":"https://www.youtube.com/watch?v=dQw4w9_Wg-Q&t=3723s","next":4},
            {"id":4,"type":"video","text":{"fr":"Revoir"},"url":"https://www.youtube.com/watch?v=dQw4w9_Wg-Q","next":5},
            {"id":5,"type":"team"}]}],"responses":[]}"#;
        let links = AllowedLinks::parse(&["example.org/aide"])?;
        let exchange = read_graph(file.as_bytes(), &links, &Label::parse("Essai")?).map_err(|e| format!("{e:?}"))?;
        let locale = Locale::parse("fr")?;
        let bot = Bot::new(&exchange, &[locale], None)?;
        let screens = bot.screens(&Visit { channel: Channel::Site, page: None, locale });
        let asked = Asked { page: None, channel: Channel::Site, demo: false };
        let tr = i18n::I18n::load()?;
        let tr = tr.of_address("fr");
        let html = Page {
            tr,
            languages: vec![],
            asked: &asked,
            screens,
            mark: None,
            sizes: &bot.sizes,
            cards: &Cards::new(),
            form: None,
            preview: None,
        }
        .render()?;
        let to = r#"" target="_blank" rel="noopener noreferrer">"#;
        let shown = [
            ("https://example.org/aide/a", "Lire &#60;l&#39;aide&#62;", "example.org"),
            ("https://www.youtube.com/watch?v=dQw4w9_Wg-Q&#38;t=3723s", "Voir", "YouTube (1:02:03)"),
            ("https://www.youtube.com/watch?v=dQw4w9_Wg-Q", "Revoir", "YouTube"),
        ];
        let lines: Vec<String> = shown
            .iter()
            .map(|(url, text, site)| format!(r#"<p><a href="{url}{to}{text}</a> <small dir="ltr">{site}</small></p>"#))
            .collect();
        assert!(html.contains(&lines.concat()), "{html}");
        for (line, (url, text, _)) in lines.iter().zip(shown) {
            assert!(line.len() - url.len() - text.len() <= 128, "{line}");
        }
        Ok(())
    }

    /// P5-T16b : l'écran d'une liste dit ce qui part, à qui et pourquoi, et tient dans ce que compte le domaine ; en démonstration, il
    /// n'a rien à envoyer.
    #[test]
    fn ac_p5_t16_list_screen_written_before_any_send() -> Result<(), Box<dyn std::error::Error>> {
        let file = r#"{"format":3,"flows":[{"id":1,"name":"A","kind":"default","blocks":[{"id":1,"type":"start","next":20},
            {"id":20,"type":"question","text":{"fr":"Prénom ?","ar":"الاسم؟","en":"Name?"},"name":"P","answer":"short_text",
             "fallback":{"fr":"ami","ar":"صديقنا","en":"friend"},"received":90,"skipped":90},
            {"id":90,"type":"list","text":{"fr":"{{20}}, <merci>","ar":"{{20}}, <merci>","en":"{{20}}, <merci>"},
             "list":"0193b5f0-0000-7000-8000-0000000000d1"}]}],"responses":[]}"#;
        let exchange = read_graph(file.as_bytes(), &AllowedLinks::default(), &Label::parse("Essai")?)
            .map_err(|e| format!("{e:?}"))?;
        let i18n = i18n::I18n::load()?;
        let asked = Asked { page: None, channel: Channel::Site, demo: false };
        for (code, ..) in LANGUAGES {
            let locale = Locale::parse(code)?;
            let mark = VersionMark::of(&[0xff; 32]);
            let bot = Bot::new(&exchange, &[locale], mark)?;
            let screens = bot.screens(&Visit { channel: Channel::Site, page: None, locale }).ok_or("aucun parcours")?;
            let tr = i18n.of_address(code);
            let shown = |mark: Option<VersionMark>, form: bool| {
                let tr = i18n.of_address(code);
                let form = form.then(|| Form {
                    contact: "aide@example.org",
                    privacy: "https://www.example.org/vie-privee?l=<fr>".to_owned(),
                    hours: None,
                    products: Arc::default(),
                    again: String::new(),
                    leaving: "bot-leaving",
                    after_bot: true,
                });
                let (languages, sizes, cards) = (vec![], &bot.sizes, &Cards::new());
                let preview = None;
                Page { tr, languages, asked: &asked, screens: Some(screens), mark, sizes, cards, form, preview }
                    .render()
            };
            let html = shown(mark, true)?;
            let screen =
                html.split_once(r#"<h2 id="t1">"#).and_then(|(_, rest)| rest.split_once("<ul class=\"choix\""));
            let (screen, links) = screen.ok_or("écran de la liste")?;
            assert!(screen.len() - "{{20}}, <merci>".len() <= 1_600, "{code} : {}", screen.len());
            let thanks = r#"<div tabindex="-1" hidden><p><bdi data-reponse="20">"#;
            for wanted in [
                "data-liste ",
                &format!(r#"<button type="button">{}</button>"#, tr.msg("track-send")),
                &tr.msg("bot-list-notice"),
                r#"href="https://www.example.org/vie-privee?l=&#60;fr&#62;""#,
                thanks,
                "</bdi>, &#60;merci&#62;</p>",
            ] {
                assert!(screen.contains(wanted), "{code} {wanted} : {screen}");
            }
            // Le même écran sert à l'essai dans un vrai navigateur (`e2e/tests/listes.spec.ts`).
            let whole = html
                .split_once(r#"<section class="ecran" id="e1""#)
                .and_then(|(_, rest)| rest.split_once("</section>"));
            let whole = format!(r#"<section class="ecran" id="e1"{}</section>"#, whole.ok_or("écran")?.0);
            let kept = [
                ("fr", include_str!("../tests/fixtures/liste.fr.html")),
                ("ar", include_str!("../tests/fixtures/liste.ar.html")),
            ];
            for (_, kept) in kept.iter().filter(|(lang, _)| *lang == code) {
                assert_eq!(
                    whole,
                    kept.trim_end(),
                    "écran changé : recopier celui-ci dans tests/fixtures/liste.{code}.html"
                );
            }
            // D'où part l'envoi, et par où écrire si l'on attend une réponse.
            assert!(
                links.contains(r##"href="#ecrire" data-from="ffffffffffffffff.1.90.0.w" data-tap="w""##),
                "{links}"
            );
            // Démonstration, ou bot d'exemple que rien ne désigne : aucun bouton qui échouerait.
            for (mark, form) in [(mark, false), (None, true)] {
                let html = shown(mark, form)?;
                assert!(html.contains(&*tr.msg("bot-list-demo")) && !html.contains("data-liste"), "{html}");
            }
        }
        Ok(())
    }

    /// P5-T15f : une image se lit à son écran seulement, avec sa description, et tient dans ce que compte le domaine.
    #[test]
    fn ac_p5_t15_image_written_lazily_with_its_description() -> Result<(), Box<dyn std::error::Error>> {
        const IMAGE: &str = "0193b5f0-0000-7000-8000-0000000000c1";
        let file = format!(
            r#"{{"format":3,"flows":[{{"id":1,"name":"A","kind":"default","blocks":[{{"id":1,"type":"start","next":2}},
            {{"id":2,"type":"image","text":{{"fr":"Écran \"noir\""}},"image":"{IMAGE}","next":3}},
            {{"id":3,"type":"team"}}]}}],"responses":[]}}"#
        );
        let exchange = read_graph(file.as_bytes(), &AllowedLinks::default(), &Label::parse("Essai")?)
            .map_err(|e| format!("{e:?}"))?;
        let locale = Locale::parse("fr")?;
        let bot = Bot::new(&exchange, &[locale], None)?;
        let sizes = Sizes::from([(ArticleImageId::parse(IMAGE)?, (12_000, 10_000))]);
        let bot = Bot { sizes, ..bot };
        let screens = bot.screens(&Visit { channel: Channel::Site, page: None, locale });
        let asked = Asked { page: None, channel: Channel::Site, demo: false };
        let tr = i18n::I18n::load()?;
        let tr = tr.of_address("fr");
        let html = Page {
            tr,
            languages: vec![],
            asked: &asked,
            screens,
            mark: None,
            sizes: &bot.sizes,
            cards: &Cards::new(),
            form: None,
            preview: None,
        }
        .render()?;
        let text = "Écran &#34;noir&#34;";
        let line = format!(
            r#"<p><img src="/media/{IMAGE}" alt="{text}" width="12000" height="10000" loading="lazy" decoding="async"></p>"#
        );
        assert!(html.contains(&line), "{html}");
        assert!(line.len() - text.len() <= 160, "{line}");
        Ok(())
    }

    /// AC-BOT-17 : le poids calculé avant publication majore toujours les écrans écrits, même faits de caractères à échapper.
    #[test]
    fn ac_p5_t4_weight_covers_the_rendered_page() -> Result<(), Box<dyn std::error::Error>> {
        let nasty = "\"'<&>".repeat(20);
        let rich =
            "**\"<\"**\n\n- a\n- [a](https://example.org/aide/a)\n\n1. b\n2. [c](https://example.org/aide/b)\n\na\nb";
        let rich = format!("{rich}{}", "\n[a](https://example.org/aide/a)".repeat(8));
        let mut json: serde_json::Value = serde_json::from_slice(EXAMPLE)?;
        let blocks = json.pointer_mut("/flows/0/blocks").and_then(|b| b.as_array_mut()).ok_or("blocs")?;
        let short = "\"'<&>".repeat(4);
        for block in blocks {
            match block["type"].as_str() {
                Some("buttons") => {
                    block["text"]["fr"] = format!("{nasty}\n\n{nasty}").into();
                    block["buttons"][0]["label"]["fr"] = short.clone().into();
                }
                Some("question") => {
                    // Le mot de remplacement, à échapper, pèse plus que la réponse la plus longue : dix chiffres.
                    (block["answer"], block["fallback"]["fr"]) = ("number".into(), short.clone().into());
                }
                Some("message") => block["text"]["fr"] = format!("{nasty}{{{{22}}}}{{{{22}}}}{nasty}").into(),
                _ => {}
            }
        }
        // Avant le premier écran, un lien, une vidéo et une image : libellé, adresse et description à échapper.
        let blocks = json.pointer_mut("/flows/0/blocks").and_then(|b| b.as_array_mut()).ok_or("blocs")?;
        let next = std::mem::replace(blocks.first_mut().ok_or("début")?.get_mut("next").ok_or("suite")?, 901.into());
        let text = serde_json::json!({ "fr": short, "ar": "نعم", "en": "Yes" });
        blocks.push(serde_json::json!({ "id": 901, "type": "link", "text": text, "url": "https://example.org/aide/a", "next": 902 }));
        blocks.push(serde_json::json!({ "id": 902, "type": "video", "text": text, "next": 903,
            "url": "https://www.youtube.com/watch?v=dQw4w9_Wg-Q&t=3723s" }));
        blocks.push(serde_json::json!({ "id": 903, "type": "image", "text": text, "next": 904,
            "image": "0193b5f0-0000-7000-8000-0000000000c1" }));
        // Et un article, dont la carte est la plus longue qu'on puisse lire.
        blocks.push(serde_json::json!({ "id": 904, "type": "article", "next": next, "article": ARTICLE }));
        *json.pointer_mut("/responses/0/texts/fr").ok_or("réponse")? = rich.into();
        let links = AllowedLinks::parse(&["example.org/aide"])?;
        let slug = "a".repeat(limits::ARTICLE_SLUG_MAX_BYTES);
        let longest = Card {
            path: format!("/abc/{slug}/{slug}"),
            title: "\"".repeat(limits::ARTICLE_TITLE_MAX_CHARS),
            summary: "<".repeat(limits::HELP_DESCRIPTION_MAX_CHARS),
        };
        let cards = Cards::from([(ArticleId::parse(ARTICLE)?, longest)]);
        for bytes in [EXAMPLE.to_vec(), serde_json::to_vec(&json)?] {
            let exchange = read_graph(&bytes, &links, &Label::parse("Essai")?).map_err(|e| format!("{e:?}"))?;
            for (code, ..) in LANGUAGES {
                let locale = Locale::parse(code)?;
                let bot = Bot::new(&exchange, &[locale], VersionMark::of(&[0xff; 32]))?;
                let screens =
                    bot.screens(&Visit { channel: Channel::Site, page: None, locale }).ok_or("aucun parcours")?;
                let asked = Asked { page: None, channel: Channel::Site, demo: false };
                let page = Page {
                    tr: i18n::I18n::load()?.of_address(code),
                    languages: Vec::new(),
                    asked: &asked,
                    screens: Some(screens),
                    mark: bot.mark,
                    sizes: &bot.sizes,
                    cards: &cards,
                    form: None,
                    preview: None,
                }
                .render()?;
                let written = page.split_once(r#"id="refus""#).ok_or("aucun écran")?.1.len();
                assert!(written <= screens.weight(), "{code} : {written} > {}", screens.weight());
                assert!(!page.contains("\"'<"), "tout est échappé");
            }
        }
        // Chaque sorte de champ, dans chaque langue, tient dans ce que compte le domaine.
        for (kind, sort) in [("short_text", "court"), ("long_text", "long"), ("date", "date"), ("email", "email")] {
            let mut json: serde_json::Value = serde_json::from_slice(EXAMPLE)?;
            *json.pointer_mut("/flows/0/blocks/19/answer").ok_or("question")? = kind.into();
            let exchange = read_graph(&serde_json::to_vec(&json)?, &links, &Label::parse("Essai")?)
                .map_err(|e| format!("{e:?}"))?;
            for (code, ..) in LANGUAGES {
                let locale = Locale::parse(code)?;
                let bot = Bot::new(&exchange, &[locale], VersionMark::of(&[0xff; 32]))?;
                let screens =
                    bot.screens(&Visit { channel: Channel::Site, page: None, locale }).ok_or("aucun parcours")?;
                let asked = Asked { page: None, channel: Channel::Site, demo: false };
                let tr = i18n::I18n::load()?;
                let tr = tr.of_address(code);
                let html = Page {
                    tr,
                    languages: vec![],
                    asked: &asked,
                    screens: Some(screens),
                    mark: None,
                    sizes: &bot.sizes,
                    cards: &cards,
                    form: None,
                    preview: None,
                }
                .render()?;
                let field = html
                    .split(r#"<div class="champ saisie" hidden>"#)
                    .skip(1)
                    .find(|f| f.contains(&format!(r#"data-sorte="{sort}""#)));
                let field = field.and_then(|f| f.split("<ul").next()).ok_or("champ")?;
                assert!(field.len() + 40 <= 900, "{code} {kind} : {}", field.len());
            }
        }
        Ok(())
    }

    /// L'écran l'emporte sur le départ ; tant que ses choix ne sont pas lus, rien ne se montre.
    #[test]
    fn ac_p2_t37_nothing_shown_before_the_first_reading() {
        let (off, live) = (PublicBot::Off, PublicBot::Live);
        for (file, bot, unread, expected) in [
            (None, None, false, off),
            (None, Some(live), false, live),
            (None, Some(live), true, off),
            (Some(BotSource::Live), None, false, live),
            (Some(BotSource::Live), None, true, off),
            (Some(BotSource::Live), Some(off), false, off),
            (Some(BotSource::Off), Some(live), false, off),
        ] {
            let site = PublicSite { bot, unread, ..PublicSite::default() };
            let door = Door::new(file, true);
            let said = door.as_ref().map(|door| (door.chosen(&site), door.source(&site).is_some()));
            assert_eq!(said, Some((expected, expected == live)), "{file:?} {bot:?} {unread}");
            // Choisi, puis le lecteur du journal a disparu : le choix reste, rien ne se montre.
            let blind = Door::new(file, false).map(|door| (door.chosen(&site), door.source(&site).is_some()));
            assert_eq!(blind, Some((expected, false)), "{file:?} {bot:?} {unread}");
        }
    }
}
