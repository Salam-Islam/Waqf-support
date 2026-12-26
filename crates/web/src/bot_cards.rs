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
pub(crate) type Kept = Cache<(Locale, BTreeSet<ArticleId>), (Timestamp, Arc<Cards>)>;

pub(crate) fn bytes(cards: &Cards) -> usize {
    cards.values().map(|card| card.path.len() + card.title.len() + card.summary.len()).sum()
}

/// Les cartes de ces écrans. Centre d'aide éteint, base muette ou serveur occupé : aucune, jamais une erreur.
pub(crate) async fn cards(state: &AppState, screens: Option<&Screens>, locale: &str) -> Arc<Cards> {
    let said = screens.map_or(&[][..], Screens::views).iter().flat_map(|view| &view.said);
    let ids: BTreeSet<ArticleId> =
        said.filter_map(|said| if let Said::Article(id) = said { Some(*id) } else { None }).collect();
    let Ok(locale) = Locale::parse(locale) else { return Arc::default() };
    if ids.is_empty() || state.help.mode == HelpCenter::Off {
        return Arc::default();
    }
    let read = tokio::time::timeout(limits::WIDGET_HOME_WAIT, fresh(state, ids, locale)).await;
    read.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE)).unwrap_or_else(|status| {
        tracing::warn!(%status, "parcours du bot servi sans ses articles");
        Arc::default()
    })
}

/// Gardées `HELP_LISTS_KEPT`.
async fn fresh(state: &AppState, ids: BTreeSet<ArticleId>, locale: Locale) -> Result<Arc<Cards>, StatusCode> {
    let (now, key) = (state.clock.now(), (locale, ids));
    if let Some((read_at, cards)) = state.help.cards.get(&key)
        // Horloge revenue en arrière (`None`) : relues.
        && now.duration_since(read_at).is_some_and(|age| age < limits::HELP_LISTS_KEPT)
    {
        return Ok(cards);
    }
    let asked = key.1.clone();
    let found = state
        .help
        .read(&state.pool, move |conn| Box::pin(async move { help_public::cards(conn, locale, &asked, now).await }));
    let found = found.await?;
    // Un résumé lit tout l'article : hors du fil des requêtes, aux mêmes places que les rendus.
    let place = place(&state.help.renders).await?;
    let made = tokio::task::spawn_blocking(move || {
        let _place = place;
        let card = |(original, page): (ArticleId, help_public::Found)| {
            let path = format!("/{locale}/{}/{}", page.collection.as_str(), page.slug.as_str());
            let summary = kb::summary::summary(&page.text.body, limits::HELP_DESCRIPTION_MAX_CHARS);
            (original, Card { path, title: page.text.title.as_str().to_owned(), summary })
        };
        Arc::new(found.into_iter().map(card).collect::<Cards>())
    });
    let cards = made.await.map_err(|error| failed(&error))?;
    state.help.cards.keep(key, (now, Arc::clone(&cards)));
    Ok(cards)
}
