//! Bibliothèque de réponses (P1-T12, BOT §4 et §5) : texte d'une réponse, partagé par les macros et le bot. Les règles
//! « bien formé » de BOT §4 s'appliquent à l'enregistrement, quel que soit le chemin (écran, requête forgée, import).
//! Un lien `[libellé](https://hôte/chemin)` est stocké en parties, avec le repère `[libellé](lien:N)` dans le texte.
//! Limites reprises par P5-T1a : pas de normalisation Unicode (dépendance à proposer), repli limité aux chiffres et
//! aux signes pleine chasse, signes diacritiques reconnus par plages.

use crate::bot::graph::PathPrefix;
use crate::limits;
use crate::richtext::{Inline, authored_line};
use crate::{ConversationNumber, ConversationPrefix, Locale};

/// Pourquoi un texte est refusé. Aucune variante ne recopie le texte : une erreur peut être journalisée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResponseError {
    #[error("texte vide")]
    Empty,
    #[error("texte trop long")]
    TooLong,
    #[error("caractère de contrôle, de direction ou invisible")]
    ForbiddenChar,
    #[error("trop de signes diacritiques sur une lettre")]
    TooManyMarks,
    #[error("trop de liens")]
    TooManyLinks,
    #[error("lien hors de la liste autorisée")]
    LinkNotAllowed,
    #[error("adresse web hors d'un lien")]
    WebAddress,
    #[error("adresse email dans le texte")]
    EmailAddress,
    #[error("numéro dans le texte")]
    Number,
    #[error("variable inconnue")]
    UnknownVariable,
    #[error("variable hors du texte d'email")]
    VariableNotAllowed,
    #[error("texte stocké mal formé")]
    Malformed,
    #[error("titre invalide")]
    Title,
    /// Plus de `RESPONSE_PASSAGES_MAX` paragraphes (ADR 0022) ; refusé à l'écriture seulement.
    #[error("trop de paragraphes")]
    TooManyPassages,
    #[error("entrée invalide dans la liste des liens autorisés")]
    AllowedLink,
}

/// Le texte commun sert aux macros et au bot ; le texte d'email, distinct, seul porte des variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Common,
    Email,
}

/// Variables admises (SPEC F-MACRO-2). `{{article:<slug>}}` attend la base d'articles (P4) : refusée d'ici là.
const VARIABLES: [&str; 3] = ["contact.prenom", "agent.prenom", "conversation.numero"];

/// Repère d'un lien dans le texte stocké : `[libellé](lien:N)`, N compté à partir de 1.
const MARKER: &str = "](lien:";

/// Hôte et chemin d'un lien, chacun dans sa forme admise (lettres ASCII minuscules, chiffres, `-` et `.` pour l'hôte ;
/// lettres, chiffres et `/ _ . -` pour le chemin, sans segment `.` ni `..`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkParts {
    host: String,
    path: String,
}

impl LinkParts {
    /// Une adresse `https://` bien formée, sans dire si elle est autorisée ([`AllowedLinks::admits`]).
    pub fn parse(url: &str) -> Result<Self, ResponseError> {
        let rest = url.strip_prefix("https://").ok_or(ResponseError::LinkNotAllowed)?;
        let (host, path) = rest.find('/').map_or((rest, "/"), |at| rest.split_at(at));
        let (host, path) = (host.to_ascii_lowercase(), path.to_owned());
        if host_ok(&host) && path_ok(&path) { Ok(Self { host, path }) } else { Err(ResponseError::LinkNotAllowed) }
    }
    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn url(&self) -> String {
        format!("https://{}{}", self.host, self.path)
    }
}

fn host_ok(host: &str) -> bool {
    let label_ok = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    host.len() <= limits::EMAIL_DOMAIN_MAX_BYTES && host.contains('.') && host.split('.').all(label_ok)
}

fn path_ok(path: &str) -> bool {
    let segment_ok = |s: &str| s != "." && s != "..";
    path.starts_with('/')
        && !path.contains("//")
        && path.chars().count() <= limits::RICH_LINK_MAX_CHARS
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b))
        && path.split('/').all(segment_ok)
}

/// Pourquoi une liste tapée à l'écran est refusée.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinksError {
    #[error("adresse refusée")]
    Entry(String),
    #[error("trop d'adresses")]
    TooMany,
}

/// Liste des liens autorisés (réglée à l'écran, P2-T37c ; avant, configuration du serveur) : entrées `hôte/début-de-chemin`, comparées à l'hôte exact
/// (ni sous-domaine ni port) et au début du chemin coupé sur un `/`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AllowedLinks(Vec<(String, String)>);

impl AllowedLinks {
    pub fn parse(entries: &[&str]) -> Result<Self, ResponseError> {
        if entries.len() > limits::RESPONSE_ALLOWED_LINKS_MAX {
            return Err(ResponseError::AllowedLink);
        }
        let entry = |text: &&str| {
            let (host, rest) = text.split_once('/').ok_or(ResponseError::AllowedLink)?;
            let prefix = format!("/{rest}");
            if !(host_ok(host) && path_ok(&prefix)) {
                return Err(ResponseError::AllowedLink);
            }
            Ok((host.to_owned(), prefix.trim_end_matches('/').to_owned()))
        };
        entries.iter().map(entry).collect::<Result<_, _>>().map(Self)
    }

    /// La liste tapée par une personne, une adresse par ligne : `https://` et la barre finale sont facultatifs, l'hôte se
    /// lit en minuscules, une adresse répétée ne compte qu'une fois.
    pub fn typed(text: &str) -> Result<Self, LinksError> {
        let mut found = Vec::new();
        for line in text.split_whitespace() {
            let whole = if line.contains("://") { line.to_owned() } else { format!("https://{line}") };
            let link = LinkParts::parse(&whole).map_err(|_| LinksError::Entry(line.to_owned()))?;
            let entry = (link.host, link.path.trim_end_matches('/').to_owned());
            if !found.contains(&entry) {
                found.push(entry);
            }
            if found.len() > limits::RESPONSE_ALLOWED_LINKS_MAX {
                return Err(LinksError::TooMany);
            }
        }
        Ok(Self(found))
    }

    /// Les entrées, telles que [`AllowedLinks::parse`] les relit, triées et sans doublon : deux listes égales permettent les mêmes liens.
    pub fn entries(&self) -> Vec<String> {
        let entry = |(host, prefix): &(String, String)| {
            if prefix.is_empty() { format!("{host}/") } else { format!("{host}{prefix}") }
        };
        self.0.iter().map(entry).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    }

    /// Débuts de chemin des sites autorisés : les seules pages qu'un déclencheur du bot peut viser (BOT §16). Un site entier
    /// donne « / ».
    pub fn pages(&self) -> Vec<PathPrefix> {
        let mut pages = Vec::new();
        for (_, prefix) in &self.0 {
            let page = PathPrefix::parse(if prefix.is_empty() { "/" } else { prefix });
            pages.extend(page.ok().filter(|page| !pages.contains(page)));
        }
        pages
    }

    /// L'adresse est-elle sous une entrée de la liste ?
    pub fn admits(&self, link: &LinkParts) -> bool {
        let under = |prefix: &str| {
            let tail = link.path.strip_prefix(prefix);
            tail.is_some_and(|tail| tail.is_empty() || tail.starts_with('/') || prefix.is_empty())
        };
        self.0.iter().any(|(host, prefix)| *host == link.host && under(prefix))
    }

    fn check(&self, url: &str) -> Result<LinkParts, ResponseError> {
        LinkParts::parse(url).ok().filter(|link| self.admits(link)).ok_or(ResponseError::LinkNotAllowed)
    }
}

/// Caractères de contrôle (sauf retour à la ligne et tabulation), de direction, invisibles, de remplissage, à usage
/// privé, sélecteurs de variante, étiquettes et non-caractères. Refusés dans une réponse, retirés d'une question avant
/// l'IA (`ai::context`) : une consigne cachée ne passe pas.
pub fn forbidden(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c,
            '\u{AD}' | '\u{34F}' | '\u{600}'..='\u{605}' | '\u{61C}' | '\u{6DD}' | '\u{70F}' | '\u{8E2}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
            | '\u{E000}'..='\u{F8FF}' | '\u{FDD0}'..='\u{FDEF}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFC}' | '\u{2800}' | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}' | '\u{F0000}'..='\u{10FFFF}')
        || (u32::from(c) & 0xFFFE) == 0xFFFE
}

/// Symbole qu'un clavier fait suivre de U+FE0F pour l'afficher en couleur (❤️, ⚠️, ➡️) : ni lettre, ni chiffre.
fn takes_emoji_style(c: char) -> bool {
    matches!(c, '\u{2190}'..='\u{21FF}' | '\u{2300}'..='\u{23FF}' | '\u{25A0}'..='\u{2775}' | '\u{2794}'..='\u{27BF}'
        | '\u{2B00}'..='\u{2BFF}' | '\u{1F300}'..='\u{1FAFF}')
}

/// Un caractère interdit dans `text`. U+FE0F, invisible, n'est admis que juste après un symbole : ailleurs, il
/// distinguerait deux textes qui se lisent pareil.
fn has_forbidden(text: &str) -> bool {
    let mut before = None;
    text.chars().any(|c| {
        let styled = c == '\u{FE0F}' && before.is_some_and(takes_emoji_style);
        before = Some(c);
        forbidden(c) && !styled
    })
}

/// Signes diacritiques des écritures les plus courantes (latine, grecque, cyrillique, hébraïque, arabe, syriaque).
fn mark(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{36F}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5BD}' | '\u{5BF}' | '\u{5C1}' | '\u{5C2}'
        | '\u{5C4}' | '\u{5C5}' | '\u{5C7}' | '\u{610}'..='\u{61A}' | '\u{64B}'..='\u{65F}' | '\u{670}'
        | '\u{6D6}'..='\u{6DC}' | '\u{6DF}'..='\u{6E4}' | '\u{6E7}' | '\u{6E8}' | '\u{6EA}'..='\u{6ED}' | '\u{711}'
        | '\u{730}'..='\u{74A}' | '\u{898}'..='\u{89F}' | '\u{8CA}'..='\u{8E1}' | '\u{8E3}'..='\u{8FF}'
        | '\u{900}'..='\u{903}' | '\u{93A}'..='\u{94F}' | '\u{951}'..='\u{957}' | '\u{962}' | '\u{963}'
        | '\u{E31}' | '\u{E34}'..='\u{E3A}' | '\u{E47}'..='\u{E4E}' | '\u{EB1}' | '\u{EB4}'..='\u{EBC}' | '\u{EC8}'..='\u{ECE}'
        | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
}

pub(crate) fn check_chars(text: &str) -> Result<(), ResponseError> {
    if has_forbidden(text) {
        return Err(ResponseError::ForbiddenChar);
    }
    let mut run = 0_usize;
    for c in text.chars() {
        run = if mark(c) { run + 1 } else { 0 };
        if run > limits::RESPONSE_MARKS_MAX {
            return Err(ResponseError::TooManyMarks);
        }
    }
    Ok(())
}

/// Copie repliée pour chercher des coordonnées (ici et dans le masquage de `ai::redact`) : signes pleine chasse ramenés
/// à l'ASCII, points et arobases de substitution ramenés aux leurs. Les chiffres de toutes les écritures sont reconnus
/// par `char::is_numeric`.
pub fn fold(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
        '\u{2024}' | '\u{3002}' | '\u{FE12}' | '\u{FE52}' | '\u{FF61}' => '.',
        '\u{FE6B}' => '@',
        '\u{2236}' => ':',
        '\u{2044}' | '\u{2215}' => '/',
        _ => c,
    }
}

/// Un mot qui ressemble à une adresse web : `www.…`, ou `nom.extension` (extension en lettres ou `xn--…`) dans un des morceaux
/// que séparent les signes autres que lettres, chiffres, `.` et `-` (`site:exemple.com`, `exemple.com?x`).
pub fn web_like(word: &str) -> bool {
    let domain = |piece: &str| {
        let tail = piece.rsplit('.').next().unwrap_or_default();
        let punycode = tail.strip_prefix("xn--").is_some_and(|rest| rest.chars().any(char::is_alphanumeric));
        piece.contains('.')
            && tail.chars().count() >= 2
            && (punycode || tail.chars().all(char::is_alphabetic))
            && piece.split('.').all(|label| !label.is_empty())
    };
    let word = word.to_lowercase();
    word.contains("www.")
        || word.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '-')).map(|p| p.trim_matches('.')).any(domain)
}

/// Coordonnées dans le texte visible (hors liens et variables) : adresse email, adresse web, numéro.
pub(crate) fn check_contact_details(visible: &str) -> Result<(), ResponseError> {
    let folded: String = visible.chars().map(fold).collect();
    if folded.contains('@') {
        return Err(ResponseError::EmailAddress);
    }
    if folded.contains("://") || folded.split_whitespace().any(web_like) {
        return Err(ResponseError::WebAddress);
    }
    let mut run = 0_usize;
    for c in folded.chars() {
        if c.is_numeric() {
            run += 1;
        } else if c.is_alphabetic() || c == '\n' {
            run = 0;
        }
        if run > limits::RESPONSE_DIGITS_MAX {
            return Err(ResponseError::Number);
        }
    }
    Ok(())
}

/// Coordonnées dans le texte tel qu'il s'affiche : gras, libellés et texte se touchent, variables vides. `parse` met une
/// espace entre eux et ne voit donc pas `**exemple**.com`.
fn check_glued(authored: &str) -> Result<(), ResponseError> {
    let mut visible = String::new();
    for line in authored.split('\n') {
        for part in authored_line(line) {
            match part {
                Inline::Text(s) | Inline::Bold(s) | Inline::Named { label: s, .. } | Inline::Link(s) => {
                    visible.push_str(&s);
                }
            }
        }
        visible.push('\n');
    }
    let mut joined = String::new();
    scan_variables(&visible, |before, _| joined.push_str(before))?;
    check_contact_details(&joined)
}

/// Parcourt les `{{…}}` d'un texte : `Ok(true)` s'il en porte, toutes connues ; `on_var` reçoit le texte entre deux
/// variables puis le nom de chaque variable.
fn scan_variables(text: &str, mut on_part: impl FnMut(&str, Option<&str>)) -> Result<bool, ResponseError> {
    let mut rest = text;
    let mut found = false;
    while let Some(at) = rest.find("{{") {
        let (before, open) = rest.split_at(at);
        let inner = open.get(2..).unwrap_or_default();
        let end = inner.find("}}").ok_or(ResponseError::UnknownVariable)?;
        let name = inner.get(..end).unwrap_or_default();
        if !VARIABLES.contains(&name) {
            return Err(ResponseError::UnknownVariable);
        }
        on_part(before, Some(name));
        found = true;
        rest = inner.get(end + 2..).unwrap_or_default();
    }
    on_part(rest, None);
    Ok(found)
}

/// Texte d'une réponse dans une langue, bien formé (BOT §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseText {
    kind: TextKind,
    template: String,
    links: Vec<LinkParts>,
}

impl ResponseText {
    /// Texte écrit par une personne dans l'outil : les règles de `parse`, au plus `RESPONSE_PASSAGES_MAX` paragraphes
    /// (ADR 0022), et aucune coordonnée coupée par du gras ou un libellé (`**exemple**.com`). Ces deux règles ne
    /// s'appliquent qu'à la saisie : un texte déjà enregistré, une version du bot ou un fichier d'échange se relisent avec
    /// `parse`, sans elles.
    pub fn parse_input(input: &str, kind: TextKind, allowed: &AllowedLinks) -> Result<Self, ResponseError> {
        let text = Self::parse(input, kind, allowed)?;
        if crate::response_passage::count(&text.authored()) > limits::RESPONSE_PASSAGES_MAX {
            return Err(ResponseError::TooManyPassages);
        }
        check_glued(&text.authored())?;
        Ok(text)
    }

    /// Texte saisi par une personne (ou importé) : `\r\n` devient `\n`, rien d'autre n'est retiré en silence.
    pub fn parse(input: &str, kind: TextKind, allowed: &AllowedLinks) -> Result<Self, ResponseError> {
        let text = input.replace("\r\n", "\n");
        if text.trim().is_empty() {
            return Err(ResponseError::Empty);
        }
        let (max, links_max) = match kind {
            TextKind::Common => (limits::RESPONSE_TEXT_MAX_CHARS, limits::RESPONSE_LINKS_MAX),
            TextKind::Email => (limits::RESPONSE_EMAIL_TEXT_MAX_CHARS, limits::RESPONSE_EMAIL_LINKS_MAX),
        };
        if text.chars().count() > max {
            return Err(ResponseError::TooLong);
        }
        check_chars(&text)?;
        let mut template = Vec::new();
        let mut visible = String::new();
        let mut links = Vec::new();
        for line in text.split('\n') {
            let mut out = String::new();
            for part in authored_line(line) {
                match part {
                    Inline::Text(s) | Inline::Bold(s) if s.contains(MARKER) => return Err(ResponseError::Malformed),
                    Inline::Text(s) => {
                        visible.push_str(&s);
                        out.push_str(&s);
                    }
                    Inline::Bold(s) => {
                        visible.push_str(&s);
                        out.push_str("**");
                        out.push_str(&s);
                        out.push_str("**");
                    }
                    Inline::Link(_) => return Err(ResponseError::WebAddress),
                    Inline::Named { label, url } => {
                        links.push(allowed.check(&url)?);
                        out.push('[');
                        out.push_str(&label);
                        out.push_str(MARKER);
                        out.push_str(&links.len().to_string());
                        out.push(')');
                        visible.push_str(&label);
                    }
                }
                visible.push(' ');
            }
            visible.push('\n');
            template.push(out);
        }
        if links.len() > links_max {
            return Err(ResponseError::TooManyLinks);
        }
        let template = template.join("\n");
        // Une variable peut valoir un blanc ou rien : les deux lectures sont vérifiées (`061234{{v}}5678`).
        let (mut spaced, mut joined) = (String::new(), String::new());
        let has_variables = scan_variables(&visible, |before, _| {
            spaced.push_str(before);
            spaced.push(' ');
            joined.push_str(before);
        })?;
        if has_variables && kind == TextKind::Common {
            return Err(ResponseError::VariableNotAllowed);
        }
        check_contact_details(&spaced)?;
        check_contact_details(&joined)?;
        Ok(Self { kind, template, links })
    }

    /// Texte relu en base : les liens stockés doivent avoir la forme admise et correspondre un à un aux repères ;
    /// toutes les autres règles sont revérifiées. La liste autorisée du jour n'intervient pas ici.
    pub fn from_stored(template: &str, links: &[(String, String)], kind: TextKind) -> Result<Self, ResponseError> {
        let parts: Vec<LinkParts> =
            links.iter().map(|(host, path)| LinkParts { host: host.clone(), path: path.clone() }).collect();
        let entries: Vec<String> = parts.iter().map(|link| format!("{}{}", link.host, link.path)).collect();
        let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
        let allowed = AllowedLinks::parse(&entries).map_err(|_| ResponseError::Malformed)?;
        let authored = substitute(template, &parts).ok_or(ResponseError::Malformed)?;
        let text = Self::parse(&authored, kind, &allowed)?;
        if text.links == parts && text.template == template { Ok(text) } else { Err(ResponseError::Malformed) }
    }

    /// Texte stocké, avec les repères `[libellé](lien:N)`.
    pub fn template(&self) -> &str {
        &self.template
    }
    pub fn kind(&self) -> TextKind {
        self.kind
    }
    pub fn links(&self) -> &[LinkParts] {
        &self.links
    }
    /// Texte tel qu'une personne l'écrit et le relit : liens reconstruits, variables en place.
    pub fn authored(&self) -> String {
        substitute(&self.template, &self.links).unwrap_or_default()
    }
}

/// Remplace chaque repère `](lien:N)` par l'adresse du N-ième lien ; `None` si un repère ne désigne aucun lien.
fn substitute(template: &str, links: &[LinkParts]) -> Option<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(at) = rest.find(MARKER) {
        let (before, marker) = rest.split_at(at);
        let tail = marker.get(MARKER.len()..)?;
        let end = tail.find(')')?;
        let n: usize = tail.get(..end)?.parse().ok()?;
        let link = links.get(n.checked_sub(1)?)?;
        out.push_str(before);
        out.push_str("](");
        out.push_str(&link.url());
        out.push(')');
        rest = tail.get(end + 1..)?;
    }
    out.push_str(rest);
    Some(out)
}

/// Titre d'une réponse : espaces de bord retirés, 1 à `RESPONSE_TITLE_MAX_CHARS` caractères sur une ligne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseTitle(String);

impl ResponseTitle {
    pub fn parse(input: &str) -> Result<Self, ResponseError> {
        let title = input.trim();
        let ok = !title.is_empty()
            && title.chars().count() <= limits::RESPONSE_TITLE_MAX_CHARS
            && !has_forbidden(title)
            && !title.contains(['\n', '\t']);
        if ok { Ok(Self(title.to_owned())) } else { Err(ResponseError::Title) }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Portée d'une réponse : publique (bot, macros ; modifiée seulement avec `CanEditSharedResponses`, D5) ou réservée aux agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseScope {
    Public,
    Agents,
}

impl ResponseScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Agents => "agents",
        }
    }
    pub fn parse(text: &str) -> Result<Self, ResponseError> {
        match text {
            "public" => Ok(Self::Public),
            "agents" => Ok(Self::Agents),
            _ => Err(ResponseError::Malformed),
        }
    }
}

/// Une révision dans une langue : le texte commun et, s'il est distinct, le texte d'email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    common: ResponseText,
    email: Option<ResponseText>,
}

impl Translation {
    pub fn new(common: ResponseText, email: Option<ResponseText>) -> Result<Self, ResponseError> {
        let kinds_ok = common.kind == TextKind::Common && email.as_ref().is_none_or(|e| e.kind == TextKind::Email);
        if kinds_ok { Ok(Self { common, email }) } else { Err(ResponseError::Malformed) }
    }
    pub fn common(&self) -> &ResponseText {
        &self.common
    }
    pub fn email(&self) -> Option<&ResponseText> {
        self.email.as_ref()
    }
}
/// Valeurs des variables. Un prénom est nettoyé : il ne garde que lettres (ni chiffre, ni chiffre romain), signes
/// diacritiques (aucun en tête, 4 à la suite au plus), espaces, `-` et apostrophes, sans tiret ni apostrophe de bord,
/// `RESPONSE_VALUE_MAX_CHARS` caractères au plus. Le numéro vient de la demande (`ConversationNumber`), jamais d'une
/// saisie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values {
    contact_first_name: String,
    agent_first_name: String,
    conversation_number: String,
    /// Le numéro sans ses chiffres (`WS-`), pour relire le texte rendu sans compter ces chiffres-là.
    number_prefix: String,
}

fn clean_name(value: &str) -> String {
    let kept = |c: &char| {
        !forbidden(*c)
            && (c.is_alphabetic() && !c.is_numeric() || mark(*c) || matches!(c, ' ' | '-' | '\'' | '\u{2019}'))
    };
    let mut marks = 0_usize;
    let mut out = String::new();
    for c in value.chars().filter(kept).skip_while(|c| mark(*c)).take(limits::RESPONSE_VALUE_MAX_CHARS) {
        marks = if mark(c) { marks + 1 } else { 0 };
        if marks <= limits::RESPONSE_MARKS_MAX {
            out.push(c);
        }
    }
    out.trim_matches(|c: char| matches!(c, ' ' | '-' | '\'' | '\u{2019}')).to_owned()
}

impl Values {
    pub fn new(
        contact_first_name: Option<&str>,
        agent_first_name: Option<&str>,
        number: &ConversationNumber,
        prefix: &ConversationPrefix,
    ) -> Self {
        Self {
            contact_first_name: clean_name(contact_first_name.unwrap_or_default()),
            agent_first_name: clean_name(agent_first_name.unwrap_or_default()),
            conversation_number: number.to_text(prefix),
            number_prefix: format!("{}-", prefix.as_str()),
        }
    }
}

/// Texte prêt à relire dans le champ de réponse, et les variables restées vides (pour avertir l'agent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub text: String,
    pub empty: Vec<&'static str>,
}

/// Remplace les variables (`values` dans l'ordre de `VARIABLES`) ; renvoie aussi les variables vides rencontrées.
fn fill(text: &ResponseText, values: [&str; 3]) -> Result<(String, Vec<&'static str>), ResponseError> {
    let mut out = String::new();
    let mut empty = Vec::new();
    scan_variables(&text.authored(), |before, name| {
        out.push_str(before);
        let found = VARIABLES.iter().zip(values).find(|(known, _)| Some(**known) == name);
        if let Some((known, value)) = found {
            out.push_str(value);
            if value.is_empty() && !empty.contains(known) {
                empty.push(*known);
            }
        }
    })?;
    Ok((out, empty))
}

/// Le texte rendu ne porte que les liens de la réponse, aucun caractère interdit ni trop de signes, et son texte
/// visible (`checked`, rendu avec le numéro sans ses chiffres) aucune coordonnée.
fn sound(text: &ResponseText, out: &str, checked: &str) -> bool {
    let expected: Vec<String> = text.links.iter().map(LinkParts::url).collect();
    let mut found = Vec::new();
    for part in out.split('\n').flat_map(authored_line) {
        match part {
            Inline::Link(_) => return false,
            Inline::Named { url, .. } => found.push(url),
            Inline::Text(_) | Inline::Bold(_) => {}
        }
    }
    let mut visible = String::new();
    for line in checked.split('\n') {
        for part in authored_line(line) {
            match part {
                Inline::Text(s) | Inline::Bold(s) | Inline::Named { label: s, .. } | Inline::Link(s) => {
                    visible.push_str(&s);
                }
            }
            visible.push(' ');
        }
        visible.push('\n');
    }
    found == expected && check_chars(out).is_ok() && check_contact_details(&visible).is_ok()
}

/// Rend une réponse au moment de l'insérer : liens reconstruits, variables remplacées. Le texte rendu est relu
/// (`sound`) ; si le prénom du contact, collé au texte, le rend non conforme, il est retiré et signalé vide. Sinon
/// `Malformed`.
pub fn render(text: &ResponseText, values: &Values) -> Result<Rendered, ResponseError> {
    let agent = values.agent_first_name.as_str();
    let hides_details = |contact: &str| -> Result<bool, ResponseError> {
        let (shown, _) = fill(text, [contact, agent, values.number_prefix.as_str()])?;
        Ok(check_glued(&shown).is_err())
    };
    // Un texte enregistré avant la règle peut déjà cacher une adresse sous du gras : le prénom n'y est pour rien.
    let already = hides_details("")?;
    for contact in [values.contact_first_name.as_str(), ""] {
        let (out, empty) = fill(text, [contact, agent, values.conversation_number.as_str()])?;
        let (checked, _) = fill(text, [contact, agent, values.number_prefix.as_str()])?;
        if sound(text, &out, &checked) && (already || !hides_details(contact)?) {
            return Ok(Rendered { text: out, empty });
        }
    }
    Err(ResponseError::Malformed)
}

/// Langue retenue pour insérer une réponse (SPEC F-MACRO-3, ADR 0022).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageChoice {
    /// La langue du contact.
    Exact(Locale),
    /// Repli (la langue réglée pour une demande sans langue connue, l'anglais, sinon la langue d'origine de la réponse) :
    /// l'écran avertit l'agent.
    Fallback(Locale),
    /// Ni la langue du contact, ni l'anglais, ni la langue d'origine.
    Missing,
}

/// Langue du contact si la réponse l'a. Sinon l'anglais, puis la langue d'origine de la réponse (`origin`) ; quand la
/// langue de la demande est inconnue, `unknown`, réglée par l'organisation, passe d'abord.
pub fn choose_language(
    available: &[Locale],
    origin: &Locale,
    wanted: Option<&Locale>,
    unknown: &Locale,
) -> LanguageChoice {
    if let Some(wanted) = wanted.filter(|w| available.contains(w)) {
        return LanguageChoice::Exact(*wanted);
    }
    let first = if wanted.is_none() { unknown.as_str() } else { "en" };
    [first, "en", origin.as_str()]
        .iter()
        .find_map(|code| available.iter().find(|l| l.as_str() == *code))
        .map_or(LanguageChoice::Missing, |l| LanguageChoice::Fallback(*l))
}
