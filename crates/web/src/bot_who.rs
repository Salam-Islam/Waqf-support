//! « Qui voit quoi ? » (P5-T12a, AC-BOT-11, BOT §16) : sur `/bot/flows`, l'équipe décrit un visiteur et lit le parcours qu'il suit
//! aujourd'hui, et celui qu'il suivra une fois le bot en préparation mis en ligne. La réponse vient de `bot_page::meets`, la
//! fonction de la page publique. Rien n'est gardé.

use domain::Locale;
use domain::bot::graph::walk::Visit;
use domain::bot::graph::{Channel, Graph, VisitPage};
use url::Url;

use crate::AppState;
use crate::bot_changes::{address, seen};
use crate::bot_page::{LANGUAGES, Met, meets, spoken, today};
use crate::help_history::parameter;
use crate::i18n::Tr;

/// Le visiteur décrit, tel que tapé.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Visitor {
    channel: Channel,
    locale: Locale,
    /// Vide : page inconnue.
    page: String,
}

impl Visitor {
    /// `None` : rien n'est demandé, ou l'adresse n'est pas celle de notre formulaire.
    pub(crate) fn read(query: Option<&str>) -> Option<Self> {
        let channel = match parameter(query, "channel")?.as_str() {
            "site" => Channel::Site,
            "app" => Channel::App,
            _ => return None,
        };
        let code = parameter(query, "language")?;
        let (code, ..) = LANGUAGES.iter().find(|(known, ..)| *known == code)?;
        let page = parameter(query, "page").unwrap_or_default().trim().to_owned();
        Some(Self { channel, locale: Locale::parse(code).ok()?, page })
    }

    /// La page comme le navigateur du visiteur la dit : le chemin seul, lettres accentuées encodées. `Err` : illisible.
    fn page(&self) -> Result<Option<VisitPage>, ()> {
        if self.page.is_empty() {
            return Ok(None);
        }
        let whole =
            if self.page.starts_with('/') { format!("https://site.invalid{}", self.page) } else { self.page.clone() };
        let url = Url::parse(&whole).ok().filter(|url| matches!(url.scheme(), "http" | "https")).ok_or(())?;
        // Démesurée, le public la tient aussi pour inconnue.
        Ok(VisitPage::read(url.path()))
    }
}

/// Le parcours suivi, ou une phrase quand il n'y en a pas.
pub(crate) enum Follows {
    Flow {
        name: String,
        /// Qui le voit, en une phrase.
        seen: String,
        /// Le parcours à ouvrir, s'il est en préparation.
        open: Option<u32>,
    },
    Says(&'static str),
}

impl Follows {
    fn of(met: Met<'_>, pending: bool, tr: &Tr<'_>) -> Self {
        match met {
            Met::Form => Self::Says("flows-who-form"),
            Met::OtherLanguage => Self::Says("flows-who-other-language"),
            Met::Flow(flow) => Self::Flow {
                name: flow.name.as_str().to_owned(),
                seen: seen(tr, &flow.kind),
                open: pending.then(|| flow.id.get()),
            },
        }
    }
}

/// Le formulaire, et sa réponse s'il a été envoyé.
pub(crate) struct Who {
    pub(crate) channel: &'static str,
    pub(crate) language: String,
    pub(crate) page: String,
    pub(crate) answer: Option<Answer>,
}

pub(crate) enum Answer {
    /// L'adresse tapée ne se lit pas.
    BadPage,
    Follows {
        /// La page que le serveur retient ; `None` : inconnue.
        page: Option<String>,
        /// Une ligne par bot : son titre, ce que suit le visiteur.
        lines: [(&'static str, Follows); 2],
    },
}

/// `served` : les langues du bot en préparation.
pub(crate) async fn who(
    state: &AppState,
    asked: Option<Visitor>,
    (graph, served): (&Graph, &[Locale]),
    tr: &Tr<'_>,
) -> Who {
    let Some(asked) = asked else {
        return Who { channel: "site", language: tr.lang().to_owned(), page: String::new(), answer: None };
    };
    let answer = match asked.page() {
        Err(()) => Answer::BadPage,
        Ok(page) => {
            let shown = page.as_ref().map(|page| address(page.as_prefix()));
            let visit = Visit { channel: asked.channel, page, locale: asked.locale };
            let next = Follows::of(meets(graph, &spoken(served), &visit), true, tr);
            let lines = [("flows-who-today", now(state, &visit, tr).await), ("flows-who-next", next)];
            Answer::Follows { page: shown, lines }
        }
    };
    let channel = if asked.channel == Channel::App { "app" } else { "site" };
    Who { channel, language: asked.locale.as_str().to_owned(), page: asked.page, answer: Some(answer) }
}

async fn now(state: &AppState, visit: &Visit, tr: &Tr<'_>) -> Follows {
    // Sans formulaire de contact, la page publique du bot n'existe pas.
    let (Some(source), Some(_)) = (&state.bot, &state.contact_form) else { return Follows::Says("flows-who-off") };
    match today(state, source).await {
        Some(bot) => Follows::of(bot.meets(visit), false, tr),
        None => Follows::Says("flows-who-stopped"),
    }
}

#[cfg(test)]
mod tests {
    use super::Visitor;

    fn read(page: &str) -> Result<Option<String>, ()> {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.extend_pairs([("channel", "app"), ("language", "ar"), ("page", page)]);
        let visitor = Visitor::read(Some(&query.finish())).ok_or(())?;
        visitor.page().map(|page| page.map(|page| page.as_prefix().as_str().to_owned()))
    }

    /// Une adresse copiée du navigateur donne la même page que le bouton posé sur ce site.
    #[test]
    fn ac_p5_t12_page_read_like_the_browser_says_it() {
        for (typed, page) in [
            ("/fr/aide", "/fr/aide"),
            (" https://site.example.org/fr/aide?x=/ar#haut ", "/fr/aide"),
            ("http://site.example.org", "/"),
            ("/ar/عنوان/x", "/ar/"),
            ("/fr/../ar", "/ar"),
        ] {
            assert_eq!(read(typed), Ok(Some(page.to_owned())), "{typed}");
        }
        assert_eq!(read("  "), Ok(None));
        for typed in ["fr/aide", "site.example.org/fr", "ftp://site.example.org/fr", "mailto:/fr", "https://"] {
            assert_eq!(read(typed), Err(()), "{typed}");
        }
        // Ce que le bouton n'envoie pas ne compte pas ; un chemin démesuré est une page inconnue, comme pour le public.
        let long = "a".repeat(domain::limits::BOT_VISIT_PAGE_MAX_BYTES);
        assert_eq!(read(&format!("/fr/aide?{long}")), Ok(Some("/fr/aide".to_owned())));
        assert_eq!(read(&format!("/{long}")), Ok(None));
    }

    #[test]
    fn ac_p5_t12_foreign_question_has_no_answer() {
        for query in ["", "channel=site", "language=fr", "channel=web&language=fr", "channel=site&language=de"] {
            assert_eq!(Visitor::read(Some(query)), None, "{query}");
        }
        assert!(Visitor::read(Some("channel=site&language=en")).is_some());
    }
}
