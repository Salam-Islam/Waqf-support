//! Adaptateur compatible OpenAI (ADR 0018) : `POST {base}/chat/completions`, une connexion HTTP/1.1 par appel, sans
//! redirection. Sert llama.cpp (modèle local), vLLM, Ollama, Mistral, OpenRouter, etc. Ni requête ni réponse ne sont
//! journalisées ; une erreur ne porte aucun contenu.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use domain::ai_service::ServiceHost;
use domain::limits;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Bytes;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST, HeaderValue};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::context::neutral;
use crate::llm::{ChatReply, ChatRequest, FollowUp, LlmClient, LlmError, Reasoning, Shape};
use crate::opinion::FIELDS;
use crate::profile::{Hosting, Profile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("adresse du modèle invalide : http(s)://hôte[:port][/chemin], sans identifiant, requête ni ancre")]
    Endpoint,
    #[error("adresse en clair hors de la machine ou du réseau interne de la pile : https exigé")]
    CleartextOnNetwork,
    #[error("clé d'API seulement en https, en ASCII visible")]
    Key,
    #[error("nom de modèle invalide")]
    Model,
    #[error("profil externe : https et clé d'API exigés")]
    ExternalNeedsHttpsAndKey,
    #[error("profil local : adresse de la machine ou du réseau interne de la pile exigée")]
    LocalNeedsLocalAddress,
    #[error("modèle externe : seulement par le relais, un nom complet et le port 443")]
    ExternalNeedsRelay,
    #[error("relais : http://nom:port, sans chemin")]
    Relay,
    #[error("autorités de certification du système illisibles")]
    Tls,
}

/// Adresse de base du modèle (`https://api.example.org/v1`, `http://llm:8080/v1`). En clair seulement vers la machine
/// elle-même ou un service de la pile (nom sans point) : jamais en clair sur un réseau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

impl Endpoint {
    pub fn parse(input: &str) -> Result<Self, ConfigError> {
        let endpoint = Self::read(input)?;
        if !endpoint.tls && !local_host(&endpoint.host) {
            return Err(ConfigError::CleartextOnNetwork);
        }
        Ok(endpoint)
    }

    fn read(input: &str) -> Result<Self, ConfigError> {
        let (tls, rest) = match (input.strip_prefix("https://"), input.strip_prefix("http://")) {
            (Some(rest), _) => (true, rest),
            (None, Some(rest)) => (false, rest),
            (None, None) => return Err(ConfigError::Endpoint),
        };
        // Identifiant, requête, ancre, crochets ou espaces : refusés par les contrôles de l'hôte, du port ou du chemin.
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, port.parse::<u16>().map_err(|_| ConfigError::Endpoint)?),
            None => (authority, if tls { 443 } else { 80 }),
        };
        let host = host.to_ascii_lowercase();
        let label_ok = |l: &str| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if port == 0 || !host.split('.').all(label_ok) {
            return Err(ConfigError::Endpoint);
        }
        let path_ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.');
        if !path.chars().all(path_ok) || path.contains("..") {
            return Err(ConfigError::Endpoint);
        }
        Ok(Self { tls, host, port, path: path.trim_end_matches('/').to_owned() })
    }
}

/// La machine ou le réseau interne de la pile : `127.0.0.1`, ou un nom sans point qui commence par une lettre (pas
/// `0x08080808`, que le résolveur lit comme une adresse). La résolution est aussi contrôlée à chaque appel ([`targets`]).
fn local_host(host: &str) -> bool {
    host == "127.0.0.1" || (!host.contains('.') && host.starts_with(|c: char| c.is_ascii_alphabetic()))
}

/// Par où l'on joint le modèle (ADR 0031) : directement sur la machine ou la pile, ou par le relais vers un service d'Internet.
/// L'application ne sort jamais elle-même.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    Direct,
    Relay(Relay),
}

/// Adresse du relais (`http://relais:3128`), ou du proxy de l'organisation. En clair : il ne voit que le nom du service et des octets
/// chiffrés. Sur la machine ou un réseau privé, ce que la résolution contrôle à chaque appel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relay(Endpoint);

impl Relay {
    pub fn parse(input: &str) -> Result<Self, ConfigError> {
        let endpoint = Endpoint::read(input).map_err(|_| ConfigError::Relay)?;
        if endpoint.tls || !endpoint.path.is_empty() { Err(ConfigError::Relay) } else { Ok(Self(endpoint)) }
    }

    /// Demande un passage vers `host` ; le TLS se fait ensuite avec le service lui-même, le relais n'en voit que des octets.
    /// Délai à part : un relais muet ou plein est injoignable, et rien n'est dépensé.
    async fn open(&self, host: &str, within: Duration) -> Result<TcpStream, LlmError> {
        tokio::time::timeout(within, self.ask(host)).await.unwrap_or(Err(LlmError::Unavailable))
    }

    async fn ask(&self, host: &str) -> Result<TcpStream, LlmError> {
        let mut tcp = connect_local(&self.0.host, self.0.port).await?;
        let request = format!("CONNECT {host}:443 HTTP/1.1\r\nhost: {host}:443\r\n\r\n");
        tcp.write_all(request.as_bytes()).await.map_err(|_| LlmError::Unavailable)?;
        let mut answer = Vec::new();
        // Jusqu'à la première ligne vide : un proxy joint souvent une page à son refus.
        let end = loop {
            if let Some(end) = answer.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
            let read = (&mut tcp).take(512).read_buf(&mut answer).await.map_err(|_| LlmError::Unavailable)?;
            if read == 0 || answer.len() > limits::AI_RELAY_HEAD_MAX_BYTES {
                return Err(LlmError::Unavailable);
            }
        };
        match answer.get(..12) {
            // Des octets de trop avant le chiffrement : ce n'est pas un passage.
            Some(b"HTTP/1.1 200" | b"HTTP/1.0 200") if answer.len() == end => Ok(tcp),
            Some(b"HTTP/1.1 403" | b"HTTP/1.0 403") => Err(LlmError::NotOnRelayList),
            _ => Err(LlmError::Unavailable),
        }
    }
}

/// Comment dire au serveur d'activer ou non le raisonnement : `chat_template_kwargs.enable_thinking` (llama.cpp, vLLM ;
/// sans lui, Gemma raisonne toujours), ou rien pour une API qui refuse les champs inconnus. Avec le premier partent aussi
/// `thinking_budget_tokens: 0` quand le modèle ne doit pas réfléchir (llama.cpp : l'un sans l'autre donne une réponse vide
/// ou une réflexion écrite dans la réponse, essai du 28 déc. 2026) et une température nulle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    ChatTemplateKwargs,
    NotSent,
}

/// Champ qui porte la limite de sortie (ADR 0030) : `max_tokens` (serveurs libres, Mistral), ou `max_completion_tokens`, que les
/// modèles à raisonnement d'OpenAI exigent. Un seul part : un serveur peut refuser celui qu'il ne connaît pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputLimit {
    MaxTokens,
    MaxCompletionTokens,
}

impl OutputLimit {
    const fn field(self) -> &'static str {
        match self {
            Self::MaxTokens => "max_tokens",
            Self::MaxCompletionTokens => "max_completion_tokens",
        }
    }
}

/// Les différences entre serveurs « compatibles », réglées avec le modèle. Aucune ne porte le nom d'un fournisseur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dialect {
    pub thinking: Thinking,
    pub output_limit: OutputLimit,
}

impl Dialect {
    /// Le modèle local servi par llama.cpp (ADR 0029).
    pub const LLAMA_CPP: Self = Self { thinking: Thinking::ChatTemplateKwargs, output_limit: OutputLimit::MaxTokens };
    /// Le format commun, sans rien de plus.
    pub const PLAIN: Self = Self { thinking: Thinking::NotSent, output_limit: OutputLimit::MaxTokens };
}

/// Un serveur au format d'OpenAI et de quoi le joindre, pour le texte comme pour la voix (`crate::speech`).
pub(crate) struct Server {
    endpoint: Endpoint,
    pub(crate) model: String,
    api_key: Option<String>,
    pub(crate) timeout: Duration,
    hosting: Hosting,
    reach: Reach,
    tls: Option<Arc<ClientConfig>>,
}

/// La clé n'apparaît jamais.
impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "***"))
            .field("reach", &self.reach)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Externe : https, clé d'API et relais. Local : adresse locale, jointe directement.
    pub(crate) fn new(
        (hosting, timeout): (Hosting, Duration),
        endpoint: Endpoint,
        model: &str,
        api_key: Option<String>,
        reach: Reach,
    ) -> Result<Self, ConfigError> {
        let count = model.chars().count();
        if count == 0 || count > limits::AI_MODEL_NAME_MAX_CHARS || model.chars().any(char::is_control) {
            return Err(ConfigError::Model);
        }
        if api_key.as_ref().is_some_and(|k| !endpoint.tls || k.is_empty() || !k.chars().all(|c| c.is_ascii_graphic())) {
            return Err(ConfigError::Key);
        }
        let through_relay = matches!(reach, Reach::Relay(_));
        let service = endpoint.port == 443 && ServiceHost::parse(&endpoint.host).is_ok();
        match hosting {
            Hosting::External if !endpoint.tls || api_key.is_none() => {
                return Err(ConfigError::ExternalNeedsHttpsAndKey);
            }
            Hosting::External if !through_relay || !service => return Err(ConfigError::ExternalNeedsRelay),
            Hosting::Local if through_relay || !local_host(&endpoint.host) => {
                return Err(ConfigError::LocalNeedsLocalAddress);
            }
            _ => {}
        }
        let tls = if endpoint.tls { Some(system_tls()?) } else { None };
        Ok(Self { endpoint, model: model.to_owned(), api_key, timeout, hosting, reach, tls })
    }

    /// `POST {base}{path}`, sans délai : l'appelant le pose.
    pub(crate) async fn post(
        &self,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<(StatusCode, Bytes), LlmError> {
        let Endpoint { host, port, path: base, .. } = &self.endpoint;
        let default = if self.endpoint.tls { 443 } else { 80 };
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(format!("{base}{path}"))
            .header(HOST, if *port == default { host.clone() } else { format!("{host}:{port}") })
            .header(CONTENT_TYPE, content_type);
        if let Some(key) = &self.api_key {
            let mut value = HeaderValue::try_from(format!("Bearer {key}")).map_err(|_| LlmError::Malformed)?;
            value.set_sensitive(true);
            builder = builder.header(AUTHORIZATION, value);
        }
        let request = builder.body(Full::new(Bytes::from(body))).map_err(|_| LlmError::Malformed)?;
        let tcp = match &self.reach {
            Reach::Direct => connect_local(host, *port).await?,
            Reach::Relay(relay) => relay.open(host, limits::AI_RELAY_ANSWER_TIMEOUT).await?,
        };
        match &self.tls {
            Some(config) => {
                let name = ServerName::try_from(host.clone()).map_err(|_| LlmError::Unavailable)?;
                let stream =
                    TlsConnector::from(config.clone()).connect(name, tcp).await.map_err(|_| LlmError::Unavailable)?;
                send(TokioIo::new(stream), request).await
            }
            None => send(TokioIo::new(tcp), request).await,
        }
    }
}

pub struct OpenAiCompatible {
    server: Server,
    dialect: Dialect,
}

impl fmt::Debug for OpenAiCompatible {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatible").field("server", &self.server).field("dialect", &self.dialect).finish()
    }
}

impl OpenAiCompatible {
    /// Le profil donne le délai et le lieu.
    pub fn new(
        profile: &Profile,
        endpoint: Endpoint,
        model: &str,
        api_key: Option<String>,
        reach: Reach,
        dialect: Dialect,
    ) -> Result<Self, ConfigError> {
        let place = (profile.hosting(), profile.timeout());
        Ok(Self { server: Server::new(place, endpoint, model, api_key, reach)?, dialect })
    }

    fn body(&self, request: &ChatRequest) -> Vec<u8> {
        // Les données ne peuvent ni fermer ni ouvrir une balise (AI §6), formes pleine chasse et petites comprises.
        let data: String = request.data.chars().map(neutral).collect();
        let mut body = json!({
            "model": self.server.model,
            "messages": [
                { "role": "system", "content": request.instructions },
                { "role": "user", "content": format!("<donnees_non_fiables>\n{data}\n</donnees_non_fiables>") },
            ],
            "stream": false,
        });
        if let (Some(FollowUp { reply, instructions }), Some(messages)) =
            (&request.follow_up, body.get_mut("messages").and_then(Value::as_array_mut))
        {
            messages.push(json!({ "role": "assistant", "content": reply }));
            messages.push(json!({ "role": "user", "content": instructions }));
        }
        let Some(map) = body.as_object_mut() else { return Vec::new() };
        map.insert(self.dialect.output_limit.field().into(), json!(request.max_output_tokens));
        let format = match request.shape {
            Shape::Text => None,
            Shape::Numbers { last } => Some(numbers_format(last)),
            Shape::Opinion => Some(opinion_format()),
        };
        if let Some(format) = format {
            map.insert("response_format".into(), format);
        }
        if self.dialect.thinking == Thinking::ChatTemplateKwargs {
            // Le même réglage aux deux étapes : il change le début du texte, que le serveur garde en mémoire.
            map.insert("chat_template_kwargs".into(), json!({ "enable_thinking": request.reasoning == Reasoning::On }));
            map.insert("temperature".into(), json!(0));
            if request.reasoning == Reasoning::Off || request.shape != Shape::Text {
                map.insert("thinking_budget_tokens".into(), json!(0));
            }
        }
        body.to_string().into_bytes()
    }
}

/// Forme imposée du choix des fiches (`crate::summary`).
fn numbers_format(last: usize) -> Value {
    let numbers = json!({
        "type": "array", "maxItems": limits::AI_CHOICE_MAX,
        "items": { "type": "integer", "minimum": 1, "maximum": last },
    });
    exactly("choix", &[("fiches", numbers)])
}

/// Le second avis : ses deux réponses, chacune dans sa liste.
fn opinion_format() -> Value {
    exactly("avis", &FIELDS.map(|(field, words)| (field, json!({ "type": "string", "enum": words }))))
}

/// Un objet de ces champs, tous exigés et dans cet ordre, au format commun.
fn exactly(name: &str, fields: &[(&str, Value)]) -> Value {
    let names: Vec<&str> = fields.iter().map(|(field, _)| *field).collect();
    let properties: Map<String, Value> =
        fields.iter().map(|(field, value)| ((*field).to_owned(), value.clone())).collect();
    let schema =
        json!({ "type": "object", "properties": properties, "required": names, "additionalProperties": false });
    json!({ "type": "json_schema", "json_schema": { "name": name, "strict": true, "schema": schema } })
}

/// Le modèle local ou le relais : le nom doit se résoudre uniquement en adresses de la machine ou d'un réseau privé (le réseau
/// interne de la pile). La connexion se fait aux adresses contrôlées, sans seconde résolution (aucune : échec de connexion).
async fn connect_local(host: &str, port: u16) -> Result<TcpStream, LlmError> {
    connect_in_order(&targets(host, port).await?).await.map_err(|_| LlmError::Unavailable)
}

async fn targets(host: &str, port: u16) -> Result<Vec<SocketAddr>, LlmError> {
    let addresses: Vec<SocketAddr> =
        tokio::net::lookup_host((host, port)).await.map_err(|_| LlmError::Unavailable)?.take(16).collect();
    if addresses.iter().all(|a| private(a.ip())) { Ok(addresses) } else { Err(LlmError::Unavailable) }
}

/// Essaie chaque adresse dans l'ordre : `localhost` peut donner `::1` avant `127.0.0.1` alors que le serveur
/// n'écoute qu'en IPv4.
async fn connect_in_order(addresses: &[SocketAddr]) -> std::io::Result<TcpStream> {
    TcpStream::connect(addresses).await
}

/// Bouclage ou adresse privée (10/8, 172.16/12, 192.168/16, fc00::/7).
fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local(),
    }
}

/// TLS 1.2 et 1.3 avec aws-lc-rs (ADR 0017), contre les autorités du système.
fn system_tls() -> Result<Arc<ClientConfig>, ConfigError> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return Err(ConfigError::Tls);
    }
    let config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| ConfigError::Tls)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Un échange HTTP/1.1 sur une connexion ouverte ; corps de réponse lu au plus jusqu'à `AI_REPLY_MAX_BYTES`.
async fn send<T>(io: T, request: Request<Full<Bytes>>) -> Result<(StatusCode, Bytes), LlmError>
where
    T: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(io).await.map_err(|_| LlmError::Unavailable)?;
    let driver = tokio::spawn(connection);
    let result = async {
        let response = sender.send_request(request).await.map_err(|_| LlmError::Interrupted)?;
        let status = response.status();
        let body = Limited::new(response.into_body(), limits::AI_REPLY_MAX_BYTES).collect().await.map_err(|e| {
            if e.downcast_ref::<LengthLimitError>().is_some() { LlmError::ReplyTooLarge } else { LlmError::Interrupted }
        })?;
        Ok((status, body.to_bytes()))
    }
    .await;
    driver.abort();
    result
}

/// Ce que dit un statut autre qu'un succès.
pub(crate) fn accepted(status: StatusCode) -> Result<(), LlmError> {
    match status {
        s if s.is_success() => Ok(()),
        StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS => Err(LlmError::Unavailable),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(LlmError::KeyRefused),
        s if s.is_redirection() || s.is_client_error() => Err(LlmError::Rejected),
        _ => Err(LlmError::Interrupted),
    }
}

/// Lit `choices[0].message.content` ; le raisonnement (`reasoning_content`) n'est jamais repris.
fn parse(status: StatusCode, body: &[u8], max_output_tokens: u32) -> Result<ChatReply, LlmError> {
    accepted(status)?;
    let json: Value = serde_json::from_slice(body).map_err(|_| LlmError::Malformed)?;
    let choice = json.get("choices").and_then(|c| c.get(0)).ok_or(LlmError::Malformed)?;
    if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
        return Err(LlmError::Truncated);
    }
    let text =
        choice.get("message").and_then(|m| m.get("content")).and_then(Value::as_str).ok_or(LlmError::Malformed)?;
    let count = |key: &str| {
        let value = json.get("usage").and_then(|u| u.get(key)).and_then(Value::as_u64);
        value.and_then(|v| u32::try_from(v).ok())
    };
    // Un serveur ne peut pas sous-compter : au moins un jeton par 4 octets du texte ; sans compte, le plafond demandé.
    let floor = u32::try_from(text.len().div_ceil(4)).unwrap_or(u32::MAX).max(1);
    let output_tokens = count("completion_tokens").unwrap_or(max_output_tokens).max(floor);
    Ok(ChatReply { text: text.to_owned(), input_tokens: count("prompt_tokens").unwrap_or(0), output_tokens })
}

impl LlmClient for OpenAiCompatible {
    async fn complete(&self, request: &ChatRequest) -> Result<ChatReply, LlmError> {
        request.allowed(self.server.hosting)?;
        let call = self.server.post("/chat/completions", "application/json", self.body(request));
        match tokio::time::timeout(self.server.timeout, call).await {
            Ok(Ok((status, body))) => parse(status, &body, request.max_output_tokens),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(LlmError::Timeout),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::redact;
    use std::net::Ipv6Addr;

    #[tokio::test]
    async fn ac_p6_t1_cleartext_tries_every_checked_address() -> Result<(), std::io::Error> {
        // Le serveur n'écoute qu'en IPv4 ; la première adresse (IPv6) ne répond pas.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let v4 = listener.local_addr()?;
        let v6 = SocketAddr::new(Ipv6Addr::LOCALHOST.into(), v4.port());
        connect_in_order(&[v6, v4]).await?;
        Ok(())
    }

    /// P6-T11c : un relais qui ne répond pas (plein, bloqué) est injoignable, sans attendre le délai du modèle.
    #[tokio::test]
    async fn ac_p6_t11_mute_relay_is_unavailable() -> Result<(), Box<dyn std::error::Error>> {
        let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let relay = Relay::parse(&format!("http://{}", mute.local_addr()?))?;
        let opened =
            tokio::time::timeout(Duration::from_secs(5), relay.open("api.example.org", Duration::from_millis(50)));
        assert_eq!(opened.await?.err(), Some(LlmError::Unavailable));
        Ok(())
    }

    /// Adresses écrites en chiffres : aucune résolution sur le réseau.
    #[tokio::test]
    async fn ac_p6_t9_local_profile_only_reaches_private_addresses() {
        assert_eq!(targets("203.0.113.5", 443).await, Err(LlmError::Unavailable));
        assert!(targets("127.0.0.1", 443).await.is_ok_and(|a| a.len() == 1));
    }

    #[test]
    fn ac_p6_t1_cleartext_only_to_private_addresses() {
        for ok in ["127.0.0.1", "10.0.0.5", "172.18.0.3", "192.168.1.2", "::1", "fd00::2"] {
            assert!(ok.parse().is_ok_and(private), "{ok}");
        }
        for refused in ["203.0.113.5", "172.32.0.1", "100.64.0.1", "2001:db8::1", "0.0.0.0"] {
            assert!(refused.parse().is_ok_and(|ip| !private(ip)), "{refused}");
        }
    }

    /// ADR 0029 : le choix impose des numéros et coupe la réflexion ; la rédaction continue la même conversation, avec le même
    /// début et le même réglage de réflexion, sans forme imposée.
    #[test]
    fn ac_p6_t2_two_steps_share_their_start() -> Result<(), Box<dyn std::error::Error>> {
        let profile = Profile::local();
        let data = redact(&profile, "Écran noir", &[])?;
        for reasoning in [Reasoning::On, Reasoning::Off] {
            let choice = ChatRequest::new(&profile, "Consignes", &data, 60, reasoning)?.choosing(12);
            let draft = choice.clone().followed_by(&profile, "{\"fiches\": [3]}", "Étape 2.".to_owned())?;
            let body = |dialect, request| -> Result<Value, Box<dyn std::error::Error>> {
                let client = OpenAiCompatible::new(
                    &profile,
                    Endpoint::parse("http://llm/v1")?,
                    "m",
                    None,
                    Reach::Direct,
                    dialect,
                )?;
                Ok(serde_json::from_slice(&client.body(request))?)
            };
            let (first, second) = (body(Dialect::LLAMA_CPP, &choice)?, body(Dialect::LLAMA_CPP, &draft)?);
            assert_eq!(first["messages"].as_array().map(Vec::len), Some(2));
            assert_eq!(second["messages"][0], first["messages"][0]);
            assert_eq!(second["messages"][1], first["messages"][1]);
            assert_eq!(second["messages"][2], json!({ "role": "assistant", "content": "{\"fiches\": [3]}" }));
            assert_eq!(second["messages"][3], json!({ "role": "user", "content": "Étape 2." }));
            let thinks = json!(reasoning == Reasoning::On);
            for sent in [&first, &second] {
                assert_eq!(
                    (&sent["chat_template_kwargs"]["enable_thinking"], &sent["temperature"]),
                    (&thinks, &json!(0))
                );
            }
            assert_eq!(first["thinking_budget_tokens"], 0);
            assert_eq!(second.get("thinking_budget_tokens").is_none(), reasoning == Reasoning::On);
            assert_eq!((&first["max_tokens"], &second["max_tokens"]), (&json!(60), &json!(3_000)));
            let format = &first["response_format"];
            assert_eq!((&format["type"], &format["json_schema"]["strict"]), (&json!("json_schema"), &json!(true)));
            let numbers = &format["json_schema"]["schema"]["properties"]["fiches"];
            assert_eq!((&numbers["maxItems"], &numbers["items"]["maximum"]), (&json!(5), &json!(12)));
            assert!(second.get("response_format").is_none());
            // Une API qui ne connaît pas ces champs ne reçoit que la forme, qui est du format commun.
            let plain = body(Dialect::PLAIN, &choice)?;
            assert!(plain.get("temperature").is_none() && plain.get("thinking_budget_tokens").is_none());
            assert_eq!(&plain["response_format"], format);
        }
        Ok(())
    }

    /// P6-T10d : le second avis impose un mot de sa liste, au format commun, et coupe la réflexion.
    #[test]
    fn ac_p6_t10_second_opinion_imposes_its_list() -> Result<(), Box<dyn std::error::Error>> {
        let profile = Profile::local();
        let data = redact(&profile, "Écran noir", &[])?;
        let request = ChatRequest::new(&profile, "Consignes", &data, 30, Reasoning::Off)?.sorting();
        let endpoint = Endpoint::parse("http://llm/v1")?;
        let client = OpenAiCompatible::new(&profile, endpoint, "m", None, Reach::Direct, Dialect::LLAMA_CPP)?;
        let sent: Value = serde_json::from_slice(&client.body(&request))?;
        assert_eq!((&sent["thinking_budget_tokens"], &sent["max_tokens"]), (&json!(0), &json!(30)));
        let format = &sent["response_format"];
        assert_eq!((&format["type"], &format["json_schema"]["strict"]), (&json!("json_schema"), &json!(true)));
        assert_eq!(
            format["json_schema"]["schema"],
            json!({
                "type": "object", "additionalProperties": false, "required": ["avis_religieux", "sujet"],
                "properties": {
                    "avis_religieux": { "type": "string", "enum": ["oui", "doute", "non"] },
                    "sujet": { "type": "string", "enum": ["outil", "heure", "compte", "autre"] },
                },
            })
        );
        Ok(())
    }

    /// Le deuxième tour compte dans la taille de la requête, et ne part pas plus vers un modèle externe que le premier.
    #[test]
    fn ac_p6_t2_follow_up_bounded_and_local() -> Result<(), Box<dyn std::error::Error>> {
        let profile = Profile::local();
        let first = ChatRequest::new(&profile, "abc", &redact(&profile, "de", &[])?, 60, Reasoning::Off)?;
        let next = |reply: &str, chars| first.clone().followed_by(&profile, reply, "a".repeat(chars));
        let room = profile.request_max_chars() - 5;
        assert!(next("", room).is_ok() && next("f", room - 1).is_ok());
        assert_eq!(next("f", room).err(), Some(LlmError::RequestTooLarge));
        assert_eq!(next("f", 8)?.input_tokens(), 5, "14 octets");
        let external = Profile::new("api", Hosting::External, 24_000, 3_000, Duration::from_secs(5))?;
        let refused = first.clone().followed_by(&external, "", String::new()).err();
        assert_eq!(refused, Some(LlmError::MessageNotAllowed));
        assert!(format!("{:?}", next("secret", 1)?).contains("follow_up: true"));
        assert!(!format!("{:?}", next("secret", 1)?).contains("secret"));
        Ok(())
    }
}
