//! Vues de l'inbox (SPEC F-INBOX-1, P1-T8a) et texte reçu affiché sur une ligne, sans contrôle bidirectionnel.

/// *En retard (SLA)* arrivera avec les SLA (P1-T12, décision D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxView {
    Unassigned,
    Mine,
    Pending,
    Open,
    Resolved,
    Spam,
}

impl InboxView {
    pub const ALL: [Self; 6] = [Self::Unassigned, Self::Mine, Self::Pending, Self::Open, Self::Resolved, Self::Spam];

    /// Nom dans l'URL (`?view=`) et dans la requête SQL.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::Mine => "mine",
            Self::Pending => "pending",
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Spam => "spam",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.as_str() == input)
    }
}

/// Filtre de la liste par agent assigné (F-INBOX-2, P1-T14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssigneeFilter {
    /// Les demandes assignées à l'agent qui regarde.
    Me,
    Unassigned,
}

impl AssigneeFilter {
    pub const ALL: [Self; 2] = [Self::Me, Self::Unassigned];

    /// Nom dans l'URL (`?assignee=`) et dans la requête SQL.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Me => "me",
            Self::Unassigned => "unassigned",
        }
    }

    /// Une des écritures exactes, rien d'autre.
    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|filter| filter.as_str() == input)
    }
}

/// Compteur d'une vue tel qu'affiché : le nombre, ou « 999+ » au-delà de `INBOX_COUNT_DISPLAY_MAX` ; un nombre négatif (impossible) donne 0.
#[must_use]
pub fn count_label(count: i64) -> String {
    let max = i64::from(crate::limits::INBOX_COUNT_DISPLAY_MAX);
    if count > max { format!("{max}+") } else { count.max(0).to_string() }
}

/// Retire les contrôles bidirectionnels (U+202A à U+202E, U+2066 à U+2069) d'un texte reçu (sujet, nom, adresse) :
/// il ne peut plus retourner l'affichage de ce qui l'entoure. Les autres caractères de contrôle deviennent des espaces.
#[must_use]
pub fn neutralize_bidi(text: &str) -> String {
    let text = text.chars().filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'));
    text.map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Âge d'une dernière activité tel qu'affiché dans la liste : le nombre ou la date sont ajoutés par l'affichage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeTime {
    Now,
    Minutes(u32),
    Hours(u32),
    /// Plus de 24 h, le jour UTC précédent.
    Yesterday,
    /// Plus ancien : la date `AAAA-MM-JJ` (UTC) est affichée.
    Date,
}

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_DAY: i64 = 86_400 * MICROS_PER_SECOND;

/// Numéro du jour UTC (jours entiers depuis l'epoch ; arrondi vers le bas avant 1970).
#[must_use]
pub fn utc_day(unix_micros: i64) -> i64 {
    unix_micros.div_euclid(MICROS_PER_DAY)
}

/// Âge de `updated` à `now` (microsecondes UTC) : moins d'une minute « à l'instant », puis minutes, puis heures
/// (moins de 24 h), puis « hier » (jour UTC précédent), sinon la date. Un instant futur vaut « à l'instant ».
#[must_use]
pub fn relative_time(updated: i64, now: i64) -> RelativeTime {
    let Some(age) = now.checked_sub(updated).filter(|age| *age >= 0) else {
        return if updated > now { RelativeTime::Now } else { RelativeTime::Date };
    };
    let seconds = age / MICROS_PER_SECOND;
    let count = |unit: i64| u32::try_from(seconds / unit).unwrap_or(u32::MAX);
    match seconds {
        0..60 => RelativeTime::Now,
        60..3_600 => RelativeTime::Minutes(count(60)),
        3_600..86_400 => RelativeTime::Hours(count(3_600)),
        _ if utc_day(updated).checked_add(1) == Some(utc_day(now)) => RelativeTime::Yesterday,
        _ => RelativeTime::Date,
    }
}
