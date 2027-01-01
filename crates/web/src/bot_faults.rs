//! Ce qui est à corriger dans le bot avant de le mettre en ligne (P5-T11d, BOT §16 et §17), en mots. Pur : `domain` donne des
//! constats en codes, ce module une phrase par code, avec les langues concernées, rangée par bloc et par parcours.

use std::collections::BTreeMap;

use domain::Locale;
use domain::bot::Level;
use domain::bot::graph::{BlockId, Flow, FlowId};
use domain::bot::graph_ready::{GraphCode, GraphFinding, GraphPlace};

use crate::bot_changes::separators;
use crate::i18n::Tr;
use crate::response_list::language_name;

/// Les phrases d'un même endroit : ce qui bloque la mise en ligne, puis ce qui ne la bloque pas.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Told {
    pub(crate) errors: Vec<String>,
    pub(crate) advice: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Faults {
    pub(crate) bot: Told,
    pub(crate) flows: BTreeMap<FlowId, Told>,
    pub(crate) blocks: BTreeMap<BlockId, Told>,
}

fn key(code: GraphCode) -> &'static str {
    match code {
        GraphCode::NoLanguage => "fault-no-language",
        GraphCode::NoDefault => "fault-no-default",
        GraphCode::Unlinked => "fault-unlinked",
        GraphCode::Unreached => "fault-unreached",
        GraphCode::MissingSub => "fault-missing-sub",
        GraphCode::MissingText => "fault-missing-text",
        GraphCode::MissingLabel => "fault-missing-label",
        GraphCode::MissingAnswerText => "fault-missing-answer-text",
        GraphCode::ResponseMissing => "fault-response-missing",
        GraphCode::ResponseAgentsOnly => "fault-response-agents-only",
        GraphCode::ResponseArchived => "fault-response-archived",
        GraphCode::ResponseEmailVariables => "fault-response-email-variables",
        GraphCode::ResponseLinkRefused => "fault-response-link-refused",
        GraphCode::AnswerNotAsked => "fault-answer-not-asked",
        GraphCode::HiddenContact => "fault-hidden-contact",
        GraphCode::PathNotAllowed => "fault-path-not-allowed",
        GraphCode::TagUnavailable => "fault-tag-unavailable",
        GraphCode::ProductUnavailable => "fault-product-unavailable",
        GraphCode::LinkNotAllowed => "fault-link-not-allowed",
        GraphCode::ImageUnavailable => "fault-image-unavailable",
        GraphCode::ArticleUnavailable => "fault-article-unavailable",
        GraphCode::ListUnavailable => "fault-list-unavailable",
        GraphCode::ListWithoutQuestion => "fault-list-without-question",
        GraphCode::TableTooLarge => "fault-table-too-large",
        GraphCode::MissingFallback => "fault-missing-fallback",
        GraphCode::LongLabel => "fault-long-label",
        GraphCode::LongAnswer => "fault-long-answer",
        GraphCode::ManyButtons => "fault-many-buttons",
        GraphCode::LongWalk => "fault-long-walk",
        GraphCode::ManyBlocks => "fault-many-blocks",
        GraphCode::Masked => "fault-masked",
        GraphCode::SubCalledOnce => "fault-sub-called-once",
        GraphCode::SubUnused => "fault-sub-unused",
        GraphCode::SubExitUnused => "fault-sub-exit-unused",
    }
}

/// Les langues, dans celle de l'écran.
pub(crate) fn languages(locales: &[Locale], tr: &Tr<'_>) -> String {
    let names: Vec<String> = locales.iter().map(|locale| language_name(tr, locale.as_str())).collect();
    names.join(separators(tr).0)
}

impl Faults {
    /// Un même constat dans plusieurs langues ne fait qu'une phrase, langues dans l'ordre de `checked`.
    pub(crate) fn new(findings: &[GraphFinding], checked: &[Locale], tr: &Tr<'_>) -> Self {
        let mut faults = Self::default();
        let mut told: Vec<(&GraphFinding, Vec<Locale>)> = Vec::new();
        for finding in findings {
            match told.iter_mut().find(|(seen, _)| (seen.code, seen.place) == (finding.code, finding.place)) {
                Some((_, locales)) => locales.extend(finding.locale),
                None => told.push((finding, finding.locale.into_iter().collect())),
            }
        }
        for (finding, mut locales) in told {
            locales.sort_by_key(|locale| checked.iter().position(|known| known == locale));
            let place = match finding.place {
                GraphPlace::Bot => &mut faults.bot,
                GraphPlace::Flow(id) => faults.flows.entry(id).or_default(),
                GraphPlace::Block(id) => faults.blocks.entry(id).or_default(),
            };
            let said = tr.msg(key(finding.code));
            let said =
                if locales.is_empty() { said } else { format!("{said}{}{}", tr.colon(), languages(&locales, tr)) };
            match finding.level {
                Level::Error => place.errors.push(said),
                Level::Advice => place.advice.push(said),
            }
        }
        faults
    }

    /// Les blocs à corriger de ce parcours, dans son ordre.
    pub(crate) fn wrong<'f>(&self, flow: &'f Flow) -> Vec<&'f domain::bot::graph::Block> {
        let wrong = |id| self.blocks.get(id).is_some_and(|told| !told.errors.is_empty());
        flow.blocks.iter().filter(|block| wrong(&block.id)).collect()
    }

    /// Combien d'endroits à corriger dans ce parcours : lui-même, puis ses blocs.
    pub(crate) fn count(&self, flow: &Flow) -> usize {
        let own = self.flows.get(&flow.id).is_some_and(|told| !told.errors.is_empty());
        usize::from(own) + self.wrong(flow).len()
    }
}

#[cfg(test)]
mod tests {
    use domain::Locale;
    use domain::bot::Level;
    use domain::bot::graph::{BlockId, FlowId};
    use domain::bot::graph_ready::{GraphCode, GraphFinding, GraphPlace};

    use super::{Faults, Told, key};

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const CODES: [GraphCode; 34] = [
        GraphCode::NoLanguage,
        GraphCode::NoDefault,
        GraphCode::Unlinked,
        GraphCode::Unreached,
        GraphCode::MissingSub,
        GraphCode::MissingText,
        GraphCode::MissingLabel,
        GraphCode::MissingAnswerText,
        GraphCode::ResponseMissing,
        GraphCode::ResponseAgentsOnly,
        GraphCode::ResponseArchived,
        GraphCode::ResponseEmailVariables,
        GraphCode::ResponseLinkRefused,
        GraphCode::AnswerNotAsked,
        GraphCode::HiddenContact,
        GraphCode::PathNotAllowed,
        GraphCode::TagUnavailable,
        GraphCode::ProductUnavailable,
        GraphCode::LinkNotAllowed,
        GraphCode::ImageUnavailable,
        GraphCode::ArticleUnavailable,
        GraphCode::ListUnavailable,
        GraphCode::ListWithoutQuestion,
        GraphCode::TableTooLarge,
        GraphCode::MissingFallback,
        GraphCode::LongLabel,
        GraphCode::LongAnswer,
        GraphCode::ManyButtons,
        GraphCode::LongWalk,
        GraphCode::ManyBlocks,
        GraphCode::Masked,
        GraphCode::SubCalledOnce,
        GraphCode::SubUnused,
        GraphCode::SubExitUnused,
    ];

    /// Chaque code a sa phrase, dans chaque langue de l'écran, et deux codes n'ont jamais la même.
    #[test]
    fn ac_p5_t11_every_finding_has_its_sentence() -> R {
        let i18n = crate::i18n::I18n::load()?;
        for lang in ["fr", "ar", "en"] {
            let tr = i18n.of_address(lang);
            let said: std::collections::BTreeSet<String> = CODES.iter().map(|code| tr.msg(key(*code))).collect();
            assert_eq!(said.len(), CODES.len(), "{lang}");
            assert!(said.iter().all(|text| !text.starts_with("fault-")), "{lang} : {said:?}");
        }
        Ok(())
    }

    #[test]
    fn ac_p5_t11_findings_told_where_they_are() -> R {
        let (i18n, block) = (crate::i18n::I18n::load()?, GraphPlace::Block(BlockId::new(3)?));
        let found = |level, code, place, locale: Option<&str>| -> R<_> {
            Ok(GraphFinding { level, code, place, locale: locale.map(Locale::parse).transpose()? })
        };
        let findings = [
            found(Level::Error, GraphCode::NoDefault, GraphPlace::Bot, None)?,
            found(Level::Advice, GraphCode::ManyBlocks, GraphPlace::Flow(FlowId::new(1)?), None)?,
            found(Level::Error, GraphCode::MissingText, block, Some("en"))?,
            found(Level::Error, GraphCode::Unlinked, block, None)?,
            found(Level::Error, GraphCode::MissingText, block, Some("ar"))?,
            found(Level::Advice, GraphCode::LongLabel, block, Some("fr"))?,
        ];
        let checked = [Locale::parse("fr")?, Locale::parse("ar")?, Locale::parse("en")?];
        let faults = Faults::new(&findings, &checked, &i18n.of_address("fr"));
        assert_eq!(faults.bot.errors, ["Aucun parcours par défaut : rien pour les autres visiteurs"]);
        let flow = faults.flows.get(&FlowId::new(1)?).ok_or("parcours")?;
        assert_eq!(
            (flow.errors.len(), flow.advice.as_slice()),
            (0, &["Beaucoup de blocs : parcours à découper".to_owned()][..])
        );
        let told = Told {
            errors: vec!["Texte manquant : Arabe, Anglais".into(), "Une sortie ne mène nulle part".into()],
            advice: vec!["Bouton au texte long : Français".into()],
        };
        assert_eq!(faults.blocks.get(&BlockId::new(3)?), Some(&told));
        // Seuls les endroits à corriger comptent : un conseil sur le parcours n'en est pas un.
        let draft = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
        let flow = draft.graph().flows().first().ok_or("parcours")?;
        assert_eq!((faults.count(flow), faults.wrong(flow).len()), (1, 1));
        let own = [found(Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(flow.id), None)?];
        let faults = Faults::new(&own, &checked, &i18n.of_address("fr"));
        assert_eq!((faults.count(flow), faults.wrong(flow).len()), (1, 0));
        Ok(())
    }
}
