//! Avis de l'antivirus sur l'original d'une pièce jointe (P1-T7c2, F-MAIL-IN-8) : lecture des réponses de `clamd` et ce que
//! l'écran propose. Tout ce qui n'est pas un « sain » exact ferme le fichier.

use std::time::Duration;

use crate::attachment::{Retention, Scan};
use crate::timestamp::Timestamp;

/// Avis rangé (colonne `attachments.antivirus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Antivirus {
    /// Pas encore demandé, ou pas d'antivirus installé.
    Pending,
    Clean,
    Infected,
    /// L'antivirus n'a pas su l'analyser, ou pas en entier (chiffré, trop imbriqué, trop long).
    Error,
}

impl Antivirus {
    /// Valeur de la base ; toute autre chaîne est refusée.
    pub fn parse(value: &str) -> Option<Antivirus> {
        match value {
            "pending" => Some(Antivirus::Pending),
            "clean" => Some(Antivirus::Clean),
            "infected" => Some(Antivirus::Infected),
            "error" => Some(Antivirus::Error),
            _ => None,
        }
    }
}

/// Avis rendu sur un fichier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    /// Contenu reconnu comme dangereux.
    Infected,
}

/// Ce que `clamd` « trouve » dans un fichier qu'il n'a pas lu en entier : ni sain, ni infecté.
const NOT_READ: [&str; 2] = ["Heuristics.Limits.Exceeded", "Heuristics.Encrypted"];

/// Réponse de `clamd` à `zINSTREAM`, sans son octet nul final. `None` : erreur, analyse partielle ou réponse inconnue, jamais
/// un « sain ».
pub fn verdict(reply: &str) -> Option<Verdict> {
    let said = reply.strip_prefix("stream: ")?;
    if said == "OK" {
        return Some(Verdict::Clean);
    }
    let found = said.strip_suffix(" FOUND")?;
    (!NOT_READ.iter().any(|name| found.starts_with(name))).then_some(Verdict::Infected)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Date des signatures dans la réponse à `zVERSION` : `ClamAV 1.5.5/28224/Mon Dec 28 06:25:39 2026` (UTC). `None` si elle
/// manque : `clamd` n'a alors aucune signature chargée.
pub fn signatures_date(version: &str) -> Option<Timestamp> {
    let mut words = version.splitn(3, '/').nth(2)?.split_whitespace().skip(1);
    let month = words.next()?;
    let month = i64::try_from(MONTHS.iter().position(|m| *m == month)?).ok()?.checked_add(1)?;
    let day: i64 = words.next()?.parse().ok().filter(|day| (1..=31).contains(day))?;
    let mut clock = words.next()?.split(':').map(|part| part.parse::<i64>().ok().filter(|n| (0..=60).contains(n)));
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    let year: i64 = words.next()?.parse().ok().filter(|year| (2000..=9999).contains(year))?;
    // Jours depuis 1970 : l'année commence en mars, le jour bissextile est donc le dernier.
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + day - 719_469;
    Timestamp::from_unix_micros((days * 86_400 + hour * 3600 + minute * 60 + second) * 1_000_000).ok()
}

/// Des signatures plus vieilles que `max` ne disent plus rien des virus du moment.
pub fn outdated(signatures: Timestamp, now: Timestamp, max: Duration) -> bool {
    now.duration_since(signatures).is_some_and(|age| age > max)
}

/// Ce que l'écran propose pour l'original d'une pièce jointe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Original {
    /// Sain et encore gardé : se télécharge.
    Open,
    /// L'avis viendra.
    Checking,
    /// Pas analysable : fermé.
    Unchecked,
    /// Format refusé, virus ou contenu supprimé : rien à en dire de plus que l'état de la pièce.
    Closed,
}

/// Seul un avis « sain » ouvre l'original, et jamais celui d'un format refusé à la réception.
pub fn original(scan: Scan, antivirus: Antivirus, retention: Retention) -> Original {
    if retention == Retention::Ended || matches!(scan, Scan::Rejected | Scan::Infected) {
        return Original::Closed;
    }
    match antivirus {
        Antivirus::Clean => Original::Open,
        Antivirus::Pending => Original::Checking,
        Antivirus::Error => Original::Unchecked,
        Antivirus::Infected => Original::Closed,
    }
}
