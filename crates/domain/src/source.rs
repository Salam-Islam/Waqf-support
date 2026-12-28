//! Sources validées de l'IA (AI §3, P6-T2) : ce qu'une personne habilitée a écrit et publié, jamais un ticket. Une source
//! n'existe qu'avec une réponse de la bibliothèque, une page du centre d'aide ou un bulletin, jamais avec le texte brut d'un
//! message. Ce module prépare aussi les mots d'une question ; la recherche est dans `store::sources`, l'assemblage dans `ai::context`.

use std::fmt;

use crate::article::{ArticleTitle, ArticleVersion};
use crate::bulletin::BulletinText;
use crate::response::{ResponseText, ResponseTitle};
use crate::search::normalize;
use crate::{ArticleId, BulletinId, Locale, ResponseId, limits};

/// Type et identifiant d'une source, ou d'une section d'article ; son texte (`Display`) est ce que le modèle cite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceId {
    /// Réponse publique et active de la bibliothèque.
    Response(ResponseId),
    /// Page en ligne du centre d'aide. `section` : numéro donné par `kb::article_sections` ; `None` : la page entière.
    Article { id: ArticleId, version: ArticleVersion, section: Option<u16> },
    /// Bulletin montré au public.
    Bulletin(BulletinId),
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Response(id) => write!(f, "{}", id.as_uuid()),
            Self::Bulletin(id) => write!(f, "{}", id.as_uuid()),
            Self::Article { id, section: None, .. } => write!(f, "{}", id.as_uuid()),
            Self::Article { id, section: Some(section), .. } => write!(f, "{}#{section}", id.as_uuid()),
        }
    }
}

/// Un article entier ou une de ses sections, préparé par `kb::article_sections`.
#[derive(Clone, PartialEq, Eq)]
pub struct ArticlePart {
    /// Titres qui mènent à la section, du plus général au plus précis ; vide pour l'article entier.
    pub heading: String,
    /// Ce que le modèle lit : introductions, section et encadrés.
    pub text: String,
    /// Ce qui appartient à la section seule : dit son sujet au sommaire.
    pub own: String,
}

/// Une source dans une langue, faite par ces seuls constructeurs. Le compilateur ne prouve pas d'où vient le texte d'un
/// [`ArticlePart`] : il ne se prend que de `kb::article_sections`, sur une page en ligne lue par `store::sources`.
#[derive(Clone, PartialEq, Eq)]
pub struct Source {
    id: SourceId,
    lang: Locale,
    title: String,
    text: String,
    subject: Option<String>,
}

/// La taille seulement : un texte ne part pas au journal.
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Source({}, {}, {} octets)", self.id, self.lang, self.text.len())
    }
}

impl Source {
    #[must_use]
    pub fn response(id: ResponseId, lang: Locale, title: &ResponseTitle, text: &ResponseText) -> Self {
        let (title, text) = (title.as_str().to_owned(), text.authored());
        Self { id: SourceId::Response(id), lang, title, text, subject: None }
    }

    #[must_use]
    pub fn article(
        (id, version, section): (ArticleId, ArticleVersion, Option<u16>),
        lang: Locale,
        title: &ArticleTitle,
        part: ArticlePart,
    ) -> Self {
        let title = match part.heading.as_str() {
            "" => title.as_str().to_owned(),
            heading => format!("{} › {heading}", title.as_str()),
        };
        Self { id: SourceId::Article { id, version, section }, lang, title, text: part.text, subject: Some(part.own) }
    }

    /// Le titre dit au modèle que c'est un incident en cours : le texte du bulletin ne le dit pas toujours.
    #[must_use]
    pub fn bulletin(id: BulletinId, lang: Locale, text: &BulletinText) -> Self {
        let title = format!("Incident en cours : {}", text.title.as_str());
        let mut body = text.message.as_str().to_owned();
        if let Some(workaround) = &text.workaround {
            body.push('\n');
            body.push_str(workaround.as_str());
        }
        Self { id: SourceId::Bulletin(id), lang, title, text: body, subject: None }
    }

    #[must_use]
    pub fn id(&self) -> SourceId {
        self.id
    }

    #[must_use]
    pub fn lang(&self) -> Locale {
        self.lang
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Le texte donné au modèle, entier.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Le texte dont le sommaire montre le début : celui de la section, sans l'introduction de l'article.
    #[must_use]
    pub fn subject(&self) -> &str {
        self.subject.as_deref().unwrap_or(&self.text)
    }

    /// Une partie d'un article, à annoncer comme un extrait (ADR 0025).
    #[must_use]
    pub fn is_extract(&self) -> bool {
        matches!(self.id, SourceId::Article { section: Some(_), .. })
    }
}

/// Mots utiles d'une question déjà masquée, sans ses repères (`ai::context::Question::words`) : normalisés comme le texte cherché (`search::normalize`), distincts, sans mot vide de
/// sens ni chiffre, au moins `AI_QUESTION_WORD_MIN_CHARS` caractères chacun, au plus `AI_QUESTION_WORDS_MAX`. Pas de `Debug` : ce
/// sont des mots du contact.
#[derive(Clone, PartialEq, Eq)]
pub struct QuestionWords(Vec<String>);

/// Mots de trois lettres et plus qui ne disent rien du sujet (français, anglais, arabe), normalisés.
const EMPTY_WORDS: &str = "les des une est pas pour dans sur avec vous nous que qui quoi mon mes notre votre vos nos son ses cette ces mais plus \
     bonjour bonsoir salam merci svp cordialement comment quand pourquoi faire fait suis sont etre avoir avez avons \
     tout tous tres bien aussi car par ont ete depuis elle ils peut peux puis \
     quel quelle quels quelles autre autres voudrais veux voulons aimerais \
     the and for you your our not with this that are was how can have has please hello thanks thank what when why \
     from does did but its where which there would could want \
     السلام سلام عليكم ورحمه رحمه الله وبركاته بركاته شكرا هذا هذه التي الذي على الى كيف متى لماذا كان عند لكن نحن انا هل اريد هناك يمكن بين";

/// Particules collées au début d'un mot arabe (et, avec, pour, comme, article), de la plus longue à la plus courte.
const ARABIC_PREFIXES: [&str; 8] = ["وبال", "وال", "بال", "فال", "كال", "ولل", "لل", "ال"];

/// Forme cherchée d'un mot : sans particule ni ta marbuta finale en arabe, sans `s` ou `x` final ailleurs, tant qu'il
/// reste assez de lettres. Le mot est cherché n'importe où dans le texte : une forme courte trouve les formes longues.
fn stem(word: &str) -> &str {
    let min = limits::AI_QUESTION_WORD_MIN_CHARS;
    let longer = |rest: &str, than: usize| rest.chars().count() >= than;
    let bare = ARABIC_PREFIXES.iter().find_map(|p| word.strip_prefix(p)).filter(|r| longer(r, min)).unwrap_or(word);
    let arabic = bare.strip_suffix('ه').filter(|r| longer(r, min));
    // Une lettre de plus en latin : « prix » et « bus » gardent leur fin.
    arabic.or_else(|| bare.strip_suffix(['s', 'x']).filter(|r| longer(r, min + 1))).unwrap_or(bare)
}

impl QuestionWords {
    /// `None` : aucun mot utile, rien à chercher. Seuls les `AI_REDACT_MAX_CHARS` premiers caractères sont lus.
    pub fn parse(question: &str) -> Option<Self> {
        let start: String = question.chars().take(limits::AI_REDACT_MAX_CHARS).collect();
        let empty = |word: &str| EMPTY_WORDS.split_whitespace().any(|w| w == word);
        let mut words: Vec<String> = Vec::new();
        for word in normalize(&start).split(|c: char| !c.is_alphanumeric()) {
            let short = word.chars().count() < limits::AI_QUESTION_WORD_MIN_CHARS;
            let stem = stem(word);
            if short || word.chars().any(char::is_numeric) || empty(word) || words.iter().any(|w| w == stem) {
                continue;
            }
            words.push(stem.to_owned());
            if words.len() == limits::AI_QUESTION_WORDS_MAX {
                break;
            }
        }
        if words.is_empty() { None } else { Some(Self(words)) }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn words(question: &str) -> Vec<String> {
        QuestionWords::parse(question).map_or_default(|w| w.as_slice().to_vec())
    }

    #[test]
    fn ac_p6_t2_question_words_keep_only_useful_ones() {
        assert_eq!(
            words("Bonjour, l'ÉCRAN de notre mosquée est noir depuis hier !"),
            ["ecran", "mosquee", "noir", "hier"]
        );
        assert_eq!(words("Les écrans, l'écran, ÉCRANS"), ["ecran"], "pluriel et doublons");
        assert_eq!(words("bus gaz prix taux"), ["bus", "gaz", "prix", "taux"], "mots courts gardés entiers");
        assert_eq!(words("How do I pair the TV with your app?"), ["pair", "app"]);
        assert!(QuestionWords::parse("Bonjour, merci ! ... 12 \u{064E}").is_none());
        assert!(QuestionWords::parse("").is_none());
        assert_eq!(words("code ab12cd 12345 ٣٤٥٦ Ⅷabc"), ["code"], "aucun mot qui porte un chiffre");
        assert!(words("Quelle autre voudrais, where would هل اريد").is_empty(), "mots vides");
    }

    #[test]
    fn ac_p6_t2_question_words_strip_arabic_prefixes() {
        assert_eq!(words("السَّلامُ عليكم، الشاشة سوداء في المسجد"), ["شاش", "سوداء", "مسجد"]);
        assert_eq!(words("وبالمسجد بالمسجد للمسجد والمسجد"), ["مسجد"]);
        // Trop court sans sa particule : gardé entier.
        assert_eq!(words("الاب"), ["الاب"]);
    }

    #[test]
    fn ac_p6_t2_question_words_are_bounded() {
        let many =
            ('a'..='z').flat_map(|a| ('a'..='z').map(move |b| format!("mot{a}{b}"))).collect::<Vec<_>>().join(" ");
        let found = words(&many);
        assert_eq!(found.len(), limits::AI_QUESTION_WORDS_MAX);
        assert_eq!(found.first().map(String::as_str), Some("motaa"));
        let late = format!("{}tardif", " ".repeat(limits::AI_REDACT_MAX_CHARS));
        assert!(QuestionWords::parse(&late).is_none(), "au-delà de la borne, rien n'est lu");
    }

    proptest! {
        #[test]
        fn prop_question_words_normalized_and_bounded(question in "[a-zA-Zéàçù '،.0-9المسجدةوبىإ\u{064E}\u{200F}]{0,200}|\\PC{0,200}") {
            let found = words(&question);
            prop_assert!(found.len() <= limits::AI_QUESTION_WORDS_MAX);
            let text = normalize(&question);
            for (i, word) in found.iter().enumerate() {
                prop_assert!(word.chars().count() >= limits::AI_QUESTION_WORD_MIN_CHARS);
                prop_assert_eq!(&normalize(word), word);
                prop_assert!(!word.chars().any(char::is_numeric));
                prop_assert!(text.contains(word.as_str()), "{} absent de la question", word);
                prop_assert!(!found.iter().take(i).any(|w| w == word), "doublon {}", word);
            }
        }
    }
}
