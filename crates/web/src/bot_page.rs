//! Parcours public du bot (P5-T4a, BOT §3 et §9, ADR 0024) : `GET /w/v1/bot`, dans le cadre du formulaire. Le serveur choisit le
//! parcours et rend tous ses écrans d'un coup ; un clic suit un lien dans la page, sans script ni requête. Ni cookie, ni
//! session, ni base. Tout ce qui n'est pas un parcours à montrer mène au formulaire, sans dire pourquoi.
//!
//! Seule source pour l'instant : le bot d'exemple du dépôt, écrit dans le binaire.

use askama::Template;
use axum::extract::State;
use axum::http::header::{CONTENT_SECURITY_POLICY, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use domain::Locale;
use domain::bot::Label;
use domain::bot::graph::walk::{Visit, choose};
use domain::bot::graph::{Body, Channel, Choice, FlowId, FlowKind, Go, Graph, Screens, ScreensError, View, VisitPage};
use domain::response::AllowedLinks;
use domain::richtext::{Block, Inline};
use kb::bot_format::{GraphExchange, read_graph};

use crate::contact_page::asked_language;
use crate::frame::OwnPolicy;
use crate::{AppState, assets, i18n, no_store, render};

/// Le bot d'exemple, neutre, seul bot du dépôt (F-BOT-1).
const EXAMPLE: &[u8] = include_bytes!("../../../docs/bot-exemple.json");

/// Langues que la page sait parler (boutons fixes) : code, sens, nom.
const LANGUAGES: [(&str, &str, &str); 3] =
    [("fr", "ltr", "Français"), ("ar", "rtl", "العربية"), ("en", "ltr", "English")];

/// Un bot prêt à servir : chaque parcours, écrit d'avance dans chaque langue de la page.
pub(crate) struct Bot {
    graph: Graph,
    pages: Vec<(FlowId, Locale, Screens)>,
}

impl Bot {
    /// `None` : l'exemple du binaire est illisible, le démarrage est refusé.
    pub(crate) fn example() -> Option<Self> {
        let exchange = read_graph(EXAMPLE, &AllowedLinks::default(), &Label::parse("Exemple").ok()?).ok()?;
        let served: Vec<Locale> = LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect();
        Self::new(&exchange, &served).ok()
    }

    /// Tout ou rien : un seul parcours impossible à montrer refuse le bot.
    fn new(exchange: &GraphExchange, served: &[Locale]) -> Result<Self, ScreensError> {
        let graph = exchange.draft().graph().clone();
        let mut pages = Vec::new();
        for flow in graph.flows().iter().filter(|flow| !matches!(flow.kind, FlowKind::Sub { .. })) {
            for locale in served {
                pages.push((flow.id, *locale, exchange.screens(flow.id, locale)?));
            }
        }
        Ok(Self { graph, pages })
    }

    fn screens(&self, visit: &Visit) -> Option<&Screens> {
        let flow = choose(&self.graph, &[], visit)?;
        self.pages.iter().find(|(id, locale, _)| *id == flow && *locale == visit.locale).map(|(.., screens)| screens)
    }
}

#[derive(Template)]
#[template(path = "parcours.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    /// Langues servies : code, sens, nom, adresse.
    languages: Vec<(&'static str, &'static str, &'static str, String)>,
    screens: &'a Screens,
}

impl Page<'_> {
    /// Le premier écran en dernier (voir le gabarit).
    fn ordered(&self) -> impl Iterator<Item = (usize, &View)> {
        let screens = self.screens;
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

pub(crate) async fn page(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let tr = asked_language(&state, &uri, &headers);
    let form = no_store(Redirect::to(&format!("/w/v1/form?lang={}", tr.lang())).into_response());
    let Some(bot) = &state.bot else { return form };
    let asked = Asked::read(&uri);
    let Ok(locale) = Locale::parse(tr.lang()) else { return form };
    let languages = LANGUAGES.iter().map(|(code, dir, name)| (*code, *dir, *name, asked.address(code))).collect();
    let Some(screens) = bot.screens(&Visit { channel: asked.channel, page: asked.page, locale }) else { return form };
    let mut response = no_store(render(&Page { tr, languages, screens }));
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
                let bot = Bot::new(&exchange, &[Locale::parse(code)?])?;
                let (.., screens) = bot.pages.first().ok_or("aucun parcours")?;
                let page =
                    Page { tr: i18n::I18n::load()?.of_address(code), languages: Vec::new(), screens }.render()?;
                let written = page.split_once("<section").ok_or("aucun écran")?.1.len();
                assert!(written <= screens.weight(), "{code} : {written} > {}", screens.weight());
                assert!(!page.contains("\"'<"), "tout est échappé");
            }
        }
        Ok(())
    }
}
