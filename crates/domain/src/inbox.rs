//! Vues de l'inbox (SPEC F-INBOX-1, P1-T8a) et texte reçu affiché sur une ligne, sans contrôle bidirectionnel.

use std::time::Duration;

use crate::catalogue::CatalogueCode;
use crate::{AgentId, Locale, Timestamp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxView {
    Unassigned,
    /// Mes demandes à traiter (ouvertes) ; les deux suivantes : mes demandes en attente du contact, et en pause (P1-T22c).
    Mine,
    MinePending,
    MineSnoozed,
    Pending,
    Open,
    Resolved,
    Spam,
    /// Demandes en pause (« Reporter »), jusqu'à leur réveil (P1-T20b).
    Snoozed,
    /// Demandes où une note interne me nomme (P1-T10c), quel que soit leur statut.
    Mentions,
    /// Demandes ouvertes dont une échéance SLA est passée (F-SLA-1, P2-T4c).
    Late,
    /// Demandes ouvertes dont la prochaine échéance SLA tombe dans le seuil réglé (`Reminders::soon`).
    Soon,
}

impl InboxView {
    pub const ALL: [Self; 12] = [
        Self::Unassigned,
        Self::Mine,
        Self::Pending,
        Self::Open,
        Self::Resolved,
        Self::Spam,
        Self::Snoozed,
        Self::Mentions,
        Self::Late,
        Self::Soon,
        Self::MinePending,
        Self::MineSnoozed,
    ];

    /// Nom dans l'URL (`?view=`) et dans la requête SQL.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::Mine => "mine",
            Self::MinePending => "mine-pending",
            Self::MineSnoozed => "mine-snoozed",
            Self::Pending => "pending",
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Spam => "spam",
            Self::Snoozed => "snoozed",
            Self::Mentions => "mentions",
            Self::Late => "late",
            Self::Soon => "soon",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.as_str() == input)
    }

    /// Onglets de la liste (P1-T22c) : à traiter, en attente, en pause ; pour « À moi » et « Toutes » seulement.
    #[must_use]
    pub fn tabs(self) -> Option<[Self; 3]> {
        match self.place() {
            Self::Mine => Some([Self::Mine, Self::MinePending, Self::MineSnoozed]),
            _ if matches!(self, Self::Open | Self::Pending | Self::Snoozed) => {
                Some([Self::Open, Self::Pending, Self::Snoozed])
            }
            _ => None,
        }
    }

    /// Entrée de la navigation où se range la vue : ce qui n'a pas la sienne est une partie de « Toutes ».
    #[must_use]
    pub fn place(self) -> Self {
        match self {
            Self::Mine | Self::MinePending | Self::MineSnoozed => Self::Mine,
            Self::Unassigned | Self::Mentions => self,
            Self::Open | Self::Pending | Self::Snoozed | Self::Late | Self::Soon | Self::Resolved | Self::Spam => {
                Self::Open
            }
        }
    }
}

/// Filtre de la liste par agent assigné (F-INBOX-2, P1-T14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssigneeFilter {
    /// Les demandes assignées à l'agent qui regarde.
    Me,
    Unassigned,
    /// Les demandes d'un collègue absent (P1-T24, `Availability::Away`), jamais celles de l'agent qui regarde.
    Away,
    /// Les demandes assignées à cet agent.
    Agent(AgentId),
}

impl AssigneeFilter {
    /// Les choix à nom fixe ; un agent précis s'écrit par son identifiant.
    pub const FIXED: [Self; 3] = [Self::Me, Self::Unassigned, Self::Away];

    /// Valeur dans l'URL (`?assignee=`) : un nom fixe, ou l'identifiant de l'agent sous sa forme canonique.
    #[must_use]
    pub fn param(self) -> String {
        match self {
            Self::Me => "me".to_owned(),
            Self::Unassigned => "unassigned".to_owned(),
            Self::Away => "away".to_owned(),
            Self::Agent(agent) => agent.to_string(),
        }
    }

    /// Un des noms fixes, ou un identifiant d'agent à tirets ; rien d'autre.
    pub fn parse(input: &str) -> Option<Self> {
        let fixed = Self::FIXED.into_iter().find(|filter| filter.param() == input);
        fixed.or_else(|| AgentId::parse(input).ok().map(Self::Agent))
    }
}

/// Filtre de la liste par ancienneté (F-INBOX-2, P1-T14) : la demande a été reçue il y a plus de tant de jours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeFilter {
    Day1,
    Days3,
    Days7,
    Days30,
}

impl AgeFilter {
    pub const ALL: [Self; 4] = [Self::Day1, Self::Days3, Self::Days7, Self::Days30];

    /// Nom dans l'URL (`?older=`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Day1 => "1d",
            Self::Days3 => "3d",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
        }
    }

    /// Une des écritures exactes, rien d'autre.
    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|age| age.as_str() == input)
    }

    #[must_use]
    pub fn days(self) -> u32 {
        match self {
            Self::Day1 => 1,
            Self::Days3 => 3,
            Self::Days7 => 7,
            Self::Days30 => 30,
        }
    }

    /// Instant avant lequel la demande doit avoir été créée : `now` moins autant de fois 24 heures (durée écoulée,
    /// sans calendrier) ; le plus petit instant représentable si le calcul passe en dessous (rien n'est aussi ancien).
    #[must_use]
    pub fn cutoff(self, now: Timestamp) -> Timestamp {
        now.checked_sub(Duration::from_hours(u64::from(self.days()) * 24)).unwrap_or(Timestamp::EPOCH)
    }
}

/// Filtre de la liste par réponse attendue (F-INBOX-2, P1-T14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyFilter {
    /// Demande ouverte dont le dernier message vient du contact : elle attend notre réponse.
    Awaited,
}

impl ReplyFilter {
    /// Nom dans l'URL (`?reply=`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Awaited => "awaited",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        (input == Self::Awaited.as_str()).then_some(Self::Awaited)
    }
}

/// Filtre de la liste par canal d'arrivée (F-INBOX-2, P3-T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelFilter {
    Email,
    /// Le formulaire de contact du site.
    Widget,
}

impl ChannelFilter {
    pub const ALL: [Self; 2] = [Self::Email, Self::Widget];

    /// Nom dans l'URL (`?channel=`) et en base.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Widget => "widget",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|channel| channel.as_str() == input)
    }
}

/// Filtre de la liste par langue de la demande (F-INBOX-2, P1-T14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageFilter {
    /// Les demandes de cette langue.
    Is(Locale),
    /// Les demandes dont la langue n'est pas connue (ni reconnue à la réception, ni donnée par un agent).
    Unknown,
}

impl LanguageFilter {
    /// Nom dans l'URL (`?language=`) : le code de la langue, ou `und` (« indéterminée », BCP 47) pour une langue inconnue.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Is(locale) => locale.as_str(),
            Self::Unknown => "und",
        }
    }

    /// `und`, ou un code de langue déjà écrit sous sa forme canonique (`fr`, pas `FR` ni `fr-FR`) ; rien d'autre.
    pub fn parse(input: &str) -> Option<Self> {
        if input == Self::Unknown.as_str() {
            return Some(Self::Unknown);
        }
        Locale::parse(input).ok().filter(|locale| locale.as_str() == input).map(Self::Is)
    }
}

/// Filtre de la liste par produit ou par thème (F-INBOX-2, P2-T29b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeFilter {
    /// Les demandes qui portent ce code du catalogue.
    Is(CatalogueCode),
    /// Les demandes où rien n'est choisi.
    Missing,
}

impl CodeFilter {
    /// Nom dans l'URL (`?product=`, `?theme=`) : le code, ou `-`, qu'aucun code ne peut être.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Is(code) => code.as_str(),
            Self::Missing => "-",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        if input == Self::Missing.as_str() {
            return Some(Self::Missing);
        }
        CatalogueCode::parse(input).ok().map(Self::Is)
    }
}

/// Tri de la liste autre que le tri par défaut (priorité, puis la plus ancienne activité d'abord).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxSort {
    /// La dernière activité d'abord, sans regarder la priorité.
    Recent,
}

impl InboxSort {
    /// Nom dans l'URL (`?sort=`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recent => "recent",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        (input == Self::Recent.as_str()).then_some(Self::Recent)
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

/// Date UTC (année, mois, jour) d'un instant en microsecondes, calendrier grégorien proleptique.
#[must_use]
pub fn utc_date(unix_micros: i64) -> (i64, u32, u32) {
    // Jours comptés depuis le 1er mars de l'an 0 : le 29 février tombe en fin d'année, une ère fait 400 ans.
    let days = utc_day(unix_micros) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, u32::try_from(month).unwrap_or(1), u32::try_from(day).unwrap_or(1))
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
