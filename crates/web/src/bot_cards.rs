//! Cartes d'articles du parcours du bot (P5-T15g, BOT §17) : titre, résumé et adresse de l'article en ligne, dans la langue de la
//! visite. Seul contenu que la version du bot ne fige pas : il se relit à part, et un article corrigé, dépublié ou illisible ne
//! touche jamais au bot. Sans carte, le reste du parcours se montre.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::http::StatusCode;
use domain::bot::graph::{Said, Screens};
use domain::{ArticleId, Locale, Timestamp, limits};
use store::help_public;

use crate::help_media::{failed, place};
use crate::help_public::Cache;
use crate::{AppState, HelpCenter};

pub(crate) struct Card {
    pub(crate) path: String,
    pub(crate) title: String,
    pub(crate) summary: String,
}

/// Par original ; un article caché manque.
pub(crate) type Cards = BTreeMap<ArticleId, Card>;

/// Les cartes d'un parcours, dans une langue, et quand elles ont été lues. La clé dit les articles, pas la version du bot.
type Key = (Locale, BTreeSet<ArticleId>);
pub(crate) type Kept = Cache<Key, (Timestamp, Arc<Cards>)>;

pub(crate) fn bytes(cards: &Cards) -> usize {
    cards.values().map(|card| card.path.len() + card.title.len() + card.summary.len()).sum()
}

/// Les cartes de ces écrans. Centre d'aide éteint, base muette ou serveur occupé : aucune, jamais une erreur.
pub(crate) async fn cards(state: &AppState, screens: Option<&Screens>, locale: &str) -> Arc<Cards> {
    let said = screens.map_or(&[][..], Screens::views).iter().flat_map(|view| &view.said);
    let ids: BTreeSet<ArticleId> =
        said.filter_map(|said| if let Said::Article(id) = said { Some(*id) } else { None }).collect();
    let Ok(locale) = Locale::parse(locale) else { return Arc::default() };
    if ids.is_empty() || state.help_center() == HelpCenter::Off {
        return Arc::default();
    }
    let read = tokio::time::timeout(limits::WIDGET_HOME_WAIT, fresh(state, ids, locale)).await;
    read.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE)).unwrap_or_else(|status| {
        tracing::warn!(%status, "parcours du bot servi sans ses articles");
        Arc::default()
    })
}

/// Les cartes gardées depuis moins de `HELP_LISTS_KEPT`. Horloge revenue en arrière : aucune.
fn recent(kept: &Kept, key: &Key, now: Timestamp) -> Option<Arc<Cards>> {
    let (read_at, cards) = kept.get(key)?;
    (now.duration_since(read_at)? < limits::HELP_LISTS_KEPT).then_some(cards)
}

async fn fresh(state: &AppState, ids: BTreeSet<ArticleId>, locale: Locale) -> Result<Arc<Cards>, StatusCode> {
    let (now, key) = (state.clock.now(), (locale, ids));
    if let Some(cards) = recent(&state.help.cards, &key, now) {
        return Ok(cards);
    }
    let asked = key.1.clone();
    let found = state
        .help
        .read(&state.pool, move |conn| Box::pin(async move { help_public::cards(conn, locale, &asked, now).await }));
    let found = found.await?;
    // Un résumé lit tout l'article : hors du fil des requêtes, aux mêmes places que les rendus.
    let place = place(&state.help.renders).await?;
    // Faites par un autre pendant l'attente.
    if let Some(cards) = recent(&state.help.cards, &key, now) {
        return Ok(cards);
    }
    let kept = Arc::clone(&state.help.cards);
    // Le rangement suit le calcul, pas la visite : une page fermée ou trop attendue sert à la suivante.
    let made = tokio::task::spawn_blocking(move || {
        let _place = place;
        let mut cards = Cards::new();
        for (original, page) in found {
            let Ok(page) = page else {
                tracing::warn!(article = %original.as_uuid(), "carte d'article illisible, écartée du parcours du bot");
                continue;
            };
            let path = format!("/{locale}/{}/{}", page.collection.as_str(), page.slug.as_str());
            let summary = kb::summary::summary(&page.text.body, limits::HELP_DESCRIPTION_MAX_CHARS);
            cards.insert(original, Card { path, title: page.text.title.as_str().to_owned(), summary });
        }
        let cards = Arc::new(cards);
        kept.keep(key, (now, Arc::clone(&cards)));
        cards
    });
    made.await.map_err(|error| failed(&error))
}
