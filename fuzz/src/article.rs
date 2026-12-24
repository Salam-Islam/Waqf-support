//! Propriété du rendu d'un article (P2-T3b) : seules les balises, les attributs et les adresses permis sortent. Comme dans
//! `lib.rs`, les attentes sont réécrites ici, sans reprendre les listes ni les fonctions du code contrôlé. Un fichier à
//! part : `lib.rs` est aussi compilé par `mail`, qui ne connaît pas `kb`. Deux appelants : la cible `article_html` et
//! `crates/kb/tests/fuzz_corpus.rs`.

use std::collections::HashSet;

use domain::article::ArticleBody;
use domain::locale::Locale;
use kb::article_html::{clean, render};

/// Octets quelconques lus comme le Markdown d'un article, rendu en français puis en arabe.
pub fn article_html(data: &[u8]) {
    let Ok(body) = ArticleBody::parse(&String::from_utf8_lossy(data)) else { return };
    for (lang, dir) in [("fr", "ltr"), ("ar", "rtl")] {
        let Ok(locale) = Locale::parse(lang) else { return };
        let Ok(rendered) = render(&body, locale) else { continue };
        let page = rendered.html.as_str();
        inert(page, body.as_str(), lang, dir);
        assert_eq!(clean(page).as_deref(), Ok(page), "un second nettoyage change la page");
    }
}

/// Lit la page balise par balise. Une seule écriture est admise, `<nom attribut="valeur">` ou `</nom>`, bien emboîtée :
/// un navigateur ne peut donc pas la comprendre autrement que ce lecteur. `source` : le Markdown d'où elle vient.
pub fn inert(page: &str, source: &str, lang: &str, dir: &str) {
    assert!(page.len() <= 256 * 1024, "page de {} octets", page.len());
    let forced = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') || c == '\0';
    assert!(!page.contains(forced), "contrôle de direction ou octet nul : {page:?}");
    let root = format!("<div lang=\"{lang}\" dir=\"{dir}\">");
    assert!(page.starts_with(&root) && page.ends_with("</div>"), "boîte absente : {page:?}");
    let mut open: Vec<&str> = Vec::new();
    let mut ids = HashSet::new();
    let mut images = HashSet::new();
    let mut boxes = 0;
    let mut pieces = page.split('<');
    assert_eq!(pieces.next(), Some(""), "texte avant la boîte : {page:?}");
    for piece in pieces {
        let (closing, piece) = piece.strip_prefix('/').map_or((false, piece), |p| (true, p));
        let end = piece.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(piece.len());
        let (name, mut tail) = piece.split_at(end);
        let permitted: Option<&[&str]> = match name {
            "a" => Some(&["href", "rel", "dir", "class"]),
            "div" => Some(&["lang", "dir"]),
            "h2" | "h3" | "h4" | "h5" | "h6" => Some(&["id"]),
            "img" => Some(&["src", "alt", "loading"]),
            "ol" => Some(&["start"]),
            "span" => Some(&["dir", "class"]),
            "code" | "pre" => Some(&["dir"]),
            "blockquote" | "br" | "em" | "hr" | "li" | "p" | "strong" | "ul" => Some(&[]),
            _ => None,
        };
        assert!(permitted.is_some(), "balise « {name} » dans {page:?}");
        let permitted = permitted.unwrap_or_default();
        let mut attributes: Vec<(&str, String)> = Vec::new();
        while let Some(attribute) = tail.strip_prefix(' ') {
            assert!(!closing, "attribut sur une balise fermante dans {page:?}");
            let (key, value) = attribute.split_once("=\"").unwrap_or((attribute, ""));
            let (value, after) = value.split_once('"').unwrap_or((value, ""));
            assert!(permitted.contains(&key), "attribut « {key} » de <{name}> dans {page:?}");
            assert!(attributes.iter().all(|(seen, _)| *seen != key), "attribut « {key} » répété dans {page:?}");
            attributes.push((key, decoded(value)));
            tail = after;
        }
        assert!(tail.starts_with('>'), "balise « {name} » mal finie dans {page:?}");
        let text = tail.get(1..).unwrap_or_default();
        assert!(!text.contains('>'), "« > » nu dans {page:?}");
        if closing {
            assert_eq!(open.pop(), Some(name), "</{name}> mal placée dans {page:?}");
            continue;
        }
        let value = |key: &str| attributes.iter().find(|(seen, _)| *seen == key).map(|(_, v)| v.as_str());
        assert!(value("dir").is_none_or(|d| d == "ltr" || (name == "div" && d == dir)), "sens dans {page:?}");
        match name {
            "a" => {
                assert!(!open.contains(&"a"), "lien dans un lien : {page:?}");
                assert_eq!(value("rel"), Some("noopener noreferrer"), "lien sans protection : {page:?}");
                assert!(value("href").is_some(), "lien sans adresse : {page:?}");
                let href = value("href").unwrap_or_default();
                match value("class") {
                    None => assert!(link_allowed(href), "adresse « {href} » dans {page:?}"),
                    class => assert!(class == Some("video") && youtube(href), "vidéo « {href} » dans {page:?}"),
                }
            }
            "div" => {
                boxes += 1;
                assert_eq!(value("lang"), Some(lang), "langue dans {page:?}");
            }
            "h2" | "h3" | "h4" | "h5" | "h6" => {
                let id = value("id").unwrap_or_default();
                assert!(id.strip_prefix("s-").is_some_and(word), "ancre « {id} » dans {page:?}");
                assert!(ids.insert(id.to_owned()), "ancre « {id} » répétée dans {page:?}");
            }
            "img" => {
                let src = value("src").unwrap_or_default();
                assert!(uploaded(src) && source.contains(src), "image « {src} » dans {page:?}");
                assert_eq!(value("loading"), Some("lazy"), "image dans {page:?}");
                assert!(value("alt").is_some_and(|alt| alt.contains(char::is_alphanumeric)), "image muette : {page:?}");
                images.insert(src.to_owned());
            }
            "ol" => assert!(value("start").is_none_or(digits), "numéro de départ dans {page:?}"),
            "span" => assert!(value("class").is_none_or(|c| c == "video-start"), "classe dans {page:?}"),
            _ => {}
        }
        if !matches!(name, "br" | "hr" | "img") {
            open.push(name);
        }
    }
    assert!(open.is_empty(), "jamais fermées : {open:?} dans {page:?}");
    assert_eq!(boxes, 1, "une seule boîte : {page:?}");
    assert!(images.len() <= 20, "{} images", images.len());
}

/// Les seules entités que le nettoyeur écrit.
fn decoded(value: &str) -> String {
    let value = value.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", "\u{A0}");
    value.replace("&amp;", "&")
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn word(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '-')
}

/// `https://` vers un hôte écrit en clair (ni identifiant, ni caractère caché), `mailto:` vers une seule adresse sans rien
/// d'autre, un chemin du site ou une ancre. Aucun autre protocole, aucune adresse `//ailleurs`.
fn link_allowed(href: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "\"<>\\".contains(c);
    if href.contains(odd) {
        return false;
    }
    // `'` et `` ` `` sont admis dans une adresse email (o'brien), pas dans une adresse web ni un chemin.
    if !href.starts_with("mailto:") && href.contains(['\'', '`']) {
        return false;
    }
    if let Some(rest) = href.strip_prefix("https://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let (host, port) = authority.split_once(':').unwrap_or((authority, "443"));
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
        let hidden = |c: char| matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}');
        return host.starts_with(|c: char| c.is_ascii_alphanumeric())
            && host.chars().all(plain)
            && digits(port)
            && !rest.contains(hidden);
    }
    if let Some(address) = href.strip_prefix("mailto:") {
        let parts: Vec<&str> = address.split('@').collect();
        return address.is_ascii()
            && !address.contains(['?', '&', '%'])
            && matches!(parts.as_slice(), [l, d] if !l.is_empty() && !d.is_empty());
    }
    if let Some(anchor) = href.strip_prefix('#') {
        return word(anchor);
    }
    href.starts_with('/') && !href.starts_with("//") && href.is_ascii()
}

/// L'unique écriture d'une vidéo : identifiant de 11 caractères, minutage d'un jour au plus, rien d'autre.
fn youtube(href: &str) -> bool {
    let Some(rest) = href.strip_prefix("https://www.youtube.com/watch?v=") else { return false };
    let (id, start) = rest.split_once("&t=").map_or((rest, None), |(id, t)| (id, Some(t)));
    let timed = |t: &str| {
        let seconds = t.strip_suffix('s').filter(|s| digits(s)).and_then(|s| s.parse::<u32>().ok());
        seconds.is_some_and(|s| (1..=86_400).contains(&s))
    };
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && start.is_none_or(timed)
}

/// `/media/` suivi d'un UUID en minuscules, et rien d'autre.
fn uploaded(src: &str) -> bool {
    let Some(id) = src.strip_prefix("/media/") else { return false };
    let groups: Vec<&str> = id.split('-').collect();
    let hex = |g: &&str| g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12]) && groups.iter().all(hex)
}
