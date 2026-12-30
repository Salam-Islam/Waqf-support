//! Services d'IA hors du serveur (ADR 0031) : noms joignables à travers le relais. Des données, jamais du code par fournisseur.

use std::fmt;

/// Services connus, ouverts d'office dans le relais. Un autre nom s'ajoute sur le serveur, jamais à l'écran.
pub const KNOWN_SERVICES: [&str; 4] =
    ["api.openai.com", "api.eu.mistral.ai", "generativelanguage.googleapis.com", "api.anthropic.com"];

/// Nom complet d'un service d'Internet, en minuscules : au moins un point, jamais une adresse écrite en chiffres.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHost(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("nom de service invalide : un nom complet comme api.example.org, sans port ni chemin")]
pub struct ServiceHostError;

impl ServiceHost {
    pub fn parse(input: &str) -> Result<Self, ServiceHostError> {
        let name = input.to_ascii_lowercase();
        let label_ok = |l: &str| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        // Le dernier mot commence par une lettre : le résolveur lit « 10.0x5 » ou « 127.1 » comme une adresse.
        let top_ok = |(_, top): (&str, &str)| top.starts_with(|c: char| c.is_ascii_alphabetic());
        if name.len() > 253 || !name.split('.').all(label_ok) || !name.rsplit_once('.').is_some_and(top_ok) {
            return Err(ServiceHostError);
        }
        Ok(Self(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ServiceHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p6_t11_service_host_is_a_full_name() {
        for known in KNOWN_SERVICES {
            assert!(ServiceHost::parse(known).is_ok_and(|h| h.as_str() == known), "{known}");
        }
        assert!(ServiceHost::parse("API.Example.org").is_ok_and(|h| h.to_string() == "api.example.org"));
        let (label, long) = ("a".repeat(63), "a.".repeat(125));
        assert!(ServiceHost::parse(&format!("{label}.org")).is_ok());
        assert!(ServiceHost::parse(&format!("{long}org")).is_ok(), "253 caractères");
        for refused in [
            "",
            "llm",
            "localhost",
            "127.0.0.1",
            "127.1",
            "10.0x5",
            "::1",
            "api.example.org.",
            ".example.org",
            "api..org",
            "-api.example.org",
            "api-.example.org",
            "api.example.org:443",
            "api.example.org/v1",
            "api.exemplé.org",
            "a b.org",
            &format!("{label}a.org"),
            &format!("{long}orgs"),
        ] {
            assert_eq!(ServiceHost::parse(refused), Err(ServiceHostError), "{refused}");
        }
    }
}
