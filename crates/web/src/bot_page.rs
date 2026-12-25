//! Parcours public du bot (P5-T4a, BOT §3 et §9, ADR 0024) : `GET /w/v1/bot`, dans le cadre du formulaire. Le serveur choisit le
//! parcours et rend tous ses écrans d'un coup ; un clic suit un lien dans la page, sans script ni requête. Ni cookie, ni
//! session, ni paramètre de version. Tout ce qui n'est pas un parcours à montrer mène au formulaire, sans dire pourquoi.
//!
//! Deux sources : le bot d'exemple du dépôt, écrit dans le binaire et servi sans base, ou la version en marche (P5-T4b),
//! contrôlée comme au démarrage.

use std::sync::Arc;

use askama::Template;
use axum::extract::State;
use axum::http::header::{CONTENT_SECURITY_POLICY, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use domain::bot::Label;
use domain::bot::graph::walk::{Visit, choose};
use domain::bot::graph::{Body, Channel, Choice, Go, Screens, View, VisitPage};
use domain::response::AllowedLinks;
use domain::richtext::{Block, Inline};
use domain::{Locale, limits};
use kb::bot_format::{GraphExchange, read_graph};
use store::bot_live::{self, Pointer};
use tokio::sync::Mutex;
use tracing::Instrument;

use crate::contact_page::asked_language;
use crate::frame::OwnPolicy;
use crate::help_media::{Peer, failed};
use crate::{AppState, assets, i18n, no_store, render};

/// Le bot d'exemple, neutre, seul bot du dépôt (F-BOT-1).
const EXAMPLE: &[u8] = include_bytes!("../../../docs/bot-exemple.json");

/// Langues que la page sait parler (boutons fixes) : code, sens, nom.
const LANGUAGES: [(&str, &str, &str); 3] =
    [("fr", "ltr", "Français"), ("ar", "rtl", "العربية"), ("en", "ltr", "English")];

/// Un bot prêt à servir. Les écrans se calculent à la demande : une page à la fois, d'un poids vérifié à la mise en ligne.
pub(crate) struct Bot {
    exchange: GraphExchange,
    /// Langues servies que la page parle.
    languages: Vec<Locale>,
}

impl Bot {
    fn new(exchange: GraphExchange, served: &[Locale]) -> Self {
        let spoken = |l: &&Locale| LANGUAGES.iter().any(|(code, ..)| *code == l.as_str());
        Self { exchange, languages: served.iter().filter(spoken).copied().collect() }
    }

    fn speaks(&self, code: &str) -> bool {
        self.languages.iter().any(|l| l.as_str() == code)
    }

    fn screens(&self, visit: &Visit) -> Option<Screens> {
        let flow = choose(self.exchange.draft().graph(), &[], visit)?;
        self.exchange.screens(flow, &visit.locale).ok()
    }
}

/// La dernière version chargée, et le pointeur qui la désignait.
type Kept = Option<(Pointer, Arc<Bot>)>;

/// D'où vient le bot montré au public (réglage `bot_source`).
#[derive(Clone)]
pub(crate) enum Source {
    Example(Arc<Bot>),
    Live(Arc<Mutex<Kept>>),
}

impl Source {
    /// Le bot d'exemple du binaire ; `None` : illisible, le démarrage est refusé.
    pub(crate) fn example() -> Option<Self> {
        let exchange = read_graph(EXAMPLE, &AllowedLinks::default(), &Label::parse("Exemple").ok()?).ok()?;
        let served: Vec<Locale> = LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect();
        Some(Self::Example(Arc::new(Bot::new(exchange, &served))))
    }

    pub(crate) fn live() -> Self {
        Self::Live(Arc::default())
    }

    /// `None` : rien à montrer. La version en marche se relit à chaque visite par son pointeur ; son contenu, gardé en
    /// mémoire, seulement quand le pointeur a changé.
    async fn bot(&self, state: &AppState) -> Result<Option<Arc<Bot>>, StatusCode> {
        let kept = match self {
            Self::Example(bot) => return Ok(Some(Arc::clone(bot))),
            Self::Live(kept) => kept,
        };
        let Some(pointer) = state.help.read(&state.pool, |conn| Box::pin(bot_live::pointer(conn))).await? else {
            return Ok(None);
        };
        // Un seul chargement à la fois : les autres visites attendent le sien.
        let mut kept = Arc::clone(kept).lock_owned().await;
        if let Some((_, bot)) = kept.as_ref().filter(|(of, _)| *of == pointer) {
            return Ok(Some(Arc::clone(bot)));
        }
        let audit = state.reports.clone().ok_or_else(|| failed(&"journal d'audit non réglé"))?;
        let (pool, links, now) = (state.pool.clone(), state.settings.allowed_links.clone(), state.clock.now());
        // Dans sa propre tâche : un visiteur parti n'interrompt pas un chargement que les suivants attendent.
        let load = async move {
            let mut conn = pool.acquire().await.map_err(|error| failed(&error))?;
            let mut reader = audit.acquire().await.map_err(|error| failed(&error))?;
            let loaded = bot_live::load_running(&mut conn, &mut reader, &links, now).await;
            let loaded = loaded.map_err(|error| failed(&error))?;
            *kept = loaded.map(|v| (v.pointer, Arc::new(Bot::new(v.exchange, &v.languages))));
            Ok(kept.as_ref().map(|(_, bot)| Arc::clone(bot)))
        };
        tokio::spawn(load.in_current_span()).await.unwrap_or_else(|error| Err(failed(&error)))
    }
}

#[derive(Template)]
#[template(path = "parcours.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    /// Langues servies : code, sens, nom, adresse.
    languages: Vec<(&'static str, &'static str, &'static str, String)>,
    /// `None` : langue non servie, la personne en choisit une autre.
    screens: Option<&'a Screens>,
}

impl Page<'_> {
    /// Le premier écran en dernier (voir le gabarit).
    fn ordered<'s>(&self, screens: &'s Screens) -> impl Iterator<Item = (usize, &'s View)> {
        screens.views().iter().enumerate().skip(1).chain(screens.views().iter().enumerate().take(1))
    }
}

/// Ce que l'adresse dit de la visite, déclaré par le visiteur : il choisit un parcours, jamais un droit.
struct Asked {
    page: Option<VisitPage>,
    channel: Channel,
}

impl Asked {
    fn read(uri: &Uri) -> Self {
        let query = uri.query().unwrap_or_default().as_bytes();
        let find = |wanted: &str| url::form_urlencoded::parse(query).find(|(name, _)| name == wanted).map(|(_, v)| v);
        let channel = if find("channel").as_deref() == Some("app") { Channel::App } else { Channel::Site };
        Self { page: find("page").and_then(|page| VisitPage::read(&page)), channel }
    }

    /// La même visite dans une autre langue.
    fn address(&self, lang: &str) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("lang", lang);
        if let Some(page) = &self.page {
            query.append_pair("page", page.as_prefix().as_str());
        }
        if self.channel == Channel::App {
            query.append_pair("channel", "app");
        }
        format!("?{}", query.finish())
    }
}

pub(crate) async fn page(State(state): State<AppState>, uri: Uri, headers: HeaderMap, peer: Peer) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let tr = asked_language(&state, &uri, &headers);
    let form = no_store(Redirect::to(&format!("/w/v1/form?lang={}", tr.lang())).into_response());
    let Some(source) = &state.bot else { return form };
    // Mêmes limites par IP que les pages du centre d'aide.
    if state.help.pages.hit(&state, &headers, peer).is_err() {
        return form;
    }
    let bot = tokio::time::timeout(limits::WIDGET_HOME_WAIT, source.bot(&state)).await;
    let Ok(Ok(Some(bot))) = bot else { return form };
    let asked = Asked::read(&uri);
    let languages: Vec<_> = LANGUAGES
        .iter()
        .filter(|(code, ..)| bot.speaks(code))
        .map(|(code, dir, name)| (*code, *dir, *name, asked.address(code)))
        .collect();
    let screens = if bot.speaks(tr.lang()) {
        let Ok(locale) = Locale::parse(tr.lang()) else { return form };
        let found = bot.screens(&Visit { channel: asked.channel, page: asked.page, locale });
        if found.is_none() {
            return form;
        }
        found
    } else if languages.is_empty() {
        return form;
    } else {
        None
    };
    let mut response = no_store(render(&Page { tr, languages, screens: screens.as_ref() }));
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, desk.home_policy());
    own.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    response.extensions_mut().insert(OwnPolicy);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AC-BOT-17 : le poids calculé avant publication majore toujours les écrans écrits, même faits de caractères à échapper.
    #[test]
    fn ac_p5_t4_weight_covers_the_rendered_page() -> Result<(), Box<dyn std::error::Error>> {
        let nasty = "\"'<&>".repeat(20);
        let rich =
            "**\"<\"**\n\n- a\n- [a](https://example.org/aide/a)\n\n1. b\n2. [c](https://example.org/aide/b)\n\na\nb";
        let mut json: serde_json::Value = serde_json::from_slice(EXAMPLE)?;
        *json.pointer_mut("/welcome/fr").ok_or("accueil")? = format!("{nasty}\n\n{nasty}").into();
        *json.pointer_mut("/themes/0/message/fr").ok_or("thème")? = nasty.clone().into();
        *json.pointer_mut("/themes/0/topics/0/label/fr").ok_or("bouton")? = "\"'<&>".repeat(4).into();
        *json.pointer_mut("/responses/0/texts/fr").ok_or("réponse")? = rich.into();
        let links = AllowedLinks::parse(&["example.org/aide"])?;
        for bytes in [EXAMPLE.to_vec(), serde_json::to_vec(&json)?] {
            let exchange = read_graph(&bytes, &links, &Label::parse("Essai")?).map_err(|e| format!("{e:?}"))?;
            for (code, ..) in LANGUAGES {
                let locale = Locale::parse(code)?;
                let bot = Bot::new(exchange.clone(), &[locale]);
                let screens =
                    bot.screens(&Visit { channel: Channel::Site, page: None, locale }).ok_or("aucun parcours")?;
                let page =
                    Page { tr: i18n::I18n::load()?.of_address(code), languages: Vec::new(), screens: Some(&screens) }
                        .render()?;
                let written = page.split_once("<section").ok_or("aucun écran")?.1.len();
                assert!(written <= screens.weight(), "{code} : {written} > {}", screens.weight());
                assert!(!page.contains("\"'<"), "tout est échappé");
            }
        }
        Ok(())
    }
}
