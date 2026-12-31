//! Profil de modèle (ADR 0025 §1) : les tailles et le délai d'un modèle, et s'il est chez nous ou chez un tiers. Validé à
//! la construction. L'adresse, le nom du modèle et la clé restent dans l'adaptateur ([`crate::openai`]).
//!
//! Une seule règle donne les valeurs dérivées :
//! - marge (gabarit de discussion du serveur, écart de l'estimation) : un huitième du contexte ;
//! - entrée, en jetons : contexte − marge − sortie ;
//! - requête, en caractères : trois par jeton d'entrée ;
//! - sommaire des fiches et consignes, en caractères : les trois quarts de la requête (ADR 0029) ;
//! - question du contact, en octets (trois caractères chacun) : un neuvième de la requête ;
//! - texte masqué en une fois, en caractères : quatre fois la question, `AI_REDACT_CHARS_CEILING` au plus.

use std::time::Duration;

use domain::limits;

/// Où tourne le modèle : chez nous, ou chez un tiers à qui les données partent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hosting {
    Local,
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    #[error("nom de profil invalide")]
    Name,
    #[error("contexte au-delà du plafond")]
    Context,
    #[error("sortie nulle ou au-delà du plafond")]
    Output,
    #[error("la sortie ne laisse pas assez de place à l'entrée dans le contexte")]
    NoRoomForInput,
    #[error("délai nul ou au-delà du plafond")]
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    name: String,
    hosting: Hosting,
    context_tokens: u32,
    output_tokens: u32,
    timeout: Duration,
}

impl Profile {
    pub fn new(
        name: &str,
        hosting: Hosting,
        context_tokens: u32,
        output_tokens: u32,
        timeout: Duration,
    ) -> Result<Self, ProfileError> {
        let count = name.chars().count();
        if count == 0 || count > limits::AI_PROFILE_NAME_MAX_CHARS || name.chars().any(char::is_control) {
            return Err(ProfileError::Name);
        }
        if context_tokens > limits::AI_CONTEXT_TOKENS_CEILING {
            return Err(ProfileError::Context);
        }
        if output_tokens == 0 || output_tokens > limits::AI_OUTPUT_TOKENS_CEILING {
            return Err(ProfileError::Output);
        }
        let profile = Self { name: name.to_owned(), hosting, context_tokens, output_tokens, timeout };
        if profile.input_tokens() < limits::AI_INPUT_TOKENS_MIN {
            return Err(ProfileError::NoRoomForInput);
        }
        if timeout.is_zero() || timeout > limits::AI_CALL_TIMEOUT_MAX {
            return Err(ProfileError::Timeout);
        }
        Ok(profile)
    }

    /// Le petit modèle local (ADR 0029).
    pub fn local() -> Self {
        Self {
            name: "local".to_owned(),
            hosting: Hosting::Local,
            context_tokens: limits::AI_CONTEXT_TOKENS,
            output_tokens: limits::AI_OUTPUT_TOKENS_MAX,
            timeout: limits::AI_CALL_TIMEOUT_MAX,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn hosting(&self) -> Hosting {
        self.hosting
    }

    pub fn context_tokens(&self) -> u32 {
        self.context_tokens
    }

    /// Jetons de sortie d'un appel, raisonnement compris, au plus.
    pub fn output_tokens(&self) -> u32 {
        self.output_tokens
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn input_tokens(&self) -> u32 {
        let margin = self.context_tokens / limits::AI_CONTEXT_MARGIN_DIVISOR;
        (self.context_tokens - margin).saturating_sub(self.output_tokens)
    }

    /// Consignes et données d'une requête, en caractères au plus.
    pub fn request_max_chars(&self) -> usize {
        self.input_tokens() as usize * limits::AI_TOKEN_WEIGHT
    }

    pub fn question_max_bytes(&self) -> usize {
        self.request_max_chars() / (9 * limits::AI_TOKEN_WEIGHT)
    }

    /// Partie qui ne change pas d'une demande à l'autre : consignes et sommaire. Le reste va à la question et aux fiches.
    pub fn summary_max_chars(&self) -> usize {
        self.request_max_chars() / 4 * 3
    }

    /// Texte à traduire : deux octets par jeton de sortie, pour que la traduction y tienne dans toutes nos écritures.
    pub fn translation_max_bytes(&self) -> usize {
        (self.output_tokens() as usize * 2).min(self.request_max_chars() / (2 * limits::AI_TOKEN_WEIGHT))
    }

    pub fn redact_max_chars(&self) -> usize {
        (self.question_max_bytes() * 4).min(limits::AI_REDACT_CHARS_CEILING)
    }
}
