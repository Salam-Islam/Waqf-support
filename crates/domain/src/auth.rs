//! Authentification d'un email entrant (P1-T3a, ADR 0015, EMAIL §2 étape 4). Le serveur de la boîte a déjà vérifié SPF,
//! DKIM, DMARC et ARC à la réception et l'a écrit dans l'en-tête `Authentication-Results` (RFC 8601), précédé de son
//! identifiant (authserv-id). Seul compte le **premier** de ces en-têtes, en partant du haut, qui porte l'identifiant
//! réglé pour la boîte : un expéditeur peut écrire lui-même autant d'`Authentication-Results` qu'il veut, plus bas.
//! Sans cet en-tête, ou s'il est illisible ou hors bornes : `Unknown`, traité comme non vérifié.

use unicode_normalization::UnicodeNormalization;

use crate::limits;

/// Identifiant du serveur de confiance d'une boîte (réglage `mailboxes.authserv_id`) : nom d'hôte, en minuscules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthservId(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("authserv-id invalide : 1 à 255 caractères parmi A-Z, a-z, 0-9, « . » et « - »")]
pub struct AuthservIdError;

impl AuthservId {
    pub fn parse(input: &str) -> Result<Self, AuthservIdError> {
        let valid = (1..=255).contains(&input.len())
            && input.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        if valid { Ok(Self(input.to_ascii_lowercase())) } else { Err(AuthservIdError) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Résultat d'une méthode (RFC 8601 §2.7). `Unrecognized` : valeur hors norme (ex. `bestguesspass`), jamais un succès.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthVerdict {
    Pass,
    Fail,
    SoftFail,
    Neutral,
    None,
    TempError,
    PermError,
    Policy,
    Unrecognized,
}

impl AuthVerdict {
    fn parse(word: &str) -> Self {
        match word.to_ascii_lowercase().as_str() {
            "pass" => Self::Pass,
            "fail" | "hardfail" => Self::Fail,
            "softfail" => Self::SoftFail,
            "neutral" => Self::Neutral,
            "none" => Self::None,
            "temperror" => Self::TempError,
            "permerror" => Self::PermError,
            "policy" => Self::Policy,
            _ => Self::Unrecognized,
        }
    }
}

/// Ce que le serveur de confiance a vérifié. Une méthode absente vaut `None` (Rust) : non vérifiée.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verified {
    pub spf: Option<AuthVerdict>,
    /// `Pass` si une signature DKIM au moins passe, sinon le premier résultat DKIM.
    pub dkim: Option<AuthVerdict>,
    pub dmarc: Option<AuthVerdict>,
    pub arc: Option<AuthVerdict>,
    /// Domaine évalué par DMARC (`header.from`), en minuscules.
    pub dmarc_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthResults {
    /// Aucun en-tête de confiance lisible : rien n'est vérifié.
    Unknown,
    Trusted(Verified),
}

/// `headers` : valeurs des en-têtes `Authentication-Results`, du haut vers le bas de l'email.
pub fn parse_trusted(headers: &[&str], trusted: &AuthservId) -> AuthResults {
    for value in headers.iter().take(limits::AUTH_RESULTS_MAX_HEADERS) {
        // Un en-tête illisible avant le nôtre pourrait être le nôtre, abîmé : on ne descend pas plus bas.
        let Some(segments) = segments(value) else { return AuthResults::Unknown };
        let mut segments = segments.into_iter();
        let Some(id) = segments.next().and_then(|first| authserv_id(&first)) else { return AuthResults::Unknown };
        if id == trusted.as_str() {
            return verified(segments.collect()).map_or(AuthResults::Unknown, AuthResults::Trusted);
        }
    }
    AuthResults::Unknown
}

/// Un email qui se réclame d'un domaine protégé (celui d'une boîte, sous-domaines compris) sans DMARC `pass` du
/// serveur de confiance pour ce domaine exact est suspect (F-MAIL-IN-7, décision D5 de P1-T3) : aucun envoi automatique.
pub fn suspicious(results: &AuthResults, from_domain: Option<&str>, protected: &[String]) -> bool {
    let Some(from) = from_domain.map(str::to_ascii_lowercase) else { return false };
    is_protected(&from, protected) && !dmarc_aligned(results, Some(&from))
}

/// DMARC `pass` du serveur de confiance pour le domaine exact du `From` affiché : un `pass` évalué pour un autre
/// domaine ne prouve rien.
pub fn dmarc_aligned(results: &AuthResults, from_domain: Option<&str>) -> bool {
    let Some(from) = from_domain.map(str::to_ascii_lowercase) else { return false };
    matches!(results, AuthResults::Trusted(v)
        if v.dmarc == Some(AuthVerdict::Pass) && v.dmarc_from.as_deref() == Some(from.as_str()))
}

/// Domaine protégé, sous-domaines compris (`from` en minuscules).
fn is_protected(from: &str, protected: &[String]) -> bool {
    protected.iter().any(|p| {
        let p = p.to_ascii_lowercase();
        from == p || from.strip_suffix(p.as_str()).is_some_and(|head| head.ends_with('.'))
    })
}

/// Parties génériques placées juste sous un pays (`co.uk`, `com.tr`, `asso.fr`) : elles ne nomment personne.
const GENERIC_SECOND_LEVELS: [&str; 22] = [
    "ac", "asso", "co", "com", "edu", "gen", "go", "gob", "gouv", "gov", "ltd", "me", "mil", "ne", "net", "nic", "nom",
    "or", "org", "plc", "sch", "web",
];

/// La partie d'un domaine protégé qui le nomme : `exemple` pour `exemple.org`, `aide.exemple.org` et `exemple.co.uk`.
fn own_name(domain: &str) -> &str {
    let mut parts = domain.rsplit('.');
    let (top, second, third) = (parts.next().unwrap_or(domain), parts.next(), parts.next());
    let generic = |label: &str| top.len() == 2 && GENERIC_SECOND_LEVELS.iter().any(|g| label.eq_ignore_ascii_case(g));
    match (second, third) {
        (Some(second), Some(third)) if generic(second) => third,
        (Some(second), _) => second,
        (None, _) => top,
    }
}

/// Nom affiché qui imite un domaine protégé depuis un domaine extérieur (décision D6 de P1-T4) : le nom, ramené en
/// minuscules ASCII (accents ôtés, homoglyphes courants compris, espaces et ponctuation retirés), contient le nom d'un
/// domaine protégé (`example` pour `example.org`, 4 caractères au moins). D'autres homoglyphes, hors de la liste de
/// `skeleton`, passent : limite connue.
pub fn impersonates(display_name: Option<&str>, from_domain: Option<&str>, protected: &[String]) -> bool {
    let Some(name) = display_name else { return false };
    if from_domain.is_some_and(|from| is_protected(&from.to_ascii_lowercase(), protected)) {
        return false;
    }
    let name = skeleton(name);
    protected.iter().any(|p| {
        let label = skeleton(own_name(p));
        label.len() >= 4 && name.contains(&label)
    })
}

/// Minuscules ASCII seulement, après décomposition Unicode (NFKD : « é » donne « e » et un accent, ôté ensuite ; pleine chasse
/// et lettres mathématiques redeviennent des lettres simples) et repli des homoglyphes courants (chiffres, cyrillique, grec).
fn skeleton(text: &str) -> String {
    text.nfkd()
        // Avant la mise en minuscules : ces majuscules ne ressemblent pas à la même lettre que leur minuscule.
        .map(|c| match c {
            '\u{39c}' => 'm',
            '\u{39d}' => 'n',
            '\u{392}' | '\u{412}' => 'b',
            '\u{397}' | '\u{41d}' => 'h',
            '\u{396}' => 'z',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '0' | 'о' | 'ο' | 'ø' => 'o',
            '1' | '|' | 'ӏ' | 'ł' => 'l',
            '3' | 'е' | 'ε' => 'e',
            '5' | 'ѕ' => 's',
            'а' | 'α' | 'ɑ' => 'a',
            'р' | 'ρ' => 'p',
            'с' => 'c',
            'х' | 'χ' => 'x',
            'у' | 'υ' => 'y',
            'і' | 'ι' | 'ı' => 'i',
            'ј' => 'j',
            'к' | 'κ' => 'k',
            'м' => 'm',
            'т' | 'τ' => 't',
            'ԁ' | 'đ' => 'd',
            'ɡ' => 'g',
            'ν' => 'v',
            'ԛ' => 'q',
            'һ' => 'h',
            'ԝ' => 'w',
            _ => c,
        })
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// Commentaires retirés, puis découpage en `;` hors guillemets ; `None` si hors bornes ou mal formé.
fn segments(value: &str) -> Option<Vec<String>> {
    if value.len() > limits::AUTH_RESULTS_MAX_HEADER_BYTES {
        return None;
    }
    let text = strip_comments(value)?;
    let mut parts = vec![String::new()];
    let (mut quoted, mut escaped) = (false, false);
    for c in text.chars() {
        if c == ';' && !quoted {
            parts.push(String::new());
            continue;
        }
        if escaped {
            escaped = false;
        } else if c == '\\' && quoted {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        }
        parts.last_mut()?.push(c);
    }
    (parts.len() <= limits::AUTH_RESULTS_MAX_RESULTS + 1).then_some(parts)
}

/// Retire les commentaires `( … )`, imbriqués au plus `AUTH_RESULTS_MAX_COMMENT_DEPTH` fois, hors guillemets.
fn strip_comments(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let (mut depth, mut quoted, mut escaped) = (0_usize, false, false);
    for c in value.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                out.push(c);
            }
            continue;
        }
        match c {
            '\\' if quoted || depth > 0 => {
                escaped = true;
                if depth == 0 {
                    out.push(c);
                }
            }
            '"' if depth == 0 => {
                quoted = !quoted;
                out.push(c);
            }
            '(' if !quoted => {
                depth += 1;
                if depth > limits::AUTH_RESULTS_MAX_COMMENT_DEPTH {
                    return None;
                }
                out.push(' ');
            }
            ')' if !quoted => depth = depth.checked_sub(1)?,
            '\r' | '\n' | '\t' if depth == 0 => out.push(' '),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    (depth == 0 && !quoted && !escaped).then_some(out)
}

/// Mots séparés par des espaces hors guillemets ; les espaces autour d'un `=` ne séparent pas (`spf = pass`).
fn words(segment: &str) -> Vec<String> {
    let mut raw: Vec<String> = Vec::new();
    let (mut current, mut quoted, mut escaped) = (String::new(), false, false);
    for c in segment.chars() {
        if c == ' ' && !quoted {
            if !current.is_empty() {
                raw.push(std::mem::take(&mut current));
            }
            continue;
        }
        if escaped {
            escaped = false;
        } else if c == '\\' && quoted {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        }
        current.push(c);
    }
    if !current.is_empty() {
        raw.push(current);
    }
    let mut merged: Vec<String> = Vec::new();
    for word in raw {
        match merged.last_mut() {
            // `spf =` ou `=` seul : une clé sans valeur, jamais `header.b=AbC=` (base64 non cité).
            Some(last) if last.find('=') == Some(last.len().saturating_sub(1)) || word.starts_with('=') => {
                last.push_str(&word);
            }
            _ => merged.push(word),
        }
    }
    merged
}

/// Retire les guillemets d'une valeur et ses `\` d'échappement.
fn unquote(value: &str) -> String {
    let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else { return value.to_owned() };
    let mut out = String::with_capacity(inner.len());
    let mut escaped = false;
    for c in inner.chars() {
        if c == '\\' && !escaped {
            escaped = true;
        } else {
            escaped = false;
            out.push(c);
        }
    }
    out
}

/// Premier segment : l'authserv-id, éventuellement suivi d'une version (`mx.example.org 1`).
fn authserv_id(first: &str) -> Option<String> {
    let words = words(first);
    let mut words = words.iter();
    let id = unquote(words.next()?);
    let version_ok = words.next().is_none_or(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
    let valid = version_ok && words.next().is_none() && AuthservId::parse(&id).is_ok();
    valid.then(|| id.to_ascii_lowercase())
}

/// Résultats `méthode=résultat propriété=valeur…` ; `none` seul : rien n'a été vérifié.
fn verified(segments: Vec<String>) -> Option<Verified> {
    let mut found = Verified::default();
    for segment in segments {
        let words = words(&segment);
        let mut words = words.iter();
        let Some(first) = words.next() else { continue };
        if first.eq_ignore_ascii_case("none") {
            continue;
        }
        let (method, result) = first.split_once('=')?;
        let method = method.split('/').next().unwrap_or_default().to_ascii_lowercase();
        let verdict = AuthVerdict::parse(&unquote(result));
        let header_from = words.find_map(|w| {
            let (key, value) = w.split_once('=')?;
            key.eq_ignore_ascii_case("header.from").then(|| unquote(value).to_ascii_lowercase())
        });
        match method.as_str() {
            "spf" => found.spf = found.spf.or(Some(verdict)),
            "dkim" => {
                found.dkim = Some(match found.dkim {
                    Some(first) if verdict != AuthVerdict::Pass => first,
                    _ => verdict,
                });
            }
            "arc" => found.arc = found.arc.or(Some(verdict)),
            "dmarc" if found.dmarc.is_none() => {
                found.dmarc = Some(verdict);
                found.dmarc_from = header_from;
            }
            _ => {}
        }
    }
    Some(found)
}
