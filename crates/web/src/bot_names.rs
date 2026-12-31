//! Ce que le bot cite sans le porter (titres des réponses et des articles, libellés des étiquettes et des produits, noms des listes), lu en base une fois
//! puis nommé dans la langue de l'écran.

use std::collections::BTreeMap;

use domain::bot::graph::{BlockKind, Graph};
use domain::bot::list::ListName;
use domain::{ArticleId, BotListId, Locale, ResponseId};
use kb::bot_format::CitedResponse;
use sqlx::PgConnection;
use store::{articles, bot_lists, catalogue, responses, tags};

use crate::bot_canvas::Names;
use crate::conversation_page::label_in;
use crate::i18n::Tr;

#[derive(Default, Clone)]
pub(crate) struct Cited {
    pub(crate) responses: Vec<CitedResponse>,
    pub(crate) tags: Vec<tags::CatalogueTag>,
    pub(crate) products: Vec<catalogue::CatalogueItem>,
    pub(crate) articles: Vec<(ArticleId, Locale, String)>,
    pub(crate) lists: Vec<(BotListId, ListName)>,
}

/// Le titre de chaque article dans la langue de l'écran, sinon en français, sinon dans la première.
pub(crate) fn titles(pages: Vec<(ArticleId, Locale, String)>, lang: &str) -> BTreeMap<ArticleId, String> {
    let rank = |locale: Locale| (locale.as_str() != lang, locale.as_str() != "fr");
    let mut best: BTreeMap<ArticleId, ((bool, bool), String)> = BTreeMap::new();
    for (id, locale, title) in pages {
        let rank = rank(locale);
        if best.get(&id).is_none_or(|(kept, _)| rank < *kept) {
            best.insert(id, (rank, title));
        }
    }
    best.into_iter().map(|(id, (_, title))| (id, title)).collect()
}

/// L'erreur ne porte aucun texte du bot.
pub(crate) type ReadError = Box<dyn std::error::Error + Send + Sync>;

/// Les réponses de `ids` dans la bibliothèque, telles qu'une version les copierait aujourd'hui.
pub(crate) async fn cited_responses(
    conn: &mut PgConnection,
    ids: &[ResponseId],
) -> Result<Vec<CitedResponse>, ReadError> {
    let cited = responses::read(conn, ids).await?.into_iter().map(|r| CitedResponse {
        id: r.id,
        title: r.title,
        official: r.official,
        texts: r.revisions.into_iter().map(|t| (t.lang, t.translation.common().clone())).collect(),
    });
    Ok(cited.collect())
}

impl Cited {
    /// `ids` : les réponses citées par ces graphes.
    pub(crate) async fn read(
        conn: &mut PgConnection,
        ids: &[ResponseId],
        graphs: &[&Graph],
    ) -> Result<Self, ReadError> {
        let responses = cited_responses(conn, ids).await?;
        Self::around(conn, responses, graphs).await
    }

    /// Les réponses sont déjà lues : une version en ligne porte leur copie.
    pub(crate) async fn around(
        conn: &mut PgConnection,
        responses: Vec<CitedResponse>,
        graphs: &[&Graph],
    ) -> Result<Self, ReadError> {
        let tags = tags::list(conn).await?;
        let products = catalogue::list(conn).await?;
        let article =
            |kind: &BlockKind| if let BlockKind::Article { article, .. } = kind { Some(*article) } else { None };
        let blocks = graphs.iter().flat_map(|graph| graph.flows()).flat_map(|flow| &flow.blocks);
        let cited: Vec<ArticleId> = blocks.filter_map(|block| article(&block.kind)).collect();
        let articles = articles::live_titles(conn, &cited).await?;
        let lists = bot_lists::names(conn).await?;
        Ok(Self { responses, tags, products, articles, lists })
    }

    pub(crate) fn names(self, tr: &Tr<'_>) -> Names {
        let products = self.products.into_iter();
        let text = |r: &CitedResponse| r.texts.iter().map(|(l, text)| (*l, text.authored())).collect();
        let mut pages: BTreeMap<ArticleId, Vec<Locale>> = BTreeMap::new();
        for (id, locale, _) in &self.articles {
            pages.entry(*id).or_default().push(*locale);
        }
        Names {
            pages,
            texts: self.responses.iter().map(|r| (r.id, text(r))).collect(),
            responses: self.responses.into_iter().map(|r| (r.id, r.title.as_str().to_owned())).collect(),
            tags: self.tags.into_iter().map(|t| (t.id, label_in(&t.labels, tr.lang()).to_owned())).collect(),
            products: products
                .map(|p| (p.code.as_str().to_owned(), label_in(&p.labels, tr.lang()).to_owned()))
                .collect(),
            articles: titles(self.articles, tr.lang()),
            lists: self.lists.into_iter().map(|(id, name)| (id, name.as_str().to_owned())).collect(),
            ..Names::default()
        }
    }
}
