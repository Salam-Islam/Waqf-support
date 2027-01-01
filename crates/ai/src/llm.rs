//! Port du modèle de langage (AI §1, ADR 0018) : une requête de texte, une réponse de texte. Aucun outil, aucune action.

use std::fmt;
use std::future::Future;

use domain::limits;

use crate::context::Instructions;
use crate::form::Form;
use crate::profile::{Hosting, Profile};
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
    /// La requête porte un message, même masqué : seule une fiche part ([`crate::form`], ADR 0026).
    #[error("message interdit vers un modèle externe")]
    MessageNotAllowed,
    #[error("budget du jour épuisé")]
    BudgetExhausted,
    #[error("modèle injoignable")]
    Unavailable,
    /// Statut 3xx ou 4xx : adresse, clé, nom du modèle, ou requête plus longue que son contexte.
    #[error("requête refusée par le serveur du modèle : réglages ou taille à revoir")]
    Rejected,
    /// Statut 401 ou 403 : clé fausse, retirée, ou sans droit sur ce modèle.
    #[error("clé d'API refusée par le service")]
    KeyRefused,
    /// Le relais refuse ce nom (ADR 0031) : à autoriser sur le serveur.
    #[error("service absent de la liste du relais")]
    NotOnRelayList,
    #[error("échange avec le modèle interrompu")]
    Interrupted,
    #[error("délai dépassé")]
    Timeout,
    #[error("réponse du modèle trop longue")]
    ReplyTooLarge,
    #[error("réponse du modèle mal formée")]
    Malformed,
    #[error("réponse du modèle coupée (plafond de sortie atteint)")]
    Truncated,
}

/// D'où viennent les données d'une requête.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// Message d'un contact, masqué : modèle local seulement, relu ou non par le second filet.
    Message,
    Form,
    /// La phrase inventée d'un essai ([`crate::trial`]).
    Sample,
}

/// Ce que le modèle doit rendre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Text,
    /// Un mot de chaque liste de [`crate::opinion::FIELDS`].
    Opinion,
    /// Numéros de fiches, de 1 à `last` : la forme est imposée au serveur, et le modèle ne réfléchit pas.
    Numbers {
        last: usize,
    },
}

/// Deuxième tour d'une conversation : ce que le modèle a répondu, puis nos consignes et des sources validées.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FollowUp {
    pub(crate) reply: String,
    pub(crate) instructions: String,
}

/// Requête au modèle : nos consignes (gabarit versionné et sources validées), puis le texte du contact, qui n'entre que
/// masqué (AI §5). Champs lus par les adaptateurs de la crate ; `Debug` ne montre que des longueurs.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatRequest {
    pub(crate) instructions: String,
    pub(crate) data: String,
    pub(crate) max_output_tokens: u32,
    pub(crate) reasoning: Reasoning,
    pub(crate) shape: Shape,
    pub(crate) follow_up: Option<FollowUp>,
    origin: Origin,
}

impl ChatRequest {
    /// `data` n'existe que masqué ([`Redacted`]) ; `max_output_tokens` est ramené entre 1 et la sortie du profil.
    /// Refusé pour un profil externe, qui n'accepte que [`ChatRequest::from_form`] (ADR 0026).
    /// Refus si l'ensemble ne tient pas dans le profil (caractères, et jetons d'entrée estimés à côté de la sortie).
    pub fn new(
        profile: &Profile,
        instructions: &str,
        data: &Redacted,
        max_output_tokens: u32,
        reasoning: Reasoning,
    ) -> Result<Self, LlmError> {
        Self::build(profile, instructions, data.text().to_owned(), Origin::Message, max_output_tokens, reasoning)
    }

    /// Requête dont les données sont une fiche relue : la seule qu'un profil externe accepte. Ses consignes
    /// sont d'un type fermé : nos phrases et des textes publics, jamais un texte venu d'ailleurs (ADR 0031 §4).
    pub fn from_form(
        profile: &Profile,
        instructions: &Instructions,
        form: &Form,
        max_output_tokens: u32,
        reasoning: Reasoning,
    ) -> Result<Self, LlmError> {
        Self::build(profile, instructions.as_str(), form.text(), Origin::Form, max_output_tokens, reasoning)
    }

    /// L'essai d'un service : nos deux phrases, rien d'autre ne peut y entrer.
    pub(crate) fn sample(profile: &Profile, instructions: &'static str, data: &'static str) -> Result<Self, LlmError> {
        let output = profile.output_tokens();
        Self::build(profile, instructions, data.to_owned(), Origin::Sample, output, Reasoning::Off)
    }

    fn build(
        profile: &Profile,
        instructions: &str,
        data: String,
        origin: Origin,
        max_output_tokens: u32,
        reasoning: Reasoning,
    ) -> Result<Self, LlmError> {
        let max_output_tokens = max_output_tokens.clamp(1, profile.output_tokens());
        let (instructions, shape) = (instructions.to_owned(), Shape::Text);
        Self { instructions, data, max_output_tokens, reasoning, shape, follow_up: None, origin }.fitting(profile)
    }

    fn fitting(self, profile: &Profile) -> Result<Self, LlmError> {
        self.allowed(profile.hosting())?;
        let room = profile.context_tokens().saturating_sub(self.max_output_tokens);
        let chars: usize = self.parts().map(|part| part.chars().count()).sum();
        if chars > profile.request_max_chars() || self.input_tokens() > room {
            return Err(LlmError::RequestTooLarge);
        }
        Ok(self)
    }

    pub(crate) fn parts(&self) -> impl Iterator<Item = &str> {
        let next = self.follow_up.iter().flat_map(|next| [next.reply.as_str(), next.instructions.as_str()]);
        [self.instructions.as_str(), self.data.as_str()].into_iter().chain(next)
    }

    /// Impose les deux mots du second avis ([`crate::opinion`]), et rien d'autre.
    #[must_use]
    pub(crate) fn sorting(mut self) -> Self {
        self.shape = Shape::Opinion;
        self
    }

    /// Second avis : sa réponse tient en deux mots de nos listes, jamais un texte à montrer.
    #[must_use]
    pub fn is_opinion(&self) -> bool {
        self.shape == Shape::Opinion
    }

    /// La même requête, qui n'attend que des numéros de fiches, de 1 à `last` (ADR 0029, étape 1).
    #[must_use]
    pub(crate) fn choosing(mut self, last: usize) -> Self {
        self.shape = Shape::Numbers { last };
        self
    }

    /// La suite de cette conversation : `reply`, déjà relue, puis `instructions`, nos consignes et des sources validées. Le
    /// début ne change pas : un serveur qui le garde en mémoire ne le relit pas.
    pub(crate) fn followed_by(
        mut self,
        profile: &Profile,
        reply: &str,
        instructions: String,
    ) -> Result<Self, LlmError> {
        self.shape = Shape::Text;
        self.max_output_tokens = profile.output_tokens();
        self.follow_up = Some(FollowUp { reply: reply.to_owned(), instructions });
        self.fitting(profile)
    }

    /// Refus si le modèle est externe et que la requête porte un message : vérifié ici et par l'adaptateur, car une requête
    /// faite pour le modèle local peut lui être donnée.
    pub(crate) fn allowed(&self, hosting: Hosting) -> Result<(), LlmError> {
        match (hosting, self.origin) {
            (Hosting::Local, _) | (Hosting::External, Origin::Form | Origin::Sample) => Ok(()),
            (Hosting::External, Origin::Message) => Err(LlmError::MessageNotAllowed),
        }
    }

    /// Le message masqué qui part.
    #[must_use]
    pub fn data(&self) -> &str {
        &self.data
    }

    /// Tout ce qui part, dans l'ordre, pour le montrer tel quel (ADR 0031 §4).
    #[must_use]
    pub fn text(&self) -> String {
        self.parts().collect::<Vec<_>>().join("\n\n")
    }

    /// Jetons d'entrée, estimés avec prudence (`AI_BYTES_PER_TOKEN`) : ce que le budget réserve avant l'appel.
    #[must_use]
    pub fn input_tokens(&self) -> u32 {
        let bytes: usize = self.parts().map(str::len).sum();
        u32::try_from(bytes.div_ceil(limits::AI_BYTES_PER_TOKEN)).unwrap_or(u32::MAX)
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
            .field("follow_up", &self.follow_up.is_some())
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
    use crate::profile::Profile;
    use crate::redact::redact;

    /// Audit du 22 déc. 2026 (A1) : consignes, données et sortie tiennent ensemble dans le contexte du modèle, sinon la
    /// requête est refusée ici, avec la vraie raison, au lieu d'un refus du serveur.
    #[test]
    fn ac_p6_t1_request_fits_model_context() -> Result<(), LlmError> {
        let data = redact(&Profile::local(), "", &[])?;
        let new =
            |text: &str, output| ChatRequest::new(&Profile::local(), text, &data, output, Reasoning::On).map(|_| ());
        // En lettres latines, la borne en caractères suffit, avec la sortie la plus longue.
        assert_eq!(new(&"a".repeat(limits::AI_REQUEST_MAX_CHARS), limits::AI_OUTPUT_TOKENS_MAX), Ok(()));
        // En arabe (deux octets par lettre), la place manque plus tôt ; une sortie plus courte en rend.
        let room = (limits::AI_CONTEXT_TOKENS - limits::AI_OUTPUT_TOKENS_MAX) as usize * limits::AI_BYTES_PER_TOKEN / 2;
        assert_eq!(new(&"م".repeat(room), limits::AI_OUTPUT_TOKENS_MAX), Ok(()));
        assert_eq!(new(&"م".repeat(room + 1), limits::AI_OUTPUT_TOKENS_MAX), Err(LlmError::RequestTooLarge));
        assert_eq!(new(&"م".repeat(room + 1), limits::AI_OUTPUT_TOKENS_MAX - 1), Ok(()));
        // Les données comptent comme les consignes.
        let data = redact(&Profile::local(), "مم", &[])?;
        let full =
            ChatRequest::new(&Profile::local(), &"م".repeat(room), &data, limits::AI_OUTPUT_TOKENS_MAX, Reasoning::On);
        assert_eq!(full, Err(LlmError::RequestTooLarge));
        Ok(())
    }

    #[test]
    fn ac_p6_t1_request_bounded_and_debug_without_content() -> Result<(), LlmError> {
        let data = redact(&Profile::local(), "Bonjour, mon écran est noir", &[])?;
        let request = ChatRequest::new(&Profile::local(), "consignes", &data, 0, Reasoning::On)?;
        assert_eq!(request.max_output_tokens, 1);
        let request = ChatRequest::new(&Profile::local(), "consignes", &data, u32::MAX, Reasoning::Off)?;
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
        assert_eq!(
            ChatRequest::new(&Profile::local(), &long, &data, 10, Reasoning::On),
            Err(LlmError::RequestTooLarge)
        );
        Ok(())
    }
}
