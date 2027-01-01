//! Services d'IA hors du serveur (ADR 0031) : noms joignables à travers le relais. Des données, jamais du code par fournisseur.

use std::fmt;

use crate::limits;

/// Un service connu : son adresse est déjà remplie à l'écran, et son nom ouvert d'office dans le relais. Un autre nom s'ajoute sur le
/// serveur, jamais à l'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownService {
    /// Valeur dans les formulaires.
    pub code: &'static str,
    /// Nom propre, le même dans toutes les langues.
    pub name: &'static str,
    pub host: &'static str,
    /// Chemin de base, au format commun.
    pub path: &'static str,
    /// Exige `max_completion_tokens` au lieu de `max_tokens`.
    pub completion_tokens: bool,
}

/// Adresses lues dans leurs documentations (AI §1 bis).
pub const KNOWN_SERVICES: [KnownService; 4] = [
    KnownService {
        code: "mistral",
        name: "Mistral (EU)",
        host: "api.eu.mistral.ai",
        path: "/v1",
        completion_tokens: false,
    },
    KnownService { code: "openai", name: "OpenAI (GPT)", host: "api.openai.com", path: "/v1", completion_tokens: true },
    KnownService {
        code: "google",
        name: "Google (Gemini)",
        host: "generativelanguage.googleapis.com",
        path: "/v1beta/openai",
        completion_tokens: false,
    },
    KnownService {
        code: "anthropic",
        name: "Anthropic (Claude)",
        host: "api.anthropic.com",
        path: "/v1",
        completion_tokens: false,
    },
];

impl KnownService {
    #[must_use]
    pub fn address(&self) -> String {
        format!("https://{}{}", self.host, self.path)
    }

    /// Le service connu dont c'est l'adresse exacte.
    #[must_use]
    pub fn of(address: &ServiceAddress) -> Option<Self> {
        KNOWN_SERVICES.into_iter().find(|known| known.host == address.host() && known.path == address.path())
    }
}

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

/// Adresse de base d'un service : https, un nom complet, le port 443, un chemin simple. Ni identifiant, ni requête.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAddress {
    host: ServiceHost,
    path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    #[error("adresse du service invalide : https://nom.complet/chemin")]
    Address,
    #[error("nom de modèle invalide")]
    Model,
    #[error("clé d'API invalide")]
    Key,
}

impl ServiceAddress {
    pub fn parse(input: &str) -> Result<Self, ServiceError> {
        let rest = input.trim().strip_prefix("https://").ok_or(ServiceError::Address)?;
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let host = host.strip_suffix(":443").unwrap_or(host);
        let path_ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.');
        if input.len() > limits::AI_ADDRESS_MAX_BYTES || !path.chars().all(path_ok) || path.contains("..") {
            return Err(ServiceError::Address);
        }
        let host = ServiceHost::parse(host).map_err(|_| ServiceError::Address)?;
        Ok(Self { host, path: path.trim_end_matches('/').to_owned() })
    }

    #[must_use]
    pub fn host(&self) -> &str {
        self.host.as_str()
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for ServiceAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "https://{}{}", self.host, self.path)
    }
}

/// Nom exact du modèle chez ce service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelName(String);

impl ModelName {
    pub fn parse(input: &str) -> Result<Self, ServiceError> {
        let name = input.trim();
        let count = name.chars().count();
        if count == 0 || count > limits::AI_MODEL_NAME_MAX_CHARS || !name.chars().all(|c| c.is_ascii_graphic()) {
            return Err(ServiceError::Model);
        }
        Ok(Self(name.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Clé d'API : ne s'affiche jamais, `Debug` compris.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn parse(input: &str) -> Result<Self, ServiceError> {
        let key = input.trim();
        if key.is_empty() || key.len() > limits::AI_KEY_MAX_BYTES || !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err(ServiceError::Key);
        }
        Ok(Self(key.to_owned()))
    }

    /// Pour l'en-tête `Authorization` et le chiffrement, rien d'autre.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(***)")
    }
}

/// Ce qui manque avant qu'une fonction puisse se servir du service (ADR 0031 §4). Le reste de cette liste est tenu par le code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// Aucun service enregistré.
    Service,
    /// Le relais n'est pas installé sur le serveur : rien ne peut sortir.
    Relay,
    Contract,
    Register,
    /// Pas d'essai réussi avec ces réglages exacts.
    Test,
    /// Aucun thème au catalogue : la fiche n'aurait pas de sujet à donner.
    Topics,
}

impl Missing {
    /// Celles que `met` ne dit pas réunies, dans l'ordre où une personne les remplit. Vide : le service peut servir.
    pub fn among(met: impl Fn(Self) -> bool) -> Vec<Self> {
        [Self::Service, Self::Relay, Self::Test, Self::Contract, Self::Register, Self::Topics]
            .into_iter()
            .filter(|one| !met(*one))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p6_t11_service_host_is_a_full_name() {
        for known in KNOWN_SERVICES {
            assert!(ServiceHost::parse(known.host).is_ok_and(|h| h.as_str() == known.host), "{known:?}");
            let address = ServiceAddress::parse(&known.address());
            assert!(address.is_ok_and(|a| KnownService::of(&a) == Some(known)), "{known:?}");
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

    #[test]
    fn ac_p6_t11_service_address_is_https_on_the_internet() {
        let read = |text: &str| ServiceAddress::parse(text).map(|a| a.to_string());
        for (typed, kept) in [
            ("https://API.example.org/v1/", "https://api.example.org/v1"),
            (" https://api.example.org:443 ", "https://api.example.org"),
            ("https://api.example.org/openai/v1", "https://api.example.org/openai/v1"),
        ] {
            assert_eq!(read(typed).as_deref(), Ok(kept));
        }
        assert!(ServiceAddress::parse("https://api.openai.com/v2").is_ok_and(|a| KnownService::of(&a).is_none()));
        let longest =
            |more: usize| format!("https://a.example/{}", "a".repeat(limits::AI_ADDRESS_MAX_BYTES - 18 + more));
        assert!(read(&longest(0)).is_ok());
        for refused in [
            "http://api.example.org/v1",
            "api.example.org/v1",
            "https://api.example.org:8443/v1",
            "https://127.0.0.1/v1",
            "https://llm/v1",
            "https://a:b@api.example.org/v1",
            "https://api.example.org/v1?key=x",
            "https://api.example.org/../v1",
            &longest(1),
        ] {
            assert_eq!(read(refused), Err(ServiceError::Address), "{refused}");
        }
    }

    #[test]
    fn ac_p6_t11_model_and_key_are_bounded() {
        assert!(ModelName::parse(" org/modele-1:beta ").is_ok_and(|m| m.as_str() == "org/modele-1:beta"));
        let (name, key) = ("m".repeat(limits::AI_MODEL_NAME_MAX_CHARS), "k".repeat(limits::AI_KEY_MAX_BYTES));
        assert!(ModelName::parse(&name).is_ok() && ApiKey::parse(&key).is_ok());
        for refused in ["", "  ", "deux mots", "modèle", "a\nb", &format!("{name}m")] {
            assert_eq!(ModelName::parse(refused), Err(ServiceError::Model), "{refused}");
        }
        for refused in ["", " ", "deux mots", "clé", "a\r\nHost: b", &format!("{key}k")] {
            assert_eq!(ApiKey::parse(refused), Err(ServiceError::Key));
        }
        assert!(
            ApiKey::parse(" sk-essai\n").is_ok_and(|k| k.expose() == "sk-essai" && format!("{k:?}") == "ApiKey(***)")
        );
    }
}
