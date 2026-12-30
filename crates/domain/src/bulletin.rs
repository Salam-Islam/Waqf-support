//! Bulletin d'incident (P4-T4, SPEC F-BULLETIN-1 et 2) : brouillon, puis en ligne avec son avancement, puis clos. Le
//! public ne voit qu'un bulletin en ligne et non échu (AC-BULLETIN-1). Produits concernés : ceux du catalogue (P4-T4f).

use std::time::Duration;

use crate::article::{ArticleTitle, displayable};
use crate::{Timestamp, limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BulletinError {
    #[error("geste impossible dans cet état")]
    State,
    #[error("état stocké invalide")]
    Stored,
    #[error("titre invalide")]
    Title,
    #[error("message vide, trop long ou avec un caractère interdit")]
    Text,
    #[error("symptômes trop nombreux ou trop longs")]
    Symptoms,
    #[error("sévérité invalide")]
    Severity,
    #[error("durée prévue invalide")]
    Duration,
    #[error("produit inconnu du catalogue ou retiré")]
    Products,
}

/// 1 (mineur) à 4 (grave).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Severity(u8);

impl Severity {
    pub fn new(level: i64) -> Result<Self, BulletinError> {
        u8::try_from(level).ok().filter(|n| (1..=4).contains(n)).map(Self).ok_or(BulletinError::Severity)
    }
    #[must_use]
    pub fn get(self) -> u8 {
        self.0
    }
}

/// Durée prévue, en heures écoulées à compter de la publication ; au bout, le bulletin n'est plus servi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpectedHours(u32);

impl ExpectedHours {
    pub fn new(hours: i64) -> Result<Self, BulletinError> {
        let kept = u32::try_from(hours).ok().filter(|h| (1..=limits::BULLETIN_HOURS_MAX).contains(h));
        kept.map(Self).ok_or(BulletinError::Duration)
    }
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

/// Avancement d'un incident publié.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Investigating,
    Identified,
    Monitoring,
}

impl Phase {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Investigating => "investigating",
            Self::Identified => "identified",
            Self::Monitoring => "monitoring",
        }
    }
    pub fn parse(input: &str) -> Result<Self, BulletinError> {
        match input {
            "investigating" => Ok(Self::Investigating),
            "identified" => Ok(Self::Identified),
            "monitoring" => Ok(Self::Monitoring),
            _ => Err(BulletinError::Stored),
        }
    }
}

/// Un bulletin clos ne se rouvre pas : un nouvel incident a son bulletin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulletinState {
    Draft,
    Live { phase: Phase, ends_at: Option<Timestamp> },
    Resolved,
}

impl BulletinState {
    pub fn published(self, phase: Phase, lasts: Option<ExpectedHours>, now: Timestamp) -> Result<Self, BulletinError> {
        if self != Self::Draft {
            return Err(BulletinError::State);
        }
        let end = |h: ExpectedHours| now.checked_add(Duration::from_secs(u64::from(h.0) * 3600));
        let ends_at = lasts.map(end).transpose().map_err(|_| BulletinError::Duration)?;
        Ok(Self::Live { phase, ends_at })
    }

    /// Échu, il n'avance plus : le public ne le verrait pas. On le clôt, et un incident qui dure a un nouveau bulletin.
    pub fn advanced(self, phase: Phase, now: Timestamp) -> Result<Self, BulletinError> {
        match self {
            _ if !self.served(now) => Err(BulletinError::State),
            Self::Live { ends_at, .. } => Ok(Self::Live { phase, ends_at }),
            _ => Err(BulletinError::State),
        }
    }

    pub fn resolved(self) -> Result<Self, BulletinError> {
        match self {
            Self::Live { .. } => Ok(Self::Resolved),
            _ => Err(BulletinError::State),
        }
    }

    /// Son texte se corrige encore (P4-T4e) : brouillon, ou montré au public.
    #[must_use]
    pub fn correctable(self, now: Timestamp) -> bool {
        self == Self::Draft || self.served(now)
    }

    /// Montré au public à `now` : en ligne, et la fin prévue pas encore atteinte.
    #[must_use]
    pub fn served(self, now: Timestamp) -> bool {
        matches!(self, Self::Live { ends_at, .. } if ends_at.is_none_or(|end| now < end))
    }
}

/// Texte simple sur plusieurs lignes : message ou contournement (`\r\n` devient `\n`, bords retirés).
#[derive(Clone, PartialEq, Eq)]
pub struct BulletinNote(String);

impl BulletinNote {
    pub fn parse(input: &str) -> Result<Self, BulletinError> {
        let text = input.replace("\r\n", "\n");
        let text = text.trim();
        let ok = !text.is_empty()
            && text.chars().count() <= limits::BULLETIN_TEXT_MAX_CHARS
            && text.chars().all(|c| c == '\n' || displayable(c));
        if ok { Ok(Self(text.to_owned())) } else { Err(BulletinError::Text) }
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for BulletinNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BulletinNote({} octets)", self.0.len())
    }
}

/// Le bulletin dans une langue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulletinText {
    pub title: ArticleTitle,
    pub message: BulletinNote,
    pub workaround: Option<BulletinNote>,
}

impl BulletinText {
    /// Le contournement est facultatif : vide, il n'y en a pas.
    pub fn parse(title: &str, message: &str, workaround: &str) -> Result<Self, BulletinError> {
        Ok(Self {
            title: ArticleTitle::parse(title).map_err(|_| BulletinError::Title)?,
            message: BulletinNote::parse(message)?,
            workaround: match workaround.trim() {
                "" => None,
                text => Some(BulletinNote::parse(text)?),
            },
        })
    }
}

/// Symptômes : mots-clés séparés par des virgules (latines ou arabes) ; les vides sont ignorés.
pub fn symptoms(input: &str) -> Result<Vec<String>, BulletinError> {
    let mut words = Vec::new();
    for word in input.split([',', '،', '\n']).map(str::trim).filter(|w| !w.is_empty()) {
        let ok = word.chars().count() <= limits::BULLETIN_SYMPTOM_MAX_CHARS
            && word.chars().all(displayable)
            && words.len() < limits::BULLETIN_SYMPTOMS_MAX;
        if !ok {
            return Err(BulletinError::Symptoms);
        }
        words.push(word.to_owned());
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    type R = Result<(), Box<dyn std::error::Error>>;

    fn at(hours: i64) -> Result<Timestamp, crate::timestamp::TimestampError> {
        Timestamp::from_unix_micros(1_798_000_000_000_000 + hours * 3_600_000_000)
    }

    #[test]
    fn ac_p4_t4_expired_bulletin_not_served() -> R {
        let live = BulletinState::Draft.published(Phase::Investigating, Some(ExpectedHours::new(2)?), at(0)?)?;
        assert!(live.served(at(1)?));
        assert_eq!(live, BulletinState::Live { phase: Phase::Investigating, ends_at: Some(at(2)?) });
        assert!(!live.served(at(2)?));
        assert_eq!(live.advanced(Phase::Monitoring, at(2)?), Err(BulletinError::State));
        let open = BulletinState::Draft.published(Phase::Identified, None, at(0)?)?;
        assert!(open.served(at(10_000)?));
        // Se corrige : un brouillon, et ce que le public voit encore.
        assert!(BulletinState::Draft.correctable(at(0)?) && live.correctable(at(1)?));
        assert!(!live.correctable(at(2)?) && !open.resolved()?.correctable(at(1)?));
        assert!(!BulletinState::Draft.served(at(0)?));
        assert!(!open.resolved()?.served(at(1)?));
        Ok(())
    }

    #[test]
    fn ac_p4_t4_state_machine() -> R {
        let live = BulletinState::Draft.published(Phase::Investigating, None, at(0)?)?;
        assert_eq!(
            live.advanced(Phase::Monitoring, at(1)?)?,
            BulletinState::Live { phase: Phase::Monitoring, ends_at: None }
        );
        assert_eq!(live.published(Phase::Identified, None, at(0)?), Err(BulletinError::State));
        assert_eq!(BulletinState::Draft.advanced(Phase::Identified, at(0)?), Err(BulletinError::State));
        assert_eq!(BulletinState::Draft.resolved(), Err(BulletinError::State));
        assert_eq!(BulletinState::Resolved.advanced(Phase::Identified, at(0)?), Err(BulletinError::State));
        assert_eq!(BulletinState::Resolved.published(Phase::Identified, None, at(0)?), Err(BulletinError::State));
        Ok(())
    }

    #[test]
    fn ac_p4_t4_fields_are_bounded() -> R {
        assert_eq!(BulletinText::parse("Panne", " a\r\nb ", " ")?.workaround, None);
        assert_eq!(BulletinNote::parse(" a\r\nb ")?.as_str(), "a\nb");
        assert_eq!(format!("{:?}", BulletinNote::parse("x")?), "BulletinNote(1 octets)");
        let id = "01900000-0000-7000-8000-000000000001";
        assert_eq!(crate::BulletinId::parse(id)?.as_uuid().to_string(), id);
        for phase in [Phase::Investigating, Phase::Identified, Phase::Monitoring] {
            assert_eq!(Phase::parse(phase.as_str())?, phase);
        }
        assert_eq!(limits::BULLETIN_FORM_MAX_BYTES, 262_144);
        assert_eq!(BulletinText::parse(" ", "m", ""), Err(BulletinError::Title));
        assert_eq!(BulletinNote::parse(&"a".repeat(2_001)), Err(BulletinError::Text));
        assert_eq!(BulletinNote::parse("a\u{202E}b"), Err(BulletinError::Text));
        assert_eq!(symptoms("écran noir, ، son")?, ["écran noir", "son"]);
        assert_eq!(symptoms(&"a,".repeat(11)), Err(BulletinError::Symptoms));
        assert_eq!((ExpectedHours::new(2)?.get(), Severity::new(3)?.get()), (2, 3));
        assert_eq!(Severity::new(5), Err(BulletinError::Severity));
        assert_eq!(ExpectedHours::new(0), Err(BulletinError::Duration));
        assert_eq!(ExpectedHours::new(721), Err(BulletinError::Duration));
        Ok(())
    }
}
