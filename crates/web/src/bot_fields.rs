//! Champs d'un bloc du bot (P5-T7a, BOT §17) : ce que l'équipe corrige dans le panneau, un champ à la fois. Un même
//! [`Field`] sert à écrire le champ dans la page ([`value`]) et à lire ce qui en revient ([`changed`]) : un champ montré est
//! toujours un champ que le serveur sait relire. Pur ; les règles des textes restent dans `domain`.

use domain::Locale;
use domain::bot::graph::{AnswerKind, AnswerName, BlockId, BlockKind, Graph, Skip};
use domain::bot::{BotError, Description, Label, Message, Piece, Texts};
use domain::response::{AllowedLinks, LinkParts, ResponseError};
use domain::youtube::YouTube;

/// Un champ, par le nom qui le désigne dans la page et dans la requête.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    /// Texte du bloc : ce que lit le visiteur.
    Text(Locale),
    /// Libellé d'un lien ou d'une vidéo, description d'une image.
    Label(Locale),
    /// Bouton, par son rang.
    Button(usize, Locale),
    Fallback(Locale),
    Name,
    Answer,
    Skip,
    Address,
}

/// Pourquoi un champ est refusé : une clé de message, jamais le texte tapé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refused(pub(crate) &'static str);

impl From<BotError> for Refused {
    fn from(error: BotError) -> Self {
        Self(match error {
            BotError::Text(ResponseError::TooLong) => "gesture-too-long",
            BotError::Text(ResponseError::Empty) => "gesture-empty",
            BotError::Text(ResponseError::EmailAddress | ResponseError::Number) => "gesture-contact",
            BotError::Text(ResponseError::WebAddress | ResponseError::TooManyLinks | ResponseError::LinkNotAllowed) => {
                "gesture-web"
            }
            BotError::Reference => "gesture-reference",
            BotError::NotOneLine => "gesture-one-line",
            BotError::Script => "gesture-script",
            BotError::Languages => "gesture-languages",
            _ => "gesture-chars",
        })
    }
}

/// Formes d'une réponse : code de la requête, puis clé de son nom.
pub(crate) const ANSWERS: [(AnswerKind, &str, &str); 6] = [
    (AnswerKind::ShortText, "short", "panel-answer-short"),
    (AnswerKind::LongText, "long", "panel-answer-long"),
    (AnswerKind::Number, "number", "panel-answer-number"),
    (AnswerKind::Date, "date", "panel-answer-date"),
    (AnswerKind::Email, "email", "panel-answer-email"),
    (AnswerKind::Identifier, "identifier", "panel-answer-identifier"),
];
pub(crate) const SKIPS: [(&str, &str); 2] = [("may", "panel-skip-may"), ("never", "panel-skip-never")];

impl Field {
    pub(crate) fn code(self) -> String {
        match self {
            Self::Text(l) => format!("text-{}", l.as_str()),
            Self::Label(l) => format!("label-{}", l.as_str()),
            Self::Button(rank, l) => format!("button-{rank}-{}", l.as_str()),
            Self::Fallback(l) => format!("fallback-{}", l.as_str()),
            Self::Name => "name".to_owned(),
            Self::Answer => "answer".to_owned(),
            Self::Skip => "skip".to_owned(),
            Self::Address => "address".to_owned(),
        }
    }

    pub(crate) fn parse(code: &str) -> Option<Self> {
        let locale = |code: &str| Locale::parse(code).ok();
        match code.split_once('-') {
            None => {
                [Self::Name, Self::Answer, Self::Skip, Self::Address].into_iter().find(|field| field.code() == code)
            }
            Some(("text", l)) => locale(l).map(Self::Text),
            Some(("label", l)) => locale(l).map(Self::Label),
            Some(("fallback", l)) => locale(l).map(Self::Fallback),
            Some(("button", rest)) => {
                let (rank, l) = rest.split_once('-')?;
                Some(Self::Button(rank.parse().ok()?, locale(l)?))
            }
            Some(_) => None,
        }
    }
}

/// Nom de la réponse que demande chaque question du bot : un texte la cite par ce nom, entre accolades.
pub(crate) struct Questions(Vec<(BlockId, String)>);

impl Questions {
    pub(crate) fn of(graph: &Graph) -> Self {
        let blocks = graph.flows().iter().flat_map(|flow| &flow.blocks);
        let named = blocks.filter_map(|block| match &block.kind {
            BlockKind::Question { name, .. } => Some((block.id, name.as_str().to_owned())),
            _ => None,
        });
        Self(named.collect())
    }

    /// `{{Prénom}}` ; par son numéro si la question manque, ou si son nom ne se relirait pas entre accolades.
    pub(crate) fn cite(&self, id: BlockId) -> String {
        let named = self.0.iter().find(|(known, name)| *known == id && !name.contains(['{', '}']));
        named.map_or_else(|| format!("{{{{{}}}}}", id.get()), |(_, name)| format!("{{{{{name}}}}}"))
    }

    /// Le texte tel que l'équipe le lit et le tape.
    fn shown(&self, text: &Message) -> String {
        let piece = |piece| match piece {
            Piece::Text(text) => text,
            Piece::Answer(id) => self.cite(id),
        };
        text.pieces().into_iter().map(piece).collect()
    }

    /// Le texte tel que le bot le garde : chaque nom redevient un numéro. Un nom inconnu reste, et `Message` le refuse.
    fn stored(&self, typed: &str) -> String {
        let mut out = String::new();
        let mut rest = typed;
        while let Some((before, after)) = rest.split_once("{{") {
            let Some((name, tail)) = after.split_once("}}") else { break };
            let wanted = name.trim().to_lowercase();
            let id = self.0.iter().find(|(_, known)| known.to_lowercase() == wanted);
            let id = id.map_or_else(|| name.trim().to_owned(), |(id, _)| id.get().to_string());
            out.push_str(&format!("{before}{{{{{id}}}}}"));
            rest = tail;
        }
        out + rest
    }
}

fn get<T: AsRef<str>>(texts: &Texts<T>, locale: Locale) -> String {
    texts.get(&locale).map(|text| text.as_ref().to_owned()).unwrap_or_default()
}

/// Le contenu du champ, tel que la page le montre ; `None` : ce bloc n'a pas ce champ.
pub(crate) fn value(kind: &BlockKind, field: Field, questions: &Questions) -> Option<String> {
    match (field, kind) {
        (Field::Text(l), _) => kind.text().map(|t| t.get(&l).map(|text| questions.shown(text)).unwrap_or_default()),
        (Field::Label(l), BlockKind::Image { text, .. }) => Some(get(text, l)),
        (Field::Label(l), _) => kind.outside().map(|(text, _)| get(text, l)),
        (Field::Button(rank, l), _) => kind.buttons().get(rank).map(|button| get(&button.label, l)),
        (Field::Address, _) => kind.outside().map(|(_, url)| url),
        (Field::Fallback(l), BlockKind::Question { fallback, .. }) => Some(get(fallback, l)),
        (Field::Name, BlockKind::Question { name, .. }) => Some(name.as_str().to_owned()),
        (Field::Answer, BlockKind::Question { answer, .. }) => {
            ANSWERS.iter().find(|(known, ..)| known == answer).map(|(_, code, _)| (*code).to_owned())
        }
        (Field::Skip, BlockKind::Question { skipped, .. }) => {
            Some(if matches!(skipped, Skip::Never) { "never" } else { "may" }.to_owned())
        }
        _ => None,
    }
}

/// Le texte de cette langue remplacé ; effacé, il manque, ce que la vérification signale.
fn write<T: AsRef<str> + Clone>(
    texts: &mut Texts<T>,
    locale: Locale,
    typed: &str,
    parse: impl Fn(&str) -> Result<T, BotError>,
) -> Result<(), Refused> {
    let mut entries: Vec<(Locale, T)> = texts.entries().iter().filter(|(l, _)| *l != locale).cloned().collect();
    if !typed.trim().is_empty() {
        entries.push((locale, parse(typed)?));
    }
    *texts = Texts::new(entries)?;
    Ok(())
}

/// L'adresse d'une page, sur un site de la liste.
pub(crate) fn link(typed: &str, allowed: &AllowedLinks) -> Result<LinkParts, Refused> {
    let link = LinkParts::parse(typed.trim()).map_err(|_| Refused("gesture-address"))?;
    if allowed.admits(&link) { Ok(link) } else { Err(Refused("gesture-site")) }
}

pub(crate) fn video(typed: &str) -> Result<YouTube, Refused> {
    YouTube::parse(typed.trim()).ok_or(Refused("gesture-video"))
}

/// Le bloc avec ce champ remplacé par `typed`. Les suites ne changent pas, sauf celle de « Passer », qui s'en va avec elle.
pub(crate) fn changed(
    kind: &BlockKind,
    field: Field,
    typed: &str,
    (questions, allowed): (&Questions, &AllowedLinks),
) -> Result<BlockKind, Refused> {
    const GONE: Refused = Refused("gesture-gone");
    let mut kind = kind.clone();
    match (field, &mut kind) {
        (
            Field::Text(l),
            BlockKind::Message { text, .. }
            | BlockKind::Buttons { text, .. }
            | BlockKind::Question { text, .. }
            | BlockKind::List { thanks: text, .. },
        ) => write(text, l, &questions.stored(typed), Message::parse)?,
        (Field::Label(l), BlockKind::Link { text, .. } | BlockKind::Video { title: text, .. }) => {
            write(text, l, typed.trim(), Label::parse)?;
        }
        (Field::Label(l), BlockKind::Image { text, .. }) => write(text, l, typed.trim(), Description::parse)?,
        (Field::Button(rank, l), BlockKind::Buttons { buttons, .. }) => {
            let button = buttons.get_mut(rank).ok_or(GONE)?;
            write(&mut button.label, l, typed.trim(), Label::parse)?;
        }
        (Field::Fallback(l), BlockKind::Question { fallback, .. }) => write(fallback, l, typed.trim(), Label::parse)?,
        (Field::Name, BlockKind::Question { name, .. }) => {
            // Le nom s'écrit entre accolades dans un texte : il n'en porte pas.
            if typed.contains(['{', '}']) {
                return Err(Refused("gesture-chars"));
            }
            *name = AnswerName::parse(typed)?;
        }
        (Field::Answer, BlockKind::Question { answer, .. }) => {
            *answer = ANSWERS.iter().find(|(_, code, _)| *code == typed).ok_or(GONE)?.0;
        }
        (Field::Skip, BlockKind::Question { skipped, received, .. }) => match (typed, &skipped) {
            ("never", _) => *skipped = Skip::Never,
            // Passer mène d'abord au même endroit que répondre.
            ("may", Skip::Never) => *skipped = Skip::To(*received),
            ("may", Skip::To(_)) => {}
            _ => return Err(GONE),
        },
        (Field::Address, BlockKind::Link { to, .. }) => {
            *to = link(typed, allowed)?;
        }
        (Field::Address, BlockKind::Video { video, .. }) => {
            *video = self::video(typed)?;
        }
        _ => return Err(GONE),
    }
    Ok(kind)
}

#[cfg(test)]
mod tests {
    use domain::bot::BotError;
    use domain::bot::graph::BlockId;

    use super::{Questions, Refused};

    /// Un nom importé avec une accolade ne se relirait pas : la réponse se cite alors par son numéro, et se relit.
    #[test]
    fn ac_p5_t7_cited_name_always_readable() -> Result<(), Box<dyn std::error::Error>> {
        let id = BlockId::new;
        let named = |id, name: &str| (id, name.to_owned());
        let questions = Questions(vec![named(id(2)?, "Prénom"), named(id(3)?, "a}b"), named(id(4)?, "a{b")]);
        for (block, cited) in [(2, "{{Prénom}}"), (3, "{{3}}"), (4, "{{4}}"), (5, "{{5}}")] {
            assert_eq!(questions.cite(id(block)?), cited);
            assert_eq!(questions.stored(cited), format!("{{{{{block}}}}}"));
        }
        assert_eq!(questions.stored("a {{ PRÉNOM }}b{{x}} {{fin"), "a {{2}}b{{x}} {{fin");
        Ok(())
    }

    #[test]
    fn ac_p5_t7_too_many_languages_said() {
        assert_eq!(Refused::from(BotError::Languages), Refused("gesture-languages"));
        assert_eq!(Refused::from(BotError::Id), Refused("gesture-chars"));
    }
}
