//! Champs d'un bloc du bot (P5-T7a, BOT §17) : ce que l'équipe corrige dans le panneau, un champ à la fois. Un même
//! [`Field`] sert à écrire le champ dans la page ([`value`]) et à lire ce qui en revient ([`changed`]) : un champ montré est
//! toujours un champ que le serveur sait relire. Pur ; les règles des textes restent dans `domain`.

use std::hash::{DefaultHasher, Hash, Hasher};

use domain::bot::graph::{AnswerKind, AnswerName, BlockId, BlockKind, Button, Filing, Graph, Skip};
use domain::bot::{BotError, Description, Label, Message, Piece, Texts};
use domain::catalogue::CatalogueCode;
use domain::conversation::Priority;
use domain::response::{AllowedLinks, LinkParts, ResponseError};
use domain::youtube::YouTube;
use domain::{ArticleId, ArticleImageId, BotListId, Locale, ResponseId, TagId, limits};

use crate::bot_choices::sub_end;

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
    /// Ce que le bloc va chercher ailleurs : réponse, article, liste, classement (`web::bot_choices`) ou image.
    Cited,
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
            Self::Cited => "cited".to_owned(),
        }
    }

    pub(crate) fn parse(code: &str) -> Option<Self> {
        let locale = |code: &str| Locale::parse(code).ok();
        match code.split_once('-') {
            None => {
                let fields = [Self::Name, Self::Answer, Self::Skip, Self::Address, Self::Cited];
                fields.into_iter().find(|field| field.code() == code)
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
        (Field::Cited, BlockKind::Answer(id)) => Some(id.as_uuid().to_string()),
        (Field::Cited, BlockKind::Article { article, .. }) => Some(article.as_uuid().to_string()),
        (Field::Cited, BlockKind::List { list, .. }) => Some(list.as_uuid().to_string()),
        (Field::Cited, BlockKind::Mark { set, .. }) => Some(filing_code(set)),
        (Field::Cited, BlockKind::Image { image, .. }) => Some(image.as_uuid().to_string()),
        (Field::Cited, BlockKind::SubEnd { exit }) => Some(exit.to_string()),
        _ => None,
    }
}

/// Un classement, tel que la page l'envoie.
pub(crate) fn filing_code(set: &Filing) -> String {
    match set {
        Filing::Tag(tag) => format!("tag:{}", tag.as_uuid()),
        Filing::Product(product) => format!("product:{}", product.as_str()),
        Filing::Priority(priority) => format!("priority:{}", priority.as_str()),
    }
}

/// Un choix illisible, ou qui n'est plus offert.
pub(crate) const NOT_OFFERED: Refused = Refused("gesture-not-offered");

pub(crate) fn filing(typed: &str) -> Result<Filing, Refused> {
    let set = match typed.split_once(':') {
        Some(("tag", tag)) => TagId::parse(tag).ok().map(Filing::Tag),
        Some(("product", product)) => CatalogueCode::parse(product).ok().map(Filing::Product),
        Some(("priority", priority)) => Priority::parse(priority).map(Filing::Priority),
        _ => None,
    };
    set.ok_or(NOT_OFFERED)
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
        (Field::Cited, BlockKind::Answer(id)) => *id = ResponseId::parse(typed).map_err(|_| NOT_OFFERED)?,
        (Field::Cited, BlockKind::Article { article, .. }) => {
            *article = ArticleId::parse(typed).map_err(|_| NOT_OFFERED)?;
        }
        (Field::Cited, BlockKind::List { list, .. }) => *list = BotListId::parse(typed).map_err(|_| NOT_OFFERED)?,
        (Field::Cited, BlockKind::Mark { set, .. }) => *set = filing(typed)?,
        (Field::Cited, BlockKind::Image { image, .. }) => {
            *image = ArticleImageId::parse(typed).map_err(|_| NOT_OFFERED)?;
        }
        (Field::Cited, BlockKind::SubEnd { exit }) => *exit = sub_end(typed).ok_or(NOT_OFFERED)?.0,
        _ => return Err(GONE),
    }
    Ok(kind)
}

/// Ce que l'on fait des boutons d'un bloc ; le rang est celui de la page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rework {
    Add,
    Remove(usize),
    Up(usize),
    Down(usize),
}

impl Rework {
    pub(crate) fn parse(code: &str, rank: Option<usize>) -> Option<Self> {
        match (code, rank) {
            ("add", None) => Some(Self::Add),
            ("remove", Some(rank)) => Some(Self::Remove(rank)),
            ("up", Some(rank)) => Some(Self::Up(rank)),
            ("down", Some(rank)) => Some(Self::Down(rank)),
            _ => None,
        }
    }
}

/// L'état des boutons, en un mot que la page renvoie : textes et suites. Une autre personne en a changé un : le mot n'est plus le même.
pub(crate) fn seal(buttons: &[Button]) -> String {
    let mut hasher = DefaultHasher::new();
    for button in buttons {
        button.next.map(BlockId::get).hash(&mut hasher);
        for (locale, label) in button.label.entries() {
            (locale.as_str(), label.as_ref()).hash(&mut hasher);
        }
        '|'.hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// Ce que contient un bloc, en un mot que la page renvoie pour le copier ; où il mène ne compte pas.
pub(crate) fn content_seal(kind: &BlockKind) -> String {
    let mut hasher = DefaultHasher::new();
    format!("{:?}", kind.unlinked()).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Un bouton de plus, à écrire et à relier ; ou un bouton retiré ou déplacé, avec ses textes et sa suite.
pub(crate) fn reworked(buttons: &[Button], rework: Rework) -> Result<Vec<Button>, Refused> {
    const GONE: Refused = Refused("gesture-refused");
    let mut buttons = buttons.to_vec();
    match rework {
        Rework::Add if buttons.len() >= limits::BOT_BUTTONS_MAX => return Err(Refused("gesture-buttons-full")),
        Rework::Add => buttons.push(Button { label: Texts::new(Vec::new())?, next: None }),
        Rework::Remove(_) if buttons.len() <= limits::BOT_BUTTONS_MIN => return Err(Refused("gesture-buttons-few")),
        Rework::Remove(rank) if rank < buttons.len() => {
            buttons.remove(rank);
        }
        Rework::Up(rank) if (1..buttons.len()).contains(&rank) => buttons.swap(rank - 1, rank),
        Rework::Down(rank) if rank + 1 < buttons.len() => buttons.swap(rank, rank + 1),
        Rework::Remove(_) | Rework::Up(_) | Rework::Down(_) => return Err(GONE),
    }
    Ok(buttons)
}

#[cfg(test)]
mod tests {
    use domain::bot::graph::{BlockId, Button};
    use domain::bot::{BotError, Label, Texts};
    use domain::{Locale, limits};

    use super::{Questions, Refused, Rework, reworked, seal};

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

    /// Au plus neuf boutons, au moins deux ; chacun part avec ses textes et sa suite, et rien ne sort du bloc.
    #[test]
    fn ac_p5_t7_full_block_offers_no_add() -> Result<(), Box<dyn std::error::Error>> {
        let button = |n: u32| -> Result<Button, Box<dyn std::error::Error>> {
            Ok(Button { label: Texts::new(Vec::new())?, next: Some(BlockId::new(n)?) })
        };
        let ways = |buttons: &[Button]| buttons.iter().map(|b| b.next.map_or(0, BlockId::get)).collect::<Vec<_>>();
        let three = [button(1)?, button(2)?, button(3)?];
        for (rework, after) in [
            (Rework::Add, vec![1, 2, 3, 0]),
            (Rework::Remove(0), vec![2, 3]),
            (Rework::Remove(2), vec![1, 2]),
            (Rework::Up(1), vec![2, 1, 3]),
            (Rework::Up(2), vec![1, 3, 2]),
            (Rework::Down(0), vec![2, 1, 3]),
            (Rework::Down(1), vec![1, 3, 2]),
        ] {
            let done = reworked(&three, rework).map_err(|e| e.0)?;
            assert_eq!(ways(&done), after, "{rework:?}");
            assert_ne!(seal(&done), seal(&three), "{rework:?}");
        }
        for lost in [Rework::Remove(3), Rework::Up(0), Rework::Up(3), Rework::Down(2), Rework::Down(9)] {
            assert_eq!(reworked(&three, lost), Err(Refused("gesture-refused")), "{lost:?}");
        }
        let two = three.get(..limits::BOT_BUTTONS_MIN).ok_or("moins de deux")?;
        assert_eq!(reworked(two, Rework::Remove(0)), Err(Refused("gesture-buttons-few")));
        let most = vec![button(1)?; limits::BOT_BUTTONS_MAX];
        assert_eq!(reworked(&most, Rework::Add), Err(Refused("gesture-buttons-full")));
        assert_eq!(reworked(&most[1..], Rework::Add).map(|b| b.len()), Ok(limits::BOT_BUTTONS_MAX));
        // Le mot suit aussi les textes.
        let label = Texts::new(vec![(Locale::parse("fr")?, Label::parse("Oui")?)])?;
        let named = [Button { label, next: Some(BlockId::new(1)?) }];
        assert_ne!(seal(&named), seal(&[button(1)?]));
        assert_eq!(seal(&named), seal(&named.clone()));
        for (code, rank) in [("add", Some(1)), ("remove", None), ("up", None), ("down", None), ("sort", Some(1))] {
            assert_eq!(Rework::parse(code, rank), None, "{code}");
        }
        Ok(())
    }

    #[test]
    fn ac_p5_t7_too_many_languages_said() {
        assert_eq!(Refused::from(BotError::Languages), Refused("gesture-languages"));
        assert_eq!(Refused::from(BotError::Id), Refused("gesture-chars"));
    }
}
