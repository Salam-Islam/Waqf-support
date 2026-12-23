//! Propriétés vérifiées par le fuzzing (P2-T3), une fonction par cible. Elles prennent des octets quelconques et
//! échouent (`assert!`) si une promesse du code n'est pas tenue. Deux appelants : les cibles `cargo-fuzz`
//! (`fuzz_targets/`, Rust nightly) et le test ordinaire `crates/mail/tests/fuzz_corpus.rs` (Rust stable, à chaque PR).
//!
//! Les attentes sont réécrites ici, sans reprendre les listes ni les fonctions du code contrôlé : une erreur dans une
//! de ces listes doit se voir.

use domain::auth::{AuthResults, AuthservId};
use domain::ids::ConversationId;
use domain::limits;
use domain::parsed::{IdempotenceKey, KeyAuth, ParseOutcome, ParsedEmail, SuspicionReason};
use domain::reply_token::{
    REPLY_TAG_CHARS, RecipientToken, ReplySigner, format_reply_tag, parse_reply_tag, recipients_token,
};
use domain::search::{Query, SearchText, normalize};
use mail::html::{Sanitized, sanitize};
use mail::html_text;
use mail::parse::{attachment_files, message_id_of_headers, parse, sender_hint};
use mail::reply::ReplyKey;

const OUR_SERVER: &str = "mx.example.org";
const OUR_DOMAIN: &str = "example.org";
const REPLY_DOMAIN: &str = "reply.example.org";

// ---------------------------------------------------------------------------------------------------------------------
// Email

/// Analyse d'un email : tout est borné, aucun octet NUL, les lectures séparées (fichiers, expéditeur, identifiant)
/// disent la même chose que l'analyse complète, et rien n'est tenu pour authentifié sans en-tête de notre serveur.
pub fn email(raw: &[u8]) {
    let Ok(server) = AuthservId::parse(OUR_SERVER) else { return };
    let files = attachment_files(raw);
    assert!(files.len() <= limits::MAX_MIME_PARTS, "{} fichiers", files.len());
    // Un octet d'un ancien jeu de caractères devient au plus quatre octets d'UTF-8 : rien n'est multiplié.
    let content: usize = files.iter().map(|f| f.content.len()).sum();
    assert!(content <= raw.len() * 4, "{content} octets de fichiers tirés de {}", raw.len());
    for file in &files {
        let name = file.name.as_str();
        assert!(!name.is_empty() && name.len() <= limits::ATTACHMENT_NAME_MAX_BYTES + 1, "nom de fichier : {name:?}");
        assert!(!name.contains(['/', '\\', '<', '>', '"', ':']) && !name.starts_with('.'), "nom de fichier : {name:?}");
        assert!(!name.chars().any(|c| c.is_control() || is_direction_control(c)), "nom de fichier : {name:?}");
    }
    let ParseOutcome::Parsed(email) = parse(raw, Some(&server), &[OUR_DOMAIN.to_owned()]) else {
        assert!(files.is_empty(), "un email refusé ne donne aucun fichier");
        return;
    };
    bounded_email(&email);
    let seen: Vec<(&str, usize)> = files.iter().map(|f| (f.declared_mime.as_str(), f.content.len())).collect();
    let listed: Vec<(&str, usize)> =
        email.attachments.iter().map(|a| (a.declared_mime.as_str(), a.size_bytes)).collect();
    assert_eq!(seen, listed, "les fichiers rangés ne sont pas ceux que l'analyse annonce");
    assert_eq!(sender_hint(raw), email.from.raw, "expéditeur lu dans les seuls en-têtes");
    assert_eq!(message_id_of_headers(raw), email.message_id, "Message-ID lu dans les seuls en-têtes");
    trust(raw, &email);
}

fn bounded_email(email: &ParsedEmail) {
    let within = |text: &str, max: usize, what: &str| {
        assert!(text.chars().count() <= max, "{what} : plus de {max} caractères");
        assert!(!text.contains('\0'), "{what} : octet NUL, refusé par PostgreSQL");
    };
    let within_all = |all: &[String], count: usize, what: &str, max: usize| {
        assert!(all.len() <= count, "{what} : plus de {count}");
        all.iter().for_each(|one| within(one, max, what));
    };
    // Valeurs d'en-têtes brutes : la borne, plus le caractère qui signale un dépassement.
    let header = limits::AUTH_RESULTS_MAX_HEADER_BYTES + 1;
    within(&email.subject, limits::PARSED_MAX_SUBJECT_CHARS, "sujet");
    within(email.text.as_deref().unwrap_or_default(), limits::PARSED_MAX_BODY_CHARS, "texte");
    within(email.html.as_deref().unwrap_or_default(), limits::EMAIL_HTML_MAX_KIB * 1024 + 1, "HTML");
    within(email.from.raw.as_deref().unwrap_or_default(), limits::PARSED_MAX_FIELD_CHARS, "expéditeur");
    within(email.from.display_name.as_deref().unwrap_or_default(), limits::PARSED_MAX_NAME_CHARS, "nom affiché");
    within_all(&email.recipients, limits::PARSED_MAX_RECIPIENTS, "destinataires", header);
    assert!(email.classification_headers.len() <= limits::PARSED_MAX_CLASSIFICATION_HEADERS, "en-têtes de tri");
    email.classification_headers.iter().for_each(|(_, value)| within(value, header, "en-tête de tri"));
    assert!(email.attachments.len() <= limits::MAX_MIME_PARTS, "pièces jointes");
    for file in &email.attachments {
        within(file.name.as_deref().unwrap_or_default(), limits::PARSED_MAX_NAME_CHARS, "nom de pièce jointe");
        within(&file.declared_mime, limits::PARSED_MAX_NAME_CHARS, "type annoncé");
    }
    if let Some(dsn) = &email.dsn {
        let count = dsn.failed.len() + dsn.delayed.len();
        assert!(count <= limits::PARSED_MAX_RECIPIENTS, "rapport : {count} destinataires");
        within_all(&dsn.failed, count, "échecs", limits::PARSED_MAX_FIELD_CHARS);
        within_all(&dsn.delayed, count, "retards", limits::PARSED_MAX_FIELD_CHARS);
    }
    assert!(email.references.len() <= limits::PARSED_MAX_REFERENCES, "références");
    assert!(email.in_reply_to.len() <= limits::PARSED_MAX_REFERENCES, "réponses à");
    let original = email.dsn.as_ref().and_then(|d| d.original_message_id.as_ref());
    for id in email.references.iter().chain(&email.in_reply_to).chain(&email.message_id).chain(original) {
        assert!((1..=limits::PARSED_MAX_MESSAGE_ID_BYTES).contains(&id.len()), "Message-ID : {} octets", id.len());
        assert!(!id.contains(['<', '>', '\0']) && !id.contains(char::is_whitespace), "Message-ID : {id:?}");
    }
}

/// F-MAIL-IN-7 : sans `Authentication-Results` de notre serveur, rien n'est authentifié, et un email qui se dit de chez
/// nous est suspect.
fn trust(raw: &[u8], email: &ParsedEmail) {
    let key_auth = match &email.key {
        IdempotenceKey::MessageId { id, auth, .. } => {
            assert_eq!(Some(id), email.message_id.as_ref(), "clé d'idempotence d'un autre Message-ID");
            Some(*auth)
        }
        IdempotenceKey::Raw => {
            assert_eq!(email.message_id, None, "Message-ID lu, mais clé tirée du brut");
            None
        }
    };
    let named = String::from_utf8_lossy(raw).to_ascii_lowercase().contains("authentication-results");
    if !named {
        assert_eq!(email.auth, AuthResults::Unknown, "authentifié sans en-tête");
        assert_ne!(key_auth, Some(KeyAuth::DmarcAligned), "clé authentifiée sans en-tête");
        if email.from.domain().as_deref() == Some(OUR_DOMAIN) {
            assert!(email.suspicion.contains(&SuspicionReason::DmarcNotPass), "usurpation de notre domaine non vue");
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Nettoyeur HTML

const TAGS: &str = " a abbr b blockquote br caption center cite code col colgroup dd del div dl dt em font h1 h2 h3 h4 h5 \
                    h6 hr i img ins kbd li ol p pre q s small span strong sub sup table tbody td tfoot th thead tr u ul ";
const ATTRIBUTES: &str = " align alt bgcolor border cellpadding cellspacing color colspan dir face height href lang rel rowspan \
                          size style target title valign width ";
const STYLES: &str = " background-color border border-left color direction font-family font-size font-style font-weight \
                      line-height margin max-width padding text-align text-decoration width ";

fn listed(list: &str, word: &str) -> bool {
    !word.is_empty() && list.split_ascii_whitespace().any(|w| w == word)
}

/// Nettoyage du HTML : la sortie ne contient que des balises, attributs, styles et adresses permis, tient sous la limite,
/// et la nettoyer de nouveau ne la change pas. Le texte qu'on en tire est borné.
pub fn html(data: &[u8]) {
    let received = String::from_utf8_lossy(data);
    let refused = html_text::text_of_refused(&received);
    assert!(refused.chars().count() <= limits::PARSED_MAX_BODY_CHARS && !refused.contains('\0'), "texte de secours");
    let Sanitized::Clean { html: clean, .. } = sanitize(&received) else { return };
    let out = clean.as_str();
    assert!(out.len() <= limits::EMAIL_HTML_MAX_KIB * 1024, "sortie de {} octets", out.len());
    assert!(!out.chars().any(is_direction_control), "contrôle de direction gardé : {out:?}");
    inert(out);
    let stable = Sanitized::Clean { html: clean.clone(), remote_images: 0, inline_images: 0 };
    assert_eq!(sanitize(out), stable, "un second nettoyage change ou refuse la sortie");
    let text = html_text::text(&clean);
    assert!(text.chars().count() <= limits::PARSED_MAX_BODY_CHARS && !text.contains('\0'), "texte tiré du HTML");
}

/// Lit la sortie balise par balise. Une seule écriture est admise, `<nom attribut="valeur">` ou `</nom>` : un navigateur
/// ne peut donc pas la comprendre autrement que ce lecteur.
pub fn inert(out: &str) {
    let mut rest = out;
    while let Some((_, tag)) = rest.split_once('<') {
        let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |t| (true, t));
        let end = tag.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(tag.len());
        let (name, mut tail) = tag.split_at(end);
        assert!(listed(TAGS, name), "balise « {name} » dans {out:?}");
        let mut target = None;
        let mut rel = None;
        while let Some(attribute) = tail.strip_prefix(' ') {
            assert!(!closing, "attribut sur une balise fermante dans {out:?}");
            let (key, value) = attribute.split_once("=\"").unwrap_or((attribute, ""));
            let (value, after) = value.split_once('"').unwrap_or((value, ""));
            assert!(listed(ATTRIBUTES, key), "attribut « {key} » dans {out:?}");
            attribute_allowed(name, key, &decoded(value), out);
            match key {
                "target" => target = Some(value),
                "rel" => rel = Some(value),
                _ => {}
            }
            tail = after;
        }
        if name == "a" && !closing {
            assert_eq!((target, rel), (Some("_blank"), Some("noopener noreferrer")), "lien sans protection : {out:?}");
        }
        assert!(tail.starts_with('>'), "balise « {name} » mal finie dans {out:?}");
        rest = tail.get(1..).unwrap_or_default();
    }
}

fn attribute_allowed(tag: &str, key: &str, value: &str, out: &str) {
    match key {
        "href" => {
            // Un navigateur ignore les blancs et contrôles du début, et les tabulations et fins de ligne partout.
            let seen: String = value.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
            let seen = seen.trim_start_matches(|c: char| c <= ' ').to_ascii_lowercase();
            let allowed = ["http:", "https:", "mailto:"].iter().any(|s| seen.starts_with(s));
            assert!(tag == "a" && allowed, "adresse « {value} » dans {out:?}");
        }
        "title" => assert_ne!(tag, "a", "titre de lien, qui peut montrer une autre adresse : {out:?}"),
        "bgcolor" => {
            let colour = value.trim();
            let hex = |h: &str| matches!(h.len(), 3 | 6) && h.chars().all(|c| c.is_ascii_hexdigit());
            let named = !colour.is_empty() && colour.chars().all(|c| c.is_ascii_alphabetic());
            let allowed = colour.strip_prefix('#').map_or(named, hex);
            assert!(matches!(tag, "table" | "tr" | "td" | "th") && allowed, "couleur « {value} » dans {out:?}");
        }
        "style" => {
            for read in [value.to_ascii_lowercase(), unescaped(value).to_ascii_lowercase()] {
                assert!(!read.contains("url(") && !read.contains("expression("), "style « {value} » dans {out:?}");
            }
            for declaration in declarations(value) {
                let property = unescaped(declaration.split(':').next().unwrap_or_default());
                let property = property.trim().to_ascii_lowercase();
                assert!(property.is_empty() || listed(STYLES, &property), "style « {property} » dans {out:?}");
            }
        }
        _ => {}
    }
}

/// Lit les échappements CSS comme un navigateur (`\\72 ` ou `\\r` pour `r`). Une ponctuation échappée devient `\u{FFFD}` : elle
/// fait partie d'un nom, elle n'ouvre pas une fonction.
fn unescaped(css: &str) -> String {
    let mut out = String::new();
    let mut chars = css.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6
            && let Some(digit) = chars.next_if(char::is_ascii_hexdigit)
        {
            hex.push(digit);
        }
        let read = if hex.is_empty() {
            chars.next()
        } else {
            chars.next_if(|c| c.is_ascii_whitespace());
            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
        };
        out.push(read.filter(|c| c.is_alphanumeric() || *c == '-').unwrap_or('\u{FFFD}'));
    }
    out
}

/// Coupe un attribut `style` à ses `;`, sauf entre guillemets, entre parenthèses ou après une barre oblique inverse.
/// Comme dans un navigateur, une fin de ligne ferme une chaîne : ce qui la suit compte. Un commentaire hors d'une chaîne,
/// que le nettoyeur n'écrit jamais, est refusé.
fn declarations(style: &str) -> Vec<String> {
    let style = style.replace("\r\n", "\n").replace(['\r', '\u{C}'], "\n");
    let (mut all, mut one) = (Vec::new(), String::new());
    let (mut quote, mut depth, mut escaped) = (None, 0_usize, false);
    for c in style.chars() {
        let free = quote.is_none() && depth == 0 && !escaped;
        if c == ';' && free {
            all.push(std::mem::take(&mut one));
            continue;
        }
        assert!(!(quote.is_none() && c == '*' && one.ends_with('/')), "commentaire dans le style {style:?}");
        one.push(c);
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if quote == Some(c) || (quote.is_some() && c == '\n') {
            quote = None;
        } else if quote.is_none() {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    all.push(one);
    all
}

/// Les seules entités que le nettoyeur écrit.
fn decoded(value: &str) -> String {
    let value = value.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", "\u{A0}");
    value.replace("&amp;", "&")
}

fn is_direction_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

// ---------------------------------------------------------------------------------------------------------------------
// Normalisation arabe de la recherche

/// Forme de recherche (`domain::search::normalize`) : idempotente, jamais plus longue, sans voyelle brève, tatweel,
/// variante d'alif ni chiffre arabe, et la même que le texte soit vocalisé ou non.
pub fn search(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let out = normalize(&text);
    assert_eq!(normalize(&out), out, "normaliser deux fois change le résultat de {text:?}");
    assert!(out.chars().count() <= text.chars().count(), "plus long que {text:?} : {out:?}");
    let left = out.chars().find(|c| matches!(c, '\u{064B}'..='\u{0652}' | 'ـ' | '\u{0670}' | 'أ' | 'إ' | 'آ' | 'ٱ' | 'ى' | 'ة' | '٠'..='٩' | '۰'..='۹' | 'A'..='Z'));
    assert_eq!(left, None, "caractère laissé dans {out:?}");
    assert!(!out.contains("  ") && !out.contains(['\n', '\t', '\r', '\u{A0}']), "blancs non réduits : {out:?}");
    // Une voyelle brève et un tatweel après chaque lettre ne changent rien à ce qu'on trouve.
    let vowelled: String = text.chars().flat_map(|c| [c, '\u{064E}', 'ـ']).collect();
    assert_eq!(normalize(&vowelled), out, "le texte vocalisé ne se cherche pas comme {text:?}");
    // Par le champ de recherche : borné, et déjà sous sa forme normale.
    let Ok(Some(typed)) = SearchText::parse(&text) else { return };
    assert!(typed.as_str().chars().count() <= limits::SEARCH_TEXT_MAX_CHARS, "mots cherchés trop longs");
    if let Ok(query) = Query::parse(&typed)
        && let Some(words) = query.words()
    {
        assert!(!words.trim().is_empty(), "recherche de rien pour {text:?}");
        assert!(words.chars().count() <= limits::SEARCH_TEXT_MAX_CHARS, "mots normalisés trop longs");
        assert_eq!(normalize(words), words, "mots cherchés non normalisés");
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Jeton de réponse

/// Jeton de réponse signé. Entrée : 32 octets de clé, 16 de conversation, 2 d'altération, puis des adresses, une par
/// ligne, où `{tag}`, `{old}`, `{two}` et `{bad}` deviennent un jeton valide, un jeton de la clé précédente, celui d'une
/// autre conversation et un jeton d'une clé étrangère. Aller-retour exact ; toute altération est refusée ; ce qui est
/// accepté est toujours un jeton que nous avons signé.
pub fn reply_token(data: &[u8]) {
    let Some((key, rest)) = data.split_first_chunk::<32>() else { return };
    let Some((id, rest)) = rest.split_first_chunk::<16>() else { return };
    let Some(([at, swap], lines)) = rest.split_first_chunk::<2>() else { return };
    let id = u128::from_be_bytes(*id);
    let mask = |by: u8| key.map(|b| b ^ by);
    let keys = (signer(key), signer(&mask(1)), signer(&mask(2)));
    assert!(keys.0.is_some(), "clé de 32 octets refusée");
    let (Some(current), Some(previous), Some(foreign)) = keys else { return };
    let (Some(one), Some(two)) = (conversation(id), conversation(id ^ 1)) else { return };
    let ours: [&dyn ReplySigner; 2] = [&current, &previous];

    let tag = format_reply_tag(&one, &current);
    assert_eq!(tag.len(), REPLY_TAG_CHARS, "{tag}");
    assert_eq!(parse_reply_tag(&tag, &ours), Some(one), "aller-retour");
    assert_eq!(parse_reply_tag(&tag.to_ascii_uppercase(), &ours), Some(one), "un relais a changé la casse");
    assert_eq!(parse_reply_tag(&tag, &[&foreign]), None, "accepté avec une autre clé");
    assert_eq!(parse_reply_tag(&tag, &[]), None, "accepté sans clé");
    // Un caractère changé, n'importe où : refusé (la casse ne compte pas).
    let mut altered = tag.clone().into_bytes();
    if let Some(byte) = altered.get_mut(usize::from(*at) % REPLY_TAG_CHARS) {
        *byte = *swap;
    }
    let altered = String::from_utf8_lossy(&altered).into_owned();
    if !altered.eq_ignore_ascii_case(&tag) {
        assert_eq!(parse_reply_tag(&altered, &ours), None, "altéré en {altered:?}, accepté");
    }

    let address = |tag: &str| [format!("support+{tag}@{REPLY_DOMAIN}")];
    assert_eq!(
        recipients_token(&address(&tag), REPLY_DOMAIN, &ours),
        RecipientToken::Valid(one),
        "notre adresse refusée"
    );

    let (old, other, bad) =
        (format_reply_tag(&one, &previous), format_reply_tag(&two, &current), format_reply_tag(&one, &foreign));
    let text = String::from_utf8_lossy(lines);
    let addresses: Vec<String> = text
        .split('\n')
        .map(|l| l.replace("{tag}", &tag).replace("{old}", &old).replace("{two}", &other).replace("{bad}", &bad))
        .collect();
    recipients(&addresses, &ours, [(one, [&tag, &old]), (two, [&other, &other])]);
}

fn recipients(addresses: &[String], ours: &[&dyn ReplySigner], signed: [(ConversationId, [&String; 2]); 2]) {
    let read = addresses.get(..limits::REPLY_TOKEN_MAX_ADDRESSES).unwrap_or(addresses);
    // Une conversation est nommée si une adresse lue porte, mot pour mot, un jeton que nous avons signé pour elle.
    let named = |id: ConversationId| {
        read.iter().map(|a| a.to_ascii_lowercase()).any(|a| {
            signed.iter().filter(|(one, _)| *one == id).flat_map(|(_, tags)| tags).any(|t| a.contains(t.as_str()))
        })
    };
    // Chaque adresse lue seule, puis toutes ensemble : la seconde lecture se déduit de la première.
    let alone: Vec<RecipientToken> =
        read.iter().map(|a| recipients_token(std::slice::from_ref(a), REPLY_DOMAIN, ours)).collect();
    let mut valid = Vec::new();
    for (address, token) in read.iter().zip(&alone) {
        if let RecipientToken::Valid(id) = token {
            assert!(named(*id), "jeton jamais signé accepté dans {address:?}");
            if !valid.contains(id) {
                valid.push(*id);
            }
        }
    }
    let expected = match valid.as_slice() {
        [] if alone.contains(&RecipientToken::Invalid) => RecipientToken::Invalid,
        [] => RecipientToken::Absent,
        [id] => RecipientToken::Valid(*id),
        _ => RecipientToken::Conflict,
    };
    assert_eq!(recipients_token(addresses, REPLY_DOMAIN, ours), expected, "destinataires : {addresses:?}");
}

fn signer(key: &[u8; 32]) -> Option<ReplyKey> {
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    ReplyKey::from_hex(hex.as_bytes(), "reply_key").ok()
}

fn conversation(id: u128) -> Option<ConversationId> {
    let hex = format!("{id:032x}");
    let part = |from: usize, to: usize| hex.get(from..to).unwrap_or_default();
    let text = format!("{}-{}-{}-{}-{}", part(0, 8), part(8, 12), part(12, 16), part(16, 20), part(20, 32));
    ConversationId::parse(&text).ok()
}
