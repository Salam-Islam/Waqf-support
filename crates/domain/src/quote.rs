//! Texte nouveau d'un email (P1-T6a, EMAIL §5) : on retire, en fin de corps, la citation du message précédent et la
//! signature. On ne coupe qu'en début de ligne et on ne retire qu'une fin : le texte nouveau est toujours un début du
//! corps. Un texte de la personne écrit sous une citation, ou entre ses lignes, est toujours gardé, avec la citation
//! au-dessus (audit du 22 déc. 2026) : dans le doute, on montre. S'il reste moins de 2 caractères visibles, on garde le
//! corps complet (jamais de message vide).

use crate::limits;

/// `Whole` : rien à retirer, ou il ne resterait rien ; le corps complet s'affiche. Il reste toujours accessible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewText {
    Whole,
    Trimmed(String),
}

/// En-tête de citation d'un webmail : (début de ligne, mot-clé, mot-clé juste avant le `:` final). Il faut aussi un
/// chiffre (la date), pour ne pas couper une phrase comme « Le responsable a écrit : ».
const QUOTE_HEADERS: [(&str, &str, bool); 7] = [
    ("On ", "wrote", true),
    ("Le ", "a écrit", true),
    ("El ", "escribió", true),
    ("Il ", "ha scritto", true),
    ("Am ", "schrieb", false),
    ("في ", "كتب", true),
    ("بتاريخ ", "كتب", false),
];
/// `-----Original Message-----` et ses traductions (Outlook), en minuscules.
const ORIGINAL_MESSAGE: [&str; 5] =
    ["original message", "message d'origine", "message d’origine", "mensaje original", "ursprüngliche nachricht"];
/// Bloc d'en-têtes d'Outlook : une ligne `De :` suivie de près d'une ligne `Envoyé :`.
const OUTLOOK_FROM: [&str; 5] = ["from:", "de:", "von:", "da:", "من:"];
const OUTLOOK_SENT: [&str; 5] = ["sent:", "envoyé:", "gesendet:", "enviado:", "inviato:"];
const MOBILE_SIGNATURES: [&str; 7] = [
    "envoyé de mon ",
    "envoyé depuis mon ",
    "sent from my ",
    "enviado desde mi ",
    "von meinem ",
    "gesendet von meinem ",
    "أرسلت من ",
];

#[must_use]
pub fn new_text(body: &str) -> NewText {
    let text = own_text(body);
    if text.trim().chars().count() < 2 || text == body.trim_end() {
        NewText::Whole
    } else {
        NewText::Trimmed(text.to_owned())
    }
}

/// Début du corps écrit par la personne elle-même, sans la citation ni la signature de fin ; vide s'il n'en reste
/// rien (un email qui ne fait que citer). Sert à ce qui ne doit lire que ses mots, comme la détection de langue.
#[must_use]
pub fn own_text(body: &str) -> &str {
    let mut lines = Vec::new();
    let mut start = 0;
    for raw in body.split_inclusive('\n') {
        lines.push((start, raw.trim_end_matches(['\n', '\r'])));
        start += raw.len();
    }
    // Une ligne citée suivie d'un texte de la personne (réponse sous la citation, ou entre ses lignes) n'est pas une fin :
    // la coupure se cherche après elle.
    let own = lines.get(..drop_signature(&lines, lines.len())).unwrap_or_default();
    let from = own.iter().rposition(|(_, line)| quoted(line)).map_or(0, |i| i + 1);
    let end = (from..lines.len()).find(|&i| quote_starts(&lines, i)).unwrap_or(lines.len());
    let end = drop_signature(&lines, end);
    let cut = lines.get(end).map_or(body.len(), |(start, _)| *start);
    body.get(..cut).unwrap_or(body).trim_end()
}

/// Recule `end` au-dessus de la citation et de la signature de fin.
fn drop_signature(lines: &[(usize, &str)], end: usize) -> usize {
    let mut end = drop_trailing_quote(lines, end);
    if let Some((_, last)) = end.checked_sub(1).and_then(|i| lines.get(i)) {
        let last = normalize(last).to_lowercase();
        // « Von meinem Handy aus geht es nicht. » est une phrase : la signature allemande finit par « gesendet ».
        if last.chars().count() <= limits::MOBILE_SIGNATURE_MAX_CHARS
            && MOBILE_SIGNATURES.iter().any(|s| last.starts_with(s))
            && (!last.starts_with("von meinem ") || last.ends_with("gesendet"))
        {
            end = drop_trailing_quote(lines, end - 1);
        }
    }
    // Une ligne `-- ` ne coupe qu'une signature courte et sans ligne citée : suivie d'un long texte, c'est un séparateur
    // du message ; suivie d'une citation puis d'un texte, la réponse est dessous.
    let kept = lines.get(..end).unwrap_or_default();
    let dash = kept.iter().rposition(|(_, l)| matches!(*l, "-- " | "--")).filter(|dash| {
        let below = kept.get(dash + 1..).unwrap_or_default();
        below.len() <= limits::SIGNATURE_MAX_LINES && !below.iter().any(|(_, l)| quoted(l))
    });
    dash.map_or(end, |dash| drop_trailing_quote(lines, dash))
}

fn quoted(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

/// Recule `end` tant que la dernière ligne gardée est vide ou citée (`>`).
fn drop_trailing_quote(lines: &[(usize, &str)], mut end: usize) -> usize {
    while let Some((_, line)) = end.checked_sub(1).and_then(|i| lines.get(i)) {
        if !(line.trim().is_empty() || quoted(line)) {
            break;
        }
        end -= 1;
    }
    end
}

fn quote_starts(lines: &[(usize, &str)], i: usize) -> bool {
    let Some((_, raw)) = lines.get(i) else { return false };
    if raw.len() > limits::QUOTE_HEADER_MAX_CHARS * 4 {
        return false;
    }
    let line = normalize(raw);
    let next = lines.get(i + 1).map_or_else(String::new, |(_, l)| normalize(l));
    let lower = line.to_lowercase();
    let outlook = OUTLOOK_FROM.iter().any(|p| lower.starts_with(p))
        && lines.iter().skip(i + 1).take(limits::QUOTE_OUTLOOK_LOOKAHEAD_LINES).any(|(_, l)| {
            let l = normalize(l).to_lowercase();
            OUTLOOK_SENT.iter().any(|p| l.starts_with(p))
        });
    let original = line.starts_with("--")
        && ORIGINAL_MESSAGE.contains(&lower.trim_matches(|c: char| c == '-' || c.is_whitespace()));
    // Gmail coupe parfois l'en-tête en deux lignes, juste après l'adresse (« On … <adresse> » puis « wrote: »), ou
    // juste avant quand le nom est long (« Le …, Nom < » puis « adresse> a écrit : »). La coupure doit tomber autour
    // de l'adresse, et la ligne suivante ne doit pas être déjà un en-tête à elle seule : sinon, la dernière ligne de
    // l'expéditeur (« Le Fajr du 12 est faux. ») serait prise pour le début de l'en-tête.
    let around_address = line.contains('@') || line.ends_with('<');
    let joined = format!("{line} {next}");
    let wrapped = !line.ends_with(':') && around_address && joined.contains('@') && !header(&next) && header(&joined);
    // Un en-tête écrit par une messagerie annonce des lignes `>`, ou porte l'adresse entre chevrons quand elle ne marque
    // pas les lignes citées (Yahoo). Sinon (« Le 12, l'imam nous a écrit : »), c'est une phrase de la personne.
    let announces = |text: &str, after: usize| {
        let first = lines.iter().skip(after).map(|(_, l)| l).find(|l| !l.trim().is_empty());
        let address = text.split_once('<').and_then(|(_, rest)| rest.split_once('>'));
        first.is_some_and(|l| quoted(l)) || address.is_some_and(|(address, _)| address.contains('@'))
    };
    (header(&line) && announces(&line, i + 1)) || (wrapped && announces(&joined, i + 2)) || outlook || original
}

fn header(line: &str) -> bool {
    let Some(head) = line.strip_suffix(':') else { return false };
    line.chars().count() <= limits::QUOTE_HEADER_MAX_CHARS
        && line.chars().any(char::is_numeric)
        && QUOTE_HEADERS.iter().any(|(prefix, keyword, at_end)| {
            line.starts_with(prefix)
                && if *at_end { head.trim_end().ends_with(keyword) } else { head.contains(keyword) }
        })
}

/// Ligne comparable : sans marques bidirectionnelles, espaces insécables en espaces, sans espace avant `:`.
fn normalize(line: &str) -> String {
    let line: String = line
        .chars()
        .filter(
            |c| !matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'),
        )
        .map(|c| if matches!(c, '\u{A0}' | '\u{202F}') { ' ' } else { c })
        .collect();
    line.trim().replace(" :", ":")
}
