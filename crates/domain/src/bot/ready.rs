//! Vérification « prêt » (P5-T1b, BOT §4) : ce qui bloque la mise en ligne (erreur) et ce qui est seulement conseillé.
//! Un constat ne porte que des codes et des identifiants, jamais de texte : il peut aller au journal ou à l'écran tel
//! quel. Le stockage fournit l'état des réponses citées, liens relus avec la liste du jour compris. Pas vérifiés ici :
//! le poids des textes de chaque langue et l'âge des traductions des réponses (V3), par `store::bot_review` ; la taille
//! exacte de la table d'écrans, pas encore vérifiée (elle attend son format, P5-T4a).

use super::{Label, Outline, Texts, TopicId, TopicKind, TopicMark, length};
use crate::{Locale, ResponseId, limits};

/// État d'une réponse de la bibliothèque citée par le plan, lu par le stockage. Une réponse absente de la liste
/// n'existe pas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseUse {
    /// Réservée aux agents : le bot ne peut pas la montrer.
    AgentsOnly,
    Archived,
    /// Son texte commun cite une variable d'email (prénom, numéro de demande) que le bot ne connaît pas.
    EmailVariables,
    /// Un de ses liens n'est plus dans la liste autorisée du jour (BOT §4, « revérifiés »).
    LinkRefused,
    /// Publique : longueur du texte (en points de code) pour chaque langue écrite.
    Usable {
        lengths: Vec<(Locale, usize)>,
    },
    /// Publique et marquée « procédure officielle » (F-SENSITIVE-3).
    Official {
        lengths: Vec<(Locale, usize)>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Bloque la mise en ligne.
    Error,
    /// Ne bloque jamais.
    Advice,
}

/// Code d'un constat ; l'écran le traduit (P5-T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    NoLanguage,
    NoTheme,
    /// Le texte d'un bouton (thème ou sujet) manque dans une langue servie.
    MissingLabel,
    /// Le message de l'accueil ou d'un thème manque dans une langue servie.
    MissingMessage,
    /// Le texte de la réponse citée manque dans une langue servie.
    MissingAnswerText,
    LongLabel,
    LongAnswer,
    TooFewTopics,
    ManyTopics,
    NoResponse,
    ResponseMissing,
    ResponseAgentsOnly,
    ResponseArchived,
    ResponseEmailVariables,
    ResponseLinkRefused,
    SensitiveNotOfficial,
    CatchAllNotLast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Welcome,
    Line(TopicId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub code: Code,
    pub place: Place,
    pub locale: Option<Locale>,
}

/// Plan vérifié pour des langues servies : champs privés, construit seulement par [`ready`]. Il ne vaut que pour
/// l'état des réponses lu à cet instant : la mise en ligne (P5-T3b) le refait dans sa transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    outline: Outline,
    served: Vec<Locale>,
}

impl Ready {
    pub fn outline(&self) -> &Outline {
        &self.outline
    }
    /// Langues servies, triées et sans doublon.
    pub fn served(&self) -> &[Locale] {
        &self.served
    }
}

/// Le plan, s'il n'a aucune erreur ; sinon tous les constats.
pub fn ready(
    outline: &Outline,
    served: &[Locale],
    responses: &[(ResponseId, ResponseUse)],
) -> Result<Ready, Vec<Finding>> {
    let findings = check(outline, served, responses);
    if findings.iter().any(|f| f.level == Level::Error) {
        return Err(findings);
    }
    Ok(Ready { outline: outline.clone(), served: sorted(served) })
}

/// Tous les constats, dans l'ordre du plan : l'accueil, puis chaque thème suivi de ses sujets.
pub fn check(outline: &Outline, served: &[Locale], responses: &[(ResponseId, ResponseUse)]) -> Vec<Finding> {
    let served = sorted(served);
    let mut out = Findings(Vec::new());
    if served.is_empty() {
        out.error(Code::NoLanguage, Place::Welcome, None);
    }
    if outline.themes().is_empty() {
        out.error(Code::NoTheme, Place::Welcome, None);
    }
    out.missing(Code::MissingMessage, Place::Welcome, &served, |l| outline.welcome().get(l).is_some());
    for theme in outline.themes() {
        let place = Place::Line(theme.id);
        out.missing(Code::MissingLabel, place, &served, |l| theme.label.get(l).is_some());
        out.missing(Code::MissingMessage, place, &served, |l| theme.message.get(l).is_some());
        out.long_labels(place, &served, &theme.label);
        let count = theme.topics().len();
        if count < limits::BOT_TOPICS_PER_THEME_MIN {
            out.error(Code::TooFewTopics, place, None);
        } else if count > limits::BOT_TOPICS_PER_THEME_ADVICE {
            out.advice(Code::ManyTopics, place, None);
        }
        for (rank, topic) in theme.topics().iter().enumerate() {
            let place = Place::Line(topic.id);
            out.missing(Code::MissingLabel, place, &served, |l| topic.label.get(l).is_some());
            out.long_labels(place, &served, &topic.label);
            if let TopicKind::Answer(id) = &topic.kind {
                out.answer(place, &served, topic.mark, responses.iter().find(|(r, _)| r == id).map(|(_, u)| u));
            } else if topic.kind == TopicKind::Unanswered {
                out.error(Code::NoResponse, place, None);
            }
            if topic.mark == TopicMark::CatchAll && rank + 1 < count {
                out.advice(Code::CatchAllNotLast, place, None);
            }
        }
    }
    out.0
}

fn sorted(served: &[Locale]) -> Vec<Locale> {
    let mut served = served.to_vec();
    served.sort_unstable();
    served.dedup();
    served
}

struct Findings(Vec<Finding>);

impl Findings {
    fn error(&mut self, code: Code, place: Place, locale: Option<Locale>) {
        self.0.push(Finding { level: Level::Error, code, place, locale });
    }

    fn advice(&mut self, code: Code, place: Place, locale: Option<Locale>) {
        self.0.push(Finding { level: Level::Advice, code, place, locale });
    }

    /// Une erreur `code` par langue servie où `present` est faux.
    fn missing(&mut self, code: Code, place: Place, served: &[Locale], present: impl Fn(&Locale) -> bool) {
        for locale in served.iter().filter(|l| !present(l)) {
            self.error(code, place, Some(*locale));
        }
    }

    /// Un conseil par langue servie dont le bouton est long ; une langue non servie n'est pas montrée.
    fn long_labels(&mut self, place: Place, served: &[Locale], label: &Texts<Label>) {
        for (locale, text) in label.entries().iter().filter(|(l, _)| served.contains(l)) {
            if length(text.as_str()) > limits::BOT_LABEL_ADVICE_CHARS {
                self.advice(Code::LongLabel, place, Some(*locale));
            }
        }
    }

    fn answer(&mut self, place: Place, served: &[Locale], mark: TopicMark, state: Option<&ResponseUse>) {
        let lengths = match state {
            None => return self.error(Code::ResponseMissing, place, None),
            Some(ResponseUse::AgentsOnly) => return self.error(Code::ResponseAgentsOnly, place, None),
            Some(ResponseUse::Archived) => return self.error(Code::ResponseArchived, place, None),
            Some(ResponseUse::EmailVariables) => return self.error(Code::ResponseEmailVariables, place, None),
            Some(ResponseUse::LinkRefused) => return self.error(Code::ResponseLinkRefused, place, None),
            Some(ResponseUse::Official { lengths }) => lengths,
            Some(ResponseUse::Usable { lengths }) => {
                if mark == TopicMark::Sensitive {
                    self.error(Code::SensitiveNotOfficial, place, None);
                }
                lengths
            }
        };
        for locale in served {
            match lengths.iter().find(|(l, _)| l == locale) {
                None => self.error(Code::MissingAnswerText, place, Some(*locale)),
                Some((_, n)) if *n > limits::BOT_ANSWER_ADVICE_CHARS => {
                    self.advice(Code::LongAnswer, place, Some(*locale));
                }
                Some(_) => {}
            }
        }
    }
}
