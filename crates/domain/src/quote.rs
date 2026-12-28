//! Texte nouveau d'un email (P1-T6a, EMAIL §5) : on retire, en fin de corps, la citation du message précédent et la
//! signature. On ne coupe qu'en début de ligne et on ne retire qu'une fin : le texte nouveau est toujours un début du
//! corps. Un texte de la personne écrit sous une citation marquée `>`, ou entre ses lignes, est gardé, avec la citation
//! au-dessus (audit du 22 déc. 2026). Sous une citation sans marque (Outlook, Yahoo), rien ne le distingue du message
//! cité : il est retiré avec elle (cas restants : EMAIL §5). S'il reste moins de 2 caractères visibles, on garde le corps
//! complet (jamais de message vide).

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
const OUTLOOK_SENT: [&str; 7] = ["sent:", "envoyé:", "gesendet:", "enviado:", "enviado el:", "inviato:", "تم الإرسال:"];
/// Début d'une signature mobile ; le reste de la ligne ne doit nommer que l'appareil (`DEVICES`, `DEVICE_DETAILS`).
const MOBILE_SIGNATURES: [&str; 7] = [
    "envoyé de mon ",
    "envoyé depuis mon ",
    "sent from my ",
    "enviado desde mi ",
    "von meinem ",
    "gesendet von meinem ",
    "أرسلت من ",
];
/// Appareils et marques, en minuscules : il en faut au moins un.
const DEVICES: [&str; 42] = [
    "iphone",
    "ipad",
    "ipod",
    "mac",
    "macbook",
    "android",
    "samsung",
    "galaxy",
    "huawei",
    "honor",
    "xiaomi",
    "redmi",
    "pixel",
    "oppo",
    "oneplus",
    "motorola",
    "nokia",
    "xperia",
    "blackberry",
    "phone",
    "smartphone",
    "tablet",
    "mobile",
    "téléphone",
    "portable",
    "tablette",
    "móvil",
    "teléfono",
    "celular",
    "tableta",
    "handy",
    "tablett",
    "هاتفي",
    "الهاتف",
    "هاتف",
    "جوالي",
    "الجوال",
    "جهازي",
    "جهاز",
    "آيفون",
    "الآيفون",
    "أندرويد",
];
/// Mots admis à côté de l'appareil ; un modèle court avec un chiffre (« S23 ») l'est aussi.
const DEVICE_DETAILS: [&str; 15] = [
    "pro",
    "plus",
    "ultra",
    "mini",
    "max",
    "lite",
    "note",
    "air",
    "device",
    "appareil",
    "gerät",
    "gesendet",
    "الخاص",
    "بي",
    "الـ",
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

/// Texte à montrer d'un email déjà reçu (P1-T23) : celui gardé à la réception, ou celui que les règles d'aujourd'hui
/// trouvent s'il est plus court (un en-tête de citation que l'ancienne version laissait). Il reste un début du texte gardé.
#[must_use]
pub fn shown_text(body: &str, kept: &str) -> String {
    match new_text(body) {
        NewText::Trimmed(new) if kept.starts_with(new.as_str()) => new,
        NewText::Trimmed(_) | NewText::Whole => kept.to_owned(),
    }
}

/// Retire les `[image: nom]` que Gmail écrit dans la version texte à la place d'une image, quand le fichier de ce nom est
/// montré sous le message : une marque par fichier. Une image sans fichier garde sa marque, seul signe qu'elle existe.
#[must_use]
pub fn without_image_marks<'a>(text: &str, files: impl Iterator<Item = &'a str>) -> String {
    files.fold(text.to_owned(), |text, name| text.replacen(&format!("[image: {name}]"), "", 1))
}

/// Aperçu d'une ligne : une marque `[image: nom]` y devient le nom du fichier (P1-T23). Une marque coupée par la fin de
/// l'aperçu perd seulement son début.
#[must_use]
pub fn name_images(text: &str) -> String {
    let mut parts = text.split("[image: ");
    let mut named = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        named.push_str(&part.replacen(']', "", 1));
    }
    named
}

/// Début du corps écrit par la personne elle-même, sans la citation ni la signature de fin ; vide s'il n'en reste
/// rien (un email qui ne fait que citer). Sert à ce qui ne doit lire que ses mots, comme la détection de langue.
#[must_use]
pub fn own_text(mut body: &str) -> &str {
    let mut lines = Vec::new();
    let mut start = 0;
    for raw in body.split_inclusive('\n') {
        lines.push((start, raw.trim_end_matches(['\n', '\r'])));
        start += raw.len();
    }
    // Une citation sans marque va jusqu'au bout du corps : les lignes `>` et les textes qu'elle contient sont à elle.
    if let Some(end) = (0..lines.len()).find(|&i| quote_starts(&lines, i) == Some(Quote::Unmarked)) {
        let cut = lines.get(end).map_or(body.len(), |(start, _)| *start);
        body = body.get(..cut).unwrap_or(body);
        lines.truncate(end);
    }
    // Une ligne citée suivie d'un texte de la personne (réponse sous la citation, ou entre ses lignes) n'est pas une fin :
    // la coupure se cherche après elle.
    let own = lines.get(..drop_signature(&lines, lines.len())).unwrap_or_default();
    let from = own.iter().rposition(|(_, line)| quoted(line)).unwrap_or(0);
    let end = (from..lines.len()).find(|&i| quote_starts(&lines, i).is_some()).unwrap_or(lines.len());
    let end = drop_signature(&lines, end);
    let cut = lines.get(end).map_or(body.len(), |(start, _)| *start);
    body.get(..cut).unwrap_or(body).trim_end()
}

/// Recule `end` au-dessus de la citation et de la signature de fin.
fn drop_signature(lines: &[(usize, &str)], end: usize) -> usize {
    let mut end = drop_trailing_quote(lines, end);
    if let Some(last) = end.checked_sub(1)
        && lines.get(last).is_some_and(|(_, line)| mobile_signature(line))
    {
        end = drop_trailing_quote(lines, last);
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

/// « Envoyé de mon iPhone », rien d'autre sur la ligne. « Envoyé de mon téléphone hier, sans réponse. » est une phrase de
/// la personne : un seul mot inconnu suffit pour la montrer.
fn mobile_signature(line: &str) -> bool {
    let line = normalize(line).to_lowercase();
    let line = line.trim_end_matches('.');
    let Some(rest) = MOBILE_SIGNATURES.iter().find_map(|s| line.strip_prefix(s)) else { return false };
    let model = |word: &str| {
        word.chars().count() <= limits::DEVICE_MODEL_MAX_CHARS
            && word.chars().all(char::is_alphanumeric)
            && word.chars().any(char::is_numeric)
    };
    line.chars().count() <= limits::MOBILE_SIGNATURE_MAX_CHARS
        && (!line.starts_with("von meinem ") || line.ends_with("gesendet"))
        && rest.split_whitespace().any(|word| DEVICES.contains(&word))
        && rest.split_whitespace().all(|word| DEVICES.contains(&word) || DEVICE_DETAILS.contains(&word) || model(word))
}

/// Ligne citée, même si une marque de direction (messageries en arabe) précède le `>`.
pub(crate) fn quoted(line: &str) -> bool {
    line.trim_start_matches(|c: char| c.is_whitespace() || bidi_mark(c)).starts_with('>')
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

/// Ce qui suit un en-tête de citation : des lignes `>` (`Marked`, elle finit avec elles) ou un texte sans marque
/// (`Unmarked`, rien ne dit où elle finit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quote {
    Marked,
    Unmarked,
}

/// Genre de la citation dont le texte commence à la ligne `at` (lignes vides passées).
fn quote_at(lines: &[(usize, &str)], at: usize) -> Quote {
    let first = lines.iter().skip(at).map(|(_, l)| l).find(|l| !l.trim().is_empty());
    if first.is_some_and(|l| quoted(l)) { Quote::Marked } else { Quote::Unmarked }
}

/// Première ligne après le bloc d'en-têtes d'Outlook (`De :`, `Envoyé :`, `À :`, `Objet :`) qui commence en `at`.
fn after_outlook_block(lines: &[(usize, &str)], at: usize) -> usize {
    let block = lines.iter().skip(at).take(limits::QUOTE_OUTLOOK_BLOCK_MAX_LINES);
    at + block.take_while(|(_, l)| l.contains(':') && !quoted(l)).count()
}

/// Genre de la citation qui commence à la ligne `i`, s'il en commence une.
fn quote_starts(lines: &[(usize, &str)], i: usize) -> Option<Quote> {
    let (_, raw) = lines.get(i)?;
    if raw.len() > limits::QUOTE_HEADER_MAX_CHARS * 4 {
        return None;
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
    let announced = |text: &str, after: usize| {
        let address = text.split_once('<').and_then(|(_, rest)| rest.split_once('>'));
        let quote = quote_at(lines, after);
        (quote == Quote::Marked || address.is_some_and(|(address, _)| address.contains('@'))).then_some(quote)
    };
    if header(&line) {
        announced(&line, i + 1)
    } else if wrapped {
        announced(&joined, i + 2)
    } else if outlook || original {
        // « Message d'origine » est souvent suivi du même bloc d'en-têtes.
        Some(quote_at(lines, after_outlook_block(lines, i + 1)))
    } else {
        None
    }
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
        .filter(|c| !bidi_mark(*c))
        .map(|c| if matches!(c, '\u{A0}' | '\u{202F}') { ' ' } else { c })
        .collect();
    line.trim().replace(" :", ":")
}

fn bidi_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}
