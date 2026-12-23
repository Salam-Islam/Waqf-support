//! Adresse email validée (« parse, don't validate »).

use std::fmt;

use crate::limits;

/// Pourquoi une adresse est refusée. Ne contient jamais l'adresse reçue (pas de donnée personnelle dans les journaux).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EmailError {
    #[error("adresse vide")]
    Empty,
    #[error("adresse trop longue")]
    TooLong,
    #[error("espace dans l'adresse")]
    Whitespace,
    #[error("caractère de contrôle dans l'adresse")]
    ControlCharacter,
    #[error("caractère non ASCII dans l'adresse")]
    NotAscii,
    #[error("« @ » manquant")]
    MissingAt,
    #[error("plusieurs « @ »")]
    MultipleAt,
    #[error("partie locale vide")]
    EmptyLocalPart,
    #[error("partie locale trop longue")]
    LocalPartTooLong,
    #[error("partie locale invalide")]
    InvalidLocalPart,
    #[error("domaine vide")]
    EmptyDomain,
    #[error("domaine trop long")]
    DomainTooLong,
    #[error("domaine invalide")]
    InvalidDomain,
}

/// Adresse email strictement validée, en minuscules.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct EmailAddress(String);

impl EmailAddress {
    /// Accepte uniquement `local@domaine` en ASCII, sans guillemets, commentaires, nom d'affichage ni adresse IP,
    /// et la met en minuscules (comme la colonne `citext` de la base). L'appelant retire lui-même les espaces
    /// autour de la saisie : une adresse qui en contient est refusée.
    pub fn parse(input: &str) -> Result<Self, EmailError> {
        if input.is_empty() {
            return Err(EmailError::Empty);
        }
        if input.len() > limits::EMAIL_MAX_BYTES {
            return Err(EmailError::TooLong);
        }
        if input.chars().any(|c| c.is_ascii_control()) {
            return Err(EmailError::ControlCharacter);
        }
        if input.contains(' ') {
            return Err(EmailError::Whitespace);
        }
        if !input.is_ascii() {
            return Err(EmailError::NotAscii);
        }
        let mut parts = input.split('@');
        let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(if input.contains('@') { EmailError::MultipleAt } else { EmailError::MissingAt });
        };
        check_local_part(local)?;
        check_domain(domain)?;
        Ok(Self(input.to_ascii_lowercase()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Sans son étiquette (`support+r.x@…` devient `support@…`) : la même boîte s'écrit de mille façons.
    #[must_use]
    pub fn untagged(&self) -> String {
        match self.0.split_once('@') {
            Some((local, domain)) => format!("{}@{domain}", local.split('+').next().unwrap_or(local)),
            None => self.0.clone(),
        }
    }
}

impl fmt::Debug for EmailAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EmailAddress(<masquée>)")
    }
}

impl fmt::Display for EmailAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lettres, chiffres et les cinq signes « . _ + - = ' » ; jamais de point en tête, en queue ou doublé.
/// Les autres signes permis par la RFC 5322 sont refusés : limite connue (voir `EMAIL.md`, section 2bis).
fn check_local_part(local: &str) -> Result<(), EmailError> {
    if local.is_empty() {
        return Err(EmailError::EmptyLocalPart);
    }
    if local.len() > limits::EMAIL_LOCAL_PART_MAX_BYTES {
        return Err(EmailError::LocalPartTooLong);
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._+-='".contains(c);
    if !local.chars().all(allowed) || local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return Err(EmailError::InvalidLocalPart);
    }
    Ok(())
}

/// Au moins deux libellés de lettres, chiffres et traits d'union (sans trait en bord) ; dernier libellé de 2 caractères
/// minimum et jamais numérique (pas d'adresse IP, pas de `localhost`).
fn check_domain(domain: &str) -> Result<(), EmailError> {
    if domain.is_empty() {
        return Err(EmailError::EmptyDomain);
    }
    if domain.len() > limits::EMAIL_DOMAIN_MAX_BYTES
        || domain.split('.').any(|l| l.len() > limits::EMAIL_LABEL_MAX_BYTES)
    {
        return Err(EmailError::DomainTooLong);
    }
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let labels: Vec<&str> = domain.split('.').collect();
    let tld_ok = labels.last().is_some_and(|t| t.len() >= 2 && !t.chars().all(|c| c.is_ascii_digit()));
    if labels.len() < 2 || !labels.iter().all(|l| label_ok(l)) || !tld_ok {
        return Err(EmailError::InvalidDomain);
    }
    Ok(())
}
