//! Faux modèle et faux détecteur (tests, simulation) : ils rendent dans l'ordre des réponses écrites d'avance et gardent ce
//! qu'ils ont reçu.

use std::collections::VecDeque;
use std::future::{Future, ready};
use std::sync::Mutex;

use domain::limits;

use crate::detector::{Detection, Detector, DetectorError};
use crate::llm::{ChatReply, ChatRequest, LlmClient, LlmError};

#[derive(Debug, Default)]
struct Script {
    replies: VecDeque<Result<ChatReply, LlmError>>,
    received: Vec<ChatRequest>,
}

#[derive(Debug, Default)]
pub struct ScriptedLlm {
    state: Mutex<Script>,
}

impl ScriptedLlm {
    pub fn new(replies: Vec<Result<ChatReply, LlmError>>) -> Self {
        Self { state: Mutex::new(Script { replies: replies.into(), received: Vec::new() }) }
    }

    /// Requêtes reçues jusqu'ici, dans l'ordre (les `AI_SCRIPTED_REQUESTS_MAX` premières).
    pub fn requests(&self) -> Vec<ChatRequest> {
        self.state.lock().map(|state| state.received.clone()).unwrap_or_default()
    }
}

impl LlmClient for ScriptedLlm {
    /// Plus de réponse écrite (ou verrou empoisonné) : `Unavailable`.
    fn complete(&self, request: &ChatRequest) -> impl Future<Output = Result<ChatReply, LlmError>> + Send {
        let reply = match self.state.lock() {
            Ok(mut state) => {
                if state.received.len() < limits::AI_SCRIPTED_REQUESTS_MAX {
                    state.received.push(request.clone());
                }
                state.replies.pop_front().unwrap_or(Err(LlmError::Unavailable))
            }
            Err(_) => Err(LlmError::Unavailable),
        };
        ready(reply)
    }
}

#[derive(Default)]
struct Readings {
    replies: VecDeque<Result<Vec<Detection>, DetectorError>>,
    received: Vec<String>,
}

/// Faux second filet. Pas de `Debug` : un texte masqué par les règles peut encore porter un nom.
#[derive(Default)]
pub struct ScriptedDetector {
    state: Mutex<Readings>,
}

impl ScriptedDetector {
    pub fn new(replies: Vec<Result<Vec<Detection>, DetectorError>>) -> Self {
        Self { state: Mutex::new(Readings { replies: replies.into(), received: Vec::new() }) }
    }

    /// Textes lus jusqu'ici, dans l'ordre (les `AI_SCRIPTED_REQUESTS_MAX` premiers).
    pub fn texts(&self) -> Vec<String> {
        self.state.lock().map(|state| state.received.clone()).unwrap_or_default()
    }
}

impl Detector for ScriptedDetector {
    /// Plus de réponse écrite (ou verrou empoisonné) : `Unavailable`.
    fn detect(&self, text: &str) -> impl Future<Output = Result<Vec<Detection>, DetectorError>> + Send {
        let reply = match self.state.lock() {
            Ok(mut state) => {
                if state.received.len() < limits::AI_SCRIPTED_REQUESTS_MAX {
                    state.received.push(text.to_owned());
                }
                state.replies.pop_front().unwrap_or(Err(DetectorError::Unavailable))
            }
            Err(_) => Err(DetectorError::Unavailable),
        };
        ready(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Reasoning;
    use crate::profile::Profile;
    use crate::redact::redact;

    #[tokio::test]
    async fn ac_p6_t1_scripted_keeps_bounded_requests() -> Result<(), LlmError> {
        let llm = ScriptedLlm::new(Vec::new());
        let request = ChatRequest::new(
            &Profile::local(),
            "consignes",
            &redact(&Profile::local(), "question", &[])?,
            10,
            Reasoning::Off,
        )?;
        for _ in 0..=limits::AI_SCRIPTED_REQUESTS_MAX {
            assert_eq!(llm.complete(&request).await, Err(LlmError::Unavailable));
        }
        assert_eq!(llm.requests().len(), limits::AI_SCRIPTED_REQUESTS_MAX);
        Ok(())
    }

    #[tokio::test]
    async fn ac_p6_t9_scripted_detector_keeps_bounded_texts() {
        let detector = ScriptedDetector::default();
        for _ in 0..=limits::AI_SCRIPTED_REQUESTS_MAX {
            assert_eq!(detector.detect("a").await, Err(DetectorError::Unavailable));
        }
        assert_eq!(detector.texts().len(), limits::AI_SCRIPTED_REQUESTS_MAX);
    }
}
