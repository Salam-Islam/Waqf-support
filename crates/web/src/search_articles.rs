//! Articles d'aide sous la recherche de demandes (P2-T29a, SPEC F-SEARCH-1 et F-SEARCH-2) : les articles en ligne qui
//! contiennent tous les mots. Lien vers la page publique ; centre d'aide éteint, vers la page de l'article dans l'outil,
//! pour qui a le droit d'écrire le centre d'aide (D13), et rien pour les autres. Une lecture en échec est journalisée
//! sans les mots, et la page montre les demandes seules.

use domain::Timestamp;
use domain::authz::{Principal, can_edit_help_center};
use domain::inbox::neutralize_bidi;
use domain::search::{Query, SearchText, Words};
use store::articles::ArticlesError;
use store::help_public::{self as shelf, Found};

use crate::help_public::Other;
use crate::help_shelf::shelf_path;
use crate::{AppState, HelpCenter};

/// Un article trouvé ; `lang` : sa langue (code, nom, sens d'écriture) et son adresse.
pub(crate) struct Article {
    pub(crate) lang: Other,
    pub(crate) title: String,
}

/// Rien sans mot, ni avec `tag:` ou `from:`, qui ne disent rien d'un article ; `lang:` filtre sa langue.
pub(crate) async fn find(state: &AppState, who: &Principal, query: Option<&Query>, now: Timestamp) -> Vec<Article> {
    let Some(query) = query.filter(|query| query.tag().is_none() && query.from().is_none()) else { return Vec::new() };
    let typed = query.words().and_then(|words| SearchText::parse(words).ok().flatten());
    let Some(words) = typed.as_ref().and_then(Words::parse) else { return Vec::new() };
    let public = state.help_center() != HelpCenter::Off;
    if !public && can_edit_help_center(who).is_err() {
        return Vec::new();
    }
    let read = async {
        // Lecture seule, coupée par la base après `limits::HELP_READ_TIMEOUT`, comme les lectures du public.
        let mut tx = state.pool.begin_with(shelf::BEGIN).await?;
        let found = shelf::search_all(&mut tx, query.lang().copied(), &words, now).await?;
        tx.commit().await?;
        Ok::<_, ArticlesError>(found)
    };
    match read.await {
        Ok(found) => found.into_iter().map(|found| article(found, public)).collect(),
        Err(error) => {
            tracing::error!(%error, "recherche : articles d'aide illisibles");
            Vec::new()
        }
    }
}

fn article(found: Found, public: bool) -> Article {
    let path = if public {
        format!("{}/{}", shelf_path(found.locale, &found.collection), found.slug.as_str())
    } else {
        format!("/kb/{}", found.id.as_uuid())
    };
    Article { lang: Other::new(found.locale, path), title: neutralize_bidi(found.text.title.as_str()) }
}
