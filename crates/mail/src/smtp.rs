//! Envoi SMTP des réponses (EMAIL §4, P1-T9b2). Le chiffrement est toujours exigé : port 465 = TLS dès la connexion,
//! autre port = STARTTLS obligatoire (un serveur qui ne l'offre pas est refusé avant tout identifiant ni message).
//! Le seul texte en clair possible va à la boucle locale (`plaintext_loopback`, pour les tests). Un échec ne porte
//! jamais le texte du serveur, qui peut citer l'adresse du destinataire : seulement le code SMTP.

use std::net::SocketAddr;
use std::time::Duration;

use domain::limits;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use lettre::address::Envelope;
use lettre::transport::smtp::Error as SmtpError;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};

/// Port du TLS dès la connexion (SMTPS).
const IMPLICIT_TLS_PORT: u16 = 465;

/// Réglages d'une boîte (table `mailboxes`), sans le secret.
#[derive(Debug, Clone)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    /// Identifiant de connexion (en général l'adresse de la boîte).
    pub user: String,
}

pub struct SmtpSender {
    transport: AsyncSmtpTransport<Tokio1Executor>,
}

fn timeout() -> Option<Duration> {
    Some(Duration::from_secs(limits::SMTP_TIMEOUT_SECS))
}

impl SmtpSender {
    /// `extra_roots` : autorités PEM ajoutées à celles du système (tests, autorité interne) ; vide en production.
    pub fn connect_tls(settings: &SmtpSettings, password: &[u8], extra_roots: &[Vec<u8>]) -> Result<Self, SendFailure> {
        let password = std::str::from_utf8(password).map_err(|_| SendFailure::Tls)?;
        let mut tls = TlsParameters::builder(settings.host.clone())
            .set_min_tls_version(lettre::transport::smtp::client::TlsVersion::Tlsv12);
        for pem in extra_roots {
            tls = tls.add_root_certificate(Certificate::from_pem(pem).map_err(|_| SendFailure::Tls)?);
        }
        let tls = tls.build_rustls().map_err(|_| SendFailure::Tls)?;
        let mode = if settings.port == IMPLICIT_TLS_PORT { Tls::Wrapper(tls) } else { Tls::Required(tls) };
        let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(settings.host.as_str())
            .port(settings.port)
            .tls(mode)
            .credentials(Credentials::new(settings.user.clone(), password.to_owned()))
            .authentication(vec![Mechanism::Plain, Mechanism::Login])
            .timeout(timeout())
            .build();
        Ok(Self { transport })
    }

    /// Sans chiffrement ni identifiant, vers la boucle locale seulement (serveur scripté des tests) : toute autre
    /// adresse est refusée.
    pub fn plaintext_loopback(addr: SocketAddr) -> Result<Self, SendFailure> {
        if !addr.ip().is_loopback() {
            return Err(SendFailure::Tls);
        }
        let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(addr.ip().to_string())
            .port(addr.port())
            .tls(Tls::None)
            .timeout(timeout())
            .build();
        Ok(Self { transport })
    }
}

fn classify(error: &SmtpError) -> SendFailure {
    let code = error.status().map(u16::from);
    if error.is_permanent() {
        SendFailure::Permanent { code }
    } else if error.is_transient() {
        SendFailure::Transient { code }
    } else if error.is_tls() || error.is_client() {
        // Côté client, lettre refuse de continuer sans chiffrement (serveur sans STARTTLS) : rien n'est parti en clair.
        SendFailure::Tls
    } else {
        SendFailure::Network
    }
}

impl OutboundMail for SmtpSender {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        let address = |text: &str| text.parse::<Address>().map_err(|_| SendFailure::Permanent { code: None });
        let envelope = Envelope::new(Some(address(mail.from.as_str())?), vec![address(mail.to.as_str())?])
            .map_err(|_| SendFailure::Permanent { code: None })?;
        self.transport.send_raw(&envelope, &mail.raw).await.map(|_| ()).map_err(|e| classify(&e))
    }
}
