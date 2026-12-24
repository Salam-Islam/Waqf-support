//! L'association qui se sert de l'outil (P2-T34, SPEC F-GDPR-2) : ce que la politique de confidentialité dit d'elle. Tout ou
//! rien : une politique sans responsable ou sans adresse où écrire ne vaut rien. La base tient les mêmes règles.

use crate::signature::{Signature, SignatureError};
use crate::{EmailAddress, limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OrganisationError {
    #[error("champ vide")]
    Missing,
    #[error("texte trop long")]
    TooLong,
    #[error("trop de lignes")]
    TooManyLines,
    #[error("caractère non permis")]
    Forbidden,
    #[error("adresse email refusée")]
    Email,
    #[error("nombre de jours hors bornes")]
    Days,
}

impl From<SignatureError> for OrganisationError {
    fn from(error: SignatureError) -> Self {
        match error {
            SignatureError::TooLong => Self::TooLong,
            SignatureError::TooManyLines => Self::TooManyLines,
            SignatureError::Forbidden => Self::Forbidden,
        }
    }
}

/// Une saisie, telle que tapée.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Typed {
    pub name: String,
    pub address: String,
    pub contact: String,
    pub host: String,
    pub mail_host: String,
    pub backup_days: String,
    pub outside_eu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Organisation {
    name: String,
    address: String,
    contact: EmailAddress,
    host: String,
    mail_host: String,
    backup_days: u16,
    outside_eu: bool,
}

/// Un texte de `lines` lignes au plus, aux règles d'une signature.
fn text(input: &str, chars: usize, lines: usize) -> Result<String, OrganisationError> {
    let text = Signature::parse(input)?.text().ok_or(OrganisationError::Missing)?.to_owned();
    if text.split('\n').count() > lines {
        return Err(OrganisationError::TooManyLines);
    }
    if text.chars().count() > chars { Err(OrganisationError::TooLong) } else { Ok(text) }
}

impl Organisation {
    /// `None` : tout est vide, il n'y a pas de politique. En cas de refus : le nom du champ en cause.
    pub fn parse(typed: &Typed) -> Result<Option<Self>, (&'static str, OrganisationError)> {
        let texts = [&typed.name, &typed.address, &typed.contact, &typed.host, &typed.mail_host, &typed.backup_days];
        if !typed.outside_eu && texts.iter().all(|text| text.trim().is_empty()) {
            return Ok(None);
        }
        let line = |name, input: &str| text(input, limits::ORGANISATION_LINE_MAX_CHARS, 1).map_err(|e| (name, e));
        let address = text(&typed.address, limits::TEAM_SIGNATURE_MAX_CHARS, limits::TEAM_SIGNATURE_MAX_LINES);
        let contact = match typed.contact.trim() {
            "" => Err(OrganisationError::Missing),
            contact => EmailAddress::parse(contact).map_err(|_| OrganisationError::Email),
        };
        let days = match typed.backup_days.trim() {
            "" => Err(OrganisationError::Missing),
            days => {
                let days = days.parse().ok().filter(|days| (1..=limits::BACKUP_DAYS_MAX).contains(days));
                days.ok_or(OrganisationError::Days)
            }
        };
        Ok(Some(Self {
            name: line("name", &typed.name)?,
            address: address.map_err(|e| ("address", e))?,
            contact: contact.map_err(|e| ("contact", e))?,
            host: line("host", &typed.host)?,
            mail_host: line("mail_host", &typed.mail_host)?,
            backup_days: days.map_err(|e| ("backup_days", e))?,
            outside_eu: typed.outside_eu,
        }))
    }

    /// La saisie qui redonne cette association.
    #[must_use]
    pub fn typed(&self) -> Typed {
        Typed {
            name: self.name.clone(),
            address: self.address.clone(),
            contact: self.contact.as_str().to_owned(),
            host: self.host.clone(),
            mail_host: self.mail_host.clone(),
            backup_days: self.backup_days.to_string(),
            outside_eu: self.outside_eu,
        }
    }

    #[must_use]
    pub fn backup_days(&self) -> u16 {
        self.backup_days
    }
}
