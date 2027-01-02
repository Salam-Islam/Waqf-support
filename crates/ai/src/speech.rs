//! La voix en texte (P1-T25d, ADR 0021 et 0030) : un port, [`Transcriber`], et un seul adaptateur au format d'OpenAI,
//! `POST {base}/audio/transcriptions` en `multipart/form-data`. Un serveur local, un serveur dédié ou une API ne diffèrent que par
//! l'adresse, le modèle, la clé et les noms de champs de [`Fields`]. Ni la voix ni le texte ne sont journalisés.

use std::time::Duration;

use domain::Locale;
use domain::limits::VOICE_HINTS_MAX_CHARS;
use domain::voice::Clip;
use serde_json::Value;

use crate::llm::LlmError;
use crate::openai::{ConfigError, Endpoint, Reach, Server, accepted};
use crate::profile::Hosting;

/// Un modèle qui met une voix par écrit.
pub trait Transcriber {
    /// `hints` : des mots attendus, jamais le nom d'un contact.
    fn transcribe(
        &self,
        clip: &Clip,
        lang: &Locale,
        hints: &str,
    ) -> impl Future<Output = Result<String, LlmError>> + Send;
}

/// Le nom des deux champs qui changent d'un serveur à l'autre ; `None` : ce serveur n'en veut pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fields {
    pub language: Option<&'static str>,
    pub hints: Option<&'static str>,
}

impl Fields {
    /// whisper.cpp, vLLM et la plupart des serveurs libres.
    pub const COMMON: Self = Self { language: Some("language"), hints: Some("prompt") };
}

#[derive(Debug)]
pub struct Transcriptions {
    server: Server,
    fields: Fields,
}

impl Transcriptions {
    /// `place` : où tourne le modèle, et l'attente au plus.
    pub fn new(
        place: (Hosting, Duration),
        endpoint: Endpoint,
        model: &str,
        api_key: Option<String>,
        reach: Reach,
        fields: Fields,
    ) -> Result<Self, ConfigError> {
        Ok(Self { server: Server::new(place, endpoint, model, api_key, reach)?, fields })
    }

    fn body(&self, clip: &Clip, lang: &Locale, hints: &str) -> Vec<u8> {
        // Une ligne par champ : un saut de ligne ne peut pas en ouvrir un autre.
        // Trop longs, les mots attendus perdent leur début : l'appelant met les plus utiles à la fin, comme le modèle les garde.
        let over = hints.chars().count().saturating_sub(VOICE_HINTS_MAX_CHARS);
        let hints: String = hints.chars().skip(over).map(|c| if c.is_control() { ' ' } else { c }).collect();
        let texts = [
            (Some("model"), self.server.model.as_str()),
            (self.fields.language, lang.as_str()),
            (self.fields.hints.filter(|_| !hints.is_empty()), &hints),
        ];
        let mut body = Vec::with_capacity(clip.as_bytes().len() + 2_048);
        for (name, text) in texts.into_iter().filter_map(|(name, text)| Some((name?, text))) {
            let head = format!("--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"{name}\"\r\n\r\n{text}\r\n");
            body.extend(head.into_bytes());
        }
        let head = "content-disposition: form-data; name=\"file\"; filename=\"ordre.wav\"\r\ncontent-type: audio/wav";
        body.extend(format!("--{BOUNDARY}\r\n{head}\r\n\r\n").into_bytes());
        body.extend(clip.as_bytes());
        body.extend(format!("\r\n--{BOUNDARY}--\r\n").into_bytes());
        body
    }
}

/// Sépare les champs. Un son qui la porterait est refusé, pour ne jamais être coupé là.
const BOUNDARY: &str = "waqf-4f1c9a7e2b6d4830a5c7";

impl Transcriber for Transcriptions {
    async fn transcribe(&self, clip: &Clip, lang: &Locale, hints: &str) -> Result<String, LlmError> {
        if clip.as_bytes().windows(BOUNDARY.len()).any(|bytes| bytes == BOUNDARY.as_bytes()) {
            return Err(LlmError::Malformed);
        }
        let form = format!("multipart/form-data; boundary={BOUNDARY}");
        let call = self.server.post("/audio/transcriptions", &form, self.body(clip, lang, hints));
        let (status, body) = tokio::time::timeout(self.server.timeout, call).await.map_err(|_| LlmError::Timeout)??;
        accepted(status)?;
        let json: Value = serde_json::from_slice(&body).map_err(|_| LlmError::Malformed)?;
        json.get("text").and_then(Value::as_str).map(str::to_owned).ok_or(LlmError::Malformed)
    }
}
