//! Port du modèle de langage (AI §1, ADR 0018) : une requête de texte, une réponse de texte. Aucun outil, aucune action.

use std::fmt;
use std::future::Future;

use domain::limits;

use crate::redact::Redacted;

/// Raisonnement du modèle avant sa réponse : toujours dit explicitement (certains modèles l'activent par défaut).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reasoning {
    On,
    Off,
}

/// Erreurs d'un appel au modèle. Aucune ne porte de contenu (ni consigne, ni ticket, ni réponse).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LlmError {
    #[error("requête trop longue")]
    RequestTooLarge,
    #[error("budget du jour épuisé")]
    BudgetExhausted,
    #[error("modèle injoignable")]
    Unavailable,
    #[error("délai dépassé")]
    Timeout,
    #[error("réponse du modèle trop longue")]
    ReplyTooLarge,
    #[error("réponse du modèle mal formée")]
    Malformed,
    #[error("réponse du modèle coupée (plafond de sortie atteint)")]
    Truncated,
}

/// Requête au modèle : nos consignes (gabarit versionné et sources validées), puis le texte du contact, qui n'entre que
/// masqué (AI §5). Champs lus par les adaptateurs de la crate ; `Debug` ne montre que des longueurs.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatRequest {
    pub(crate) instructions: String,
    pub(crate) data: String,
    pub(crate) max_output_tokens: u32,
    pub(crate) reasoning: Reasoning,
}

impl ChatRequest {
    /// `data` n'existe que masqué ([`Redacted`]) ; `max_output_tokens` est ramené entre 1 et `AI_OUTPUT_TOKENS_MAX`.
    pub fn new(
        instructions: &str,
        data: &Redacted,
        max_output_tokens: u32,
        reasoning: Reasoning,
    ) -> Result<Self, LlmError> {
        if instructions.chars().count() + data.text().chars().count() > limits::AI_REQUEST_MAX_CHARS {
            return Err(LlmError::RequestTooLarge);
        }
        Ok(Self {
            instructions: instructions.to_owned(),
            data: data.text().to_owned(),
            max_output_tokens: max_output_tokens.clamp(1, limits::AI_OUTPUT_TOKENS_MAX),
            reasoning,
        })
    }

    /// Même requête, plafond de sortie abaissé (jamais relevé, au moins 1) : le budget du jour peut le réduire.
    #[must_use]
    pub fn capped(mut self, max_output_tokens: u32) -> Self {
        self.max_output_tokens = self.max_output_tokens.min(max_output_tokens.max(1));
        self
    }
}

impl fmt::Debug for ChatRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatRequest")
            .field("instructions_chars", &self.instructions.chars().count())
            .field("data_chars", &self.data.chars().count())
            .field("max_output_tokens", &self.max_output_tokens)
            .field("reasoning", &self.reasoning)
            .finish()
    }
}

/// Réponse du modèle : le texte final (sans le raisonnement) et les jetons comptés par le serveur. `Debug` ne montre
/// que des longueurs.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatReply {
    pub text: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

impl fmt::Debug for ChatReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatReply")
            .field("text_chars", &self.text.chars().count())
            .field("input_tokens", &self.input_tokens)
            .field("output_tokens", &self.output_tokens)
            .finish()
    }
}

/// Port vers un modèle de langage. Adaptateurs : [`crate::openai::OpenAiCompatible`], [`crate::scripted::ScriptedLlm`].
pub trait LlmClient {
    fn complete(&self, request: &ChatRequest) -> impl Future<Output = Result<ChatReply, LlmError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::redact;

    #[test]
    fn ac_p6_t1_request_bounded_and_debug_without_content() -> Result<(), LlmError> {
        let data = redact("Bonjour, mon écran est noir", &[])?;
        let request = ChatRequest::new("consignes", &data, 0, Reasoning::On)?;
        assert_eq!(request.max_output_tokens, 1);
        let request = ChatRequest::new("consignes", &data, u32::MAX, Reasoning::Off)?;
        assert_eq!(request.max_output_tokens, limits::AI_OUTPUT_TOKENS_MAX);
        let shown = format!("{request:?}");
        assert!(
            !shown.contains("écran") && shown.contains("ChatRequest") && shown.contains("data_chars: 27"),
            "{shown}"
        );
        let reply = ChatReply { text: "Réponse secrète".into(), input_tokens: 1, output_tokens: 2 };
        let shown = format!("{reply:?}");
        assert!(!shown.contains("secrète") && shown.contains("text_chars: 15"), "{shown}");
        let long = "a".repeat(limits::AI_REQUEST_MAX_CHARS);
        assert_eq!(ChatRequest::new(&long, &data, 10, Reasoning::On), Err(LlmError::RequestTooLarge));
        Ok(())
    }
}
