//! Essai d'un service extérieur (P6-T11e2, ADR 0031 §4) : deux phrases inventées, toujours les mêmes, à travers le relais.

use domain::ai_service::{ApiKey, KnownService, ModelName, ServiceAddress};
use domain::limits;

use crate::llm::{ChatRequest, LlmClient, LlmError};
use crate::openai::{ConfigError, Dialect, Endpoint, OpenAiCompatible, OutputLimit, Reach, Relay, Thinking};
use crate::profile::{Hosting, Profile, ProfileError};

const INSTRUCTIONS: &str = "Ceci est un essai de connexion. Réponds par un seul mot.";
const SENTENCE: &str = "Bonjour";

#[derive(Debug, thiserror::Error)]
pub enum TrialError {
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Model(#[from] LlmError),
}

fn profile() -> Result<Profile, ProfileError> {
    let (context, output) = (limits::AI_CONTEXT_TOKENS, limits::AI_TEST_OUTPUT_TOKENS);
    Profile::new("essai", Hosting::External, context, output, limits::AI_TEST_TIMEOUT)
}

/// Envoie l'essai au service. Le texte de la réponse n'est ni rendu ni gardé.
pub async fn run(relay: Relay, address: &ServiceAddress, model: &ModelName, key: &ApiKey) -> Result<(), TrialError> {
    let profile = profile()?;
    let client = connect(relay, address, model, key, &profile)?;
    Ok(ask(&client, &profile).await?)
}

/// Le service enregistré, joint par le relais, au format qu'il attend.
pub fn connect(
    relay: Relay,
    address: &ServiceAddress,
    model: &ModelName,
    key: &ApiKey,
    profile: &Profile,
) -> Result<OpenAiCompatible, ConfigError> {
    let endpoint = Endpoint::parse(&address.to_string())?;
    let key = Some(key.expose().to_owned());
    OpenAiCompatible::new(profile, endpoint, model.as_str(), key, Reach::Relay(relay), dialect(address))
}

/// Le format commun, avec le champ de limite que ce service attend.
fn dialect(address: &ServiceAddress) -> Dialect {
    let completion = KnownService::of(address).is_some_and(|known| known.completion_tokens);
    let output_limit = if completion { OutputLimit::MaxCompletionTokens } else { OutputLimit::MaxTokens };
    Dialect { thinking: Thinking::NotSent, output_limit }
}

async fn ask<C: LlmClient>(client: &C, profile: &Profile) -> Result<(), LlmError> {
    let reply = client.complete(&ChatRequest::sample(profile, INSTRUCTIONS, SENTENCE)?).await?;
    if reply.text.trim().is_empty() { Err(LlmError::Malformed) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ChatReply;
    use crate::scripted::ScriptedLlm;

    #[tokio::test]
    async fn ac_p6_t11_test_sends_only_the_fixed_sentence() -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile()?;
        let says = |text: &str| Ok(ChatReply { text: text.to_owned(), input_tokens: 9, output_tokens: 1 });
        let client = ScriptedLlm::new(vec![says("Bonjour"), says(" "), Err(LlmError::KeyRefused)]);
        assert_eq!(ask(&client, &profile).await, Ok(()));
        assert_eq!(ask(&client, &profile).await, Err(LlmError::Malformed), "une réponse vide n'est pas une réussite");
        assert_eq!(ask(&client, &profile).await, Err(LlmError::KeyRefused));
        let sent = client.requests();
        assert_eq!(sent.len(), 3);
        for request in sent {
            assert_eq!(request.parts().collect::<Vec<_>>(), [INSTRUCTIONS, SENTENCE]);
            assert_eq!(request.max_output_tokens, limits::AI_TEST_OUTPUT_TOKENS);
        }
        Ok(())
    }

    #[test]
    fn ac_p6_t11_service_gets_the_output_field_it_expects() -> Result<(), Box<dyn std::error::Error>> {
        for (address, expected) in [
            ("https://api.openai.com/v1", OutputLimit::MaxCompletionTokens),
            ("https://api.eu.mistral.ai/v1", OutputLimit::MaxTokens),
            ("https://api.example.org/v1", OutputLimit::MaxTokens),
        ] {
            let dialect = dialect(&ServiceAddress::parse(address)?);
            assert_eq!(dialect, Dialect { thinking: Thinking::NotSent, output_limit: expected }, "{address}");
        }
        Ok(())
    }
}
