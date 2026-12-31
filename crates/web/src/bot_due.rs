//! Ce que « À faire » relève dans le bot en préparation (P5-T5d, BOT §13) : changements pas encore en ligne, traductions qui ne suivent
//! plus l'original, réponses à relire (délai réglé), articles dont la carte ne s'affiche pas. Pur, sauf `read`.

use std::collections::{BTreeMap, BTreeSet};

use domain::authz::CanFollowBot;
use domain::bot::graph::{BlockId, BlockKind, Graph};
use domain::service_settings::Reminders;
use domain::{ArticleId, Locale, ResponseId, Timestamp};
use sqlx::PgConnection;
use store::responses::LateTranslation;
use store::{bot_review, help_public};

use crate::bot_canvas::Reader;
use crate::bot_editor::{Found, pending, shades};
use crate::bot_faults::languages;
use crate::bot_layers::Layer;
use crate::bot_names::{Cited, ReadError};
use crate::i18n::Tr;
use crate::{AppState, HelpCenter};

/// Parcours et nom de chaque bloc du bot en préparation.
pub(crate) type Places = BTreeMap<BlockId, (u32, String)>;

pub(crate) struct Read {
    pub(crate) graph: Graph,
    pub(crate) cited: Cited,
    found: Found,
    /// Comme dans `bot_review::late`.
    late: Option<Vec<LateTranslation>>,
    /// Réponses à relire, la plus ancienne d'abord.
    stale: Vec<(ResponseId, Timestamp)>,
    now: Timestamp,
    reminders: Reminders,
    /// Celles que le bot montre : ni archivées, ni réservées aux agents.
    titles: Titles,
    /// Les cartes que le bot montrerait maintenant ; `None` : centre d'aide éteint.
    shown: Option<BTreeSet<(ArticleId, Locale)>>,
}

fn article(kind: &BlockKind) -> Option<ArticleId> {
    if let BlockKind::Article { article, .. } = kind { Some(*article) } else { None }
}

/// `None` : aucun changement en attente, rien à relever.
pub(crate) async fn read(
    state: &AppState,
    conn: &mut PgConnection,
    cap: &CanFollowBot,
) -> Result<Option<Read>, ReadError> {
    let now = state.clock.now();
    let links = state.links(conn).await?;
    let pending = pending(conn, cap, &links, Layer::Changes).await?;
    let Some((graph, responses, found)) = pending else { return Ok(None) };
    let kinds = || graph.flows().iter().flat_map(|flow| &flow.blocks).map(|block| &block.kind);
    let cited: Vec<ResponseId> = kinds().filter_map(BlockKind::response).collect();
    let titles: Titles = bot_review::showable(conn, &cited).await?.into_iter().collect();
    let ids: Vec<ResponseId> = titles.keys().copied().collect();
    let late = bot_review::late(conn, &ids, &found.languages).await?;
    let reminders = state.service.get().reminders;
    let stale = match reminders.answers_due(now) {
        Some(due) => bot_review::unverified(conn, &ids, due).await?,
        None => Vec::new(),
    };
    let articles: BTreeSet<ArticleId> = kinds().filter_map(article).collect();
    let mut shown = (state.help_center() != HelpCenter::Off).then(BTreeSet::new);
    if let Some(shown) = shown.as_mut().filter(|_| !articles.is_empty()) {
        for locale in &found.languages {
            // Une page abîmée n'a pas de carte non plus.
            let cards = help_public::cards(conn, *locale, &articles, now).await?.into_iter();
            shown.extend(cards.filter(|(_, page)| page.is_ok()).map(|(id, _)| (id, *locale)));
        }
    }
    let graphs: Vec<&Graph> = std::iter::once(&graph).chain(found.old()).collect();
    let cited = Cited::around(conn, responses, &graphs).await?;
    Ok(Some(Read { graph, cited, found, late, stale, now, reminders, titles, shown }))
}

/// Une réponse de la bibliothèque. `day` : `AAAA-MM-JJ`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) languages: String,
    pub(crate) day: Option<String>,
    /// Une traduction très en retard : plus de ce nombre de jours, en toutes lettres.
    pub(crate) over: Option<String>,
}

pub(crate) struct Card {
    pub(crate) block: u32,
    pub(crate) place: Option<(u32, String)>,
    /// Les langues sans carte.
    pub(crate) languages: String,
}

#[derive(Default)]
pub(crate) struct Due {
    /// Ce qu'une mise en ligne changerait, en une phrase.
    pub(crate) changes: Vec<String>,
    /// Un texte cité ne se lit plus : on ne sait pas quelles traductions sont en retard.
    pub(crate) unchecked: bool,
    pub(crate) late: Vec<Answer>,
    pub(crate) stale: Vec<Answer>,
    /// Le délai de relecture réglé, en toutes lettres.
    pub(crate) stale_after: String,
    /// Des articles, et le centre d'aide éteint : aucune carte.
    pub(crate) closed: bool,
    pub(crate) cards: Vec<Card>,
}

fn day(at: Timestamp) -> String {
    let (year, month, day) = domain::inbox::utc_date(at.as_unix_micros());
    format!("{year:04}-{month:02}-{day:02}")
}

/// Une ligne par réponse, en retard depuis le plus longtemps d'abord ; sans date connue, à la fin.
pub(crate) fn late(
    late: &[LateTranslation],
    served: &[Locale],
    (reminders, now): (Reminders, Timestamp),
    titles: &Titles,
    tr: &Tr<'_>,
) -> Vec<Answer> {
    let mut found: BTreeMap<ResponseId, (Vec<Locale>, Option<Timestamp>)> = BTreeMap::new();
    for one in late {
        let (locales, since) = found.entry(one.response).or_default();
        locales.push(one.locale);
        *since = since.iter().copied().chain(one.since).min();
    }
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort_by_key(|(_, (_, since))| (since.is_none(), *since));
    let long_ago = reminders.translations_late(now);
    let answer = |(id, (locales, since)): (ResponseId, (Vec<Locale>, Option<Timestamp>))| {
        let ordered: Vec<Locale> = served.iter().filter(|locale| locales.contains(locale)).copied().collect();
        let long = since.zip(long_ago).is_some_and(|(since, limit)| since < limit);
        let over = long.then(|| tr.with("bot-todo-late-long", reminders.translation_days()));
        Answer { languages: languages(&ordered, tr), day: since.map(day), over, ..named(id, titles) }
    };
    found.into_iter().map(answer).collect()
}

pub(crate) type Titles = BTreeMap<ResponseId, String>;

fn named(id: ResponseId, titles: &Titles) -> Answer {
    let title = titles.get(&id).cloned().unwrap_or_default();
    Answer { id: id.as_uuid().to_string(), title, languages: String::new(), day: None, over: None }
}

/// `reader` : n'importe quel parcours de `read.graph`, les phrases disent le bot entier.
pub(crate) fn due(read: &Read, reader: &Reader<'_>, places: &Places) -> Due {
    let (tr, served) = (reader.tr, &read.found.languages);
    // Rien n'attend : rien à dire.
    let changes =
        shades(reader, reader.graph, &read.found).says.into_iter().filter(|said| *said != tr.msg("layer-no-change"));
    let blocks = read.graph.flows().iter().flat_map(|flow| &flow.blocks);
    let articles: Vec<_> = blocks.filter_map(|block| Some((block.id, article(&block.kind)?))).collect();
    let card = |(id, article): &(BlockId, ArticleId)| {
        let shown = read.shown.as_ref()?;
        let missing: Vec<Locale> =
            served.iter().filter(|locale| !shown.contains(&(*article, **locale))).copied().collect();
        let (block, place) = (id.get(), places.get(id).cloned());
        (!missing.is_empty()).then(|| Card { block, place, languages: languages(&missing, tr) })
    };
    let stale = read.stale.iter().map(|(id, at)| Answer { day: Some(day(*at)), ..named(*id, &read.titles) });
    Due {
        changes: changes.collect(),
        unchecked: read.late.is_none(),
        late: late(read.late.as_deref().unwrap_or_default(), served, (read.reminders, read.now), &read.titles, tr),
        stale: stale.collect(),
        stale_after: tr.with("settings-days", read.reminders.answer_days()),
        closed: read.shown.is_none() && !articles.is_empty(),
        cards: articles.iter().filter_map(card).collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use domain::service_settings::Reminders;
    use domain::{Locale, ResponseId, Timestamp};
    use store::responses::LateTranslation;

    use super::late;

    /// Une ligne par réponse, à sa plus ancienne date ; « depuis longtemps » au-delà de la limite, pas à la limite ; sans date, à la fin.
    #[test]
    fn ac_p5_t5_late_translations_oldest_first() -> Result<(), Box<dyn std::error::Error>> {
        const DAY: i64 = 86_400_000_000;
        let (fr, en, ar) = (Locale::parse("fr")?, Locale::parse("en")?, Locale::parse("ar")?);
        let id = |n: u8| ResponseId::parse(&format!("0190a8f0-0000-7000-8000-00000000000{n}"));
        let at = |days: i64| Timestamp::from_unix_micros(days * DAY);
        let one = |n, locale, since: Option<i64>| -> Result<_, Box<dyn std::error::Error>> {
            Ok(LateTranslation { response: id(n)?, locale, since: since.map(at).transpose()? })
        };
        let found = [
            one(1, en, None)?,
            one(2, ar, Some(101))?,
            one(3, ar, Some(105))?,
            one(3, en, Some(99))?,
            one(4, en, Some(100))?,
        ];
        let titles = BTreeMap::from([(id(3)?, "Accès".to_owned())]);
        let i18n = crate::i18n::I18n::load()?;
        let tr = i18n.of_address("fr");
        let lines = late(&found, &[fr, en, ar], (Reminders::default(), at(114)?), &titles, &tr);
        let told: Vec<_> = lines
            .iter()
            .map(|a| (a.id.chars().last(), a.languages.as_str(), a.day.as_deref(), a.over.as_deref()))
            .collect();
        let wanted = [
            (Some('3'), "Anglais, Arabe", Some("1970-04-10"), Some("Plus de 14 jours")),
            (Some('4'), "Anglais", Some("1970-04-11"), None),
            (Some('2'), "Arabe", Some("1970-04-12"), None),
            (Some('1'), "Anglais", None, None),
        ];
        assert_eq!(told, wanted);
        assert_eq!(lines.first().map(|a| a.title.as_str()), Some("Accès"));
        Ok(())
    }
}
