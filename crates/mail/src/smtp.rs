//! Envoi SMTP des réponses (EMAIL §4, P1-T9b2, P1-T9c1). La session est conduite pas à pas avec la connexion de lettre pour
//! savoir **où** elle s'arrête : avant que le contenu du message commence à partir, un échec est sûr (relance
//! possible) ; une fois `DATA` accepté, une coupure ou un délai laisse le résultat **inconnu** (`SendFailure::Unknown`,
//! jamais relancé automatiquement). Le chiffrement est toujours exigé : TLS dès la connexion (`implicit_tls`) ou
//! STARTTLS obligatoire, et aucun identifiant ne part avant. Le seul texte en clair possible va à la boucle locale
//! (`plaintext_loopback`, tests). Un échec ne porte jamais le texte du serveur, qui peut citer l'adresse du destinataire.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use domain::limits;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use lettre::Address;
use lettre::transport::smtp::Error as SmtpError;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{AsyncSmtpConnection, Certificate, TlsParameters, TlsVersion};
use lettre::transport::smtp::commands::{Data, Mail, Rcpt};
use lettre::transport::smtp::extension::ClientId;

/// Réglages d'une boîte (table `mailboxes`), sans le secret.
#[derive(Debug, Clone)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    /// TLS dès la connexion (port 465) ; sinon STARTTLS obligatoire.
    pub implicit_tls: bool,
    /// Identifiant de connexion : l'adresse de la boîte, ou l'identifiant donné par un fournisseur d'envoi (P2-T38a).
    pub user: String,
    /// Nom annoncé à `EHLO` : un nom de domaine que nous contrôlons (le domaine des adresses de réponse).
    pub hello_name: String,
}

enum Route {
    Tls { host: String, port: u16, implicit: bool, tls: Box<TlsParameters>, credentials: Credentials },
    Loopback(SocketAddr),
}

pub struct SmtpSender {
    route: Route,
    hello: ClientId,
    /// `None` : délai selon la taille du message (`limits::smtp_session_secs`).
    session_timeout: Option<Duration>,
}

impl SmtpSender {
    /// `extra_roots` : autorités PEM ajoutées à celles du système (tests, autorité interne) ; vide en production.
    pub fn connect_tls(settings: &SmtpSettings, password: &[u8], extra_roots: &[Vec<u8>]) -> Result<Self, SendFailure> {
        let password = std::str::from_utf8(password).map_err(|_| SendFailure::Tls)?;
        let mut tls = TlsParameters::builder(settings.host.clone()).set_min_tls_version(TlsVersion::Tlsv12);
        for pem in extra_roots {
            tls = tls.add_root_certificate(Certificate::from_pem(pem).map_err(|_| SendFailure::Tls)?);
        }
        let tls = Box::new(tls.build_rustls().map_err(|_| SendFailure::Tls)?);
        let credentials = Credentials::new(settings.user.clone(), password.to_owned());
        let route = Route::Tls {
            host: settings.host.clone(),
            port: settings.port,
            implicit: settings.implicit_tls,
            tls,
            credentials,
        };
        Ok(Self { route, hello: ClientId::Domain(settings.hello_name.clone()), session_timeout: None })
    }

    /// Sans chiffrement ni identifiant, vers la boucle locale seulement (serveur scripté des tests) : toute autre
    /// adresse est refusée.
    pub fn plaintext_loopback(addr: SocketAddr) -> Result<Self, SendFailure> {
        if !addr.ip().is_loopback() {
            return Err(SendFailure::Tls);
        }
        Ok(Self {
            route: Route::Loopback(addr),
            hello: ClientId::Domain("localhost".to_owned()),
            session_timeout: None,
        })
    }

    /// Délai de toute la session (tests : court).
    #[must_use]
    pub fn with_session_timeout(mut self, timeout: Duration) -> Self {
        self.session_timeout = Some(timeout);
        self
    }
}

/// Délai de la session : fixé (tests) ou proportionnel à la taille du message, borné sous le bail de l'outbox.
fn session_timeout(fixed: Option<Duration>, raw_len: usize) -> Duration {
    fixed.unwrap_or_else(|| Duration::from_secs(limits::smtp_session_secs(raw_len)))
}

/// Un échec survenu avant que le contenu parte : sûr, rien n'est parti.
fn before_content(error: &SmtpError) -> SendFailure {
    let code = error.status().map(u16::from);
    if error.is_permanent() {
        SendFailure::Permanent { code }
    } else if error.is_transient() {
        SendFailure::Transient { code }
    } else if error.is_tls() {
        SendFailure::Tls
    } else if error.is_client() {
        // Erreur de la bibliothèque, pas du chiffrement : une relance ne la corrigerait pas.
        SendFailure::Permanent { code: None }
    } else {
        SendFailure::Network
    }
}

/// Un échec de l'identification : un refus vise la boîte (mot de passe expiré, mécanisme retiré), jamais le message. Une
/// panne passagère, une coupure ou un délai gardent leur sens.
fn at_login(error: &SmtpError) -> SendFailure {
    match before_content(error) {
        SendFailure::Permanent { code } => SendFailure::Auth { code },
        other => other,
    }
}

/// Un échec pendant ou après l'envoi du contenu : une réponse 4xx ou 5xx du serveur est définitive (le message n'est pas
/// accepté) ; tout le reste (coupure, délai, réponse illisible) laisse le résultat inconnu.
fn after_content(error: &SmtpError) -> SendFailure {
    if error.is_permanent() || error.is_transient() { before_content(error) } else { SendFailure::Unknown }
}

fn address(text: &str) -> Result<Address, SendFailure> {
    text.parse().map_err(|_| SendFailure::Permanent { code: None })
}

/// Ferme la connexion, au plus `SMTP_CLOSE_TIMEOUT`. L'issue du message est déjà connue : un serveur qui se tait à `QUIT`
/// n'y change rien.
async fn close(mut conn: AsyncSmtpConnection) {
    let _ = tokio::time::timeout(limits::SMTP_CLOSE_TIMEOUT, conn.abort()).await;
}

impl SmtpSender {
    /// La connexion à fermer et la réponse du serveur au message ; une erreur : la session n'est pas allée jusque-là.
    async fn session(
        &self,
        mail: &OutgoingMail,
        content_started: &AtomicBool,
    ) -> Result<(AsyncSmtpConnection, Result<(), SendFailure>), SendFailure> {
        // Un courrier non ASCII exigerait 8BITMIME : `compose` n'en produit pas.
        if !mail.raw.is_ascii() {
            return Err(SendFailure::Permanent { code: None });
        }
        let (from, to) = (address(mail.from.as_str())?, address(mail.to.as_str())?);
        let mut conn = self.connect().await?;
        let result = self.dialogue(&mut conn, from, to, &mail.raw, content_started).await;
        Ok((conn, result))
    }

    /// La connexion, chiffrée (sauf boucle locale des tests), sans identifiant encore.
    async fn connect(&self) -> Result<AsyncSmtpConnection, SendFailure> {
        let connect_timeout = Some(Duration::from_secs(limits::SMTP_TIMEOUT_SECS));
        match &self.route {
            Route::Tls { host, port, implicit, tls, .. } => {
                let wrapper = implicit.then(|| (**tls).clone());
                let mut conn = AsyncSmtpConnection::connect_tokio1(
                    (host.as_str(), *port),
                    connect_timeout,
                    &self.hello,
                    wrapper,
                    None,
                )
                .await
                .map_err(|e| before_content(&e))?;
                if !*implicit {
                    // Sans STARTTLS, rien ne part : ni identifiant ni message.
                    if !conn.can_starttls() {
                        close(conn).await;
                        return Err(SendFailure::Tls);
                    }
                    // Ici, toute erreur qui n'est pas une réponse du serveur est un échec de la poignée de main TLS
                    // (lettre la range parfois sous « réseau »).
                    conn.starttls((**tls).clone(), &self.hello).await.map_err(|e| match before_content(&e) {
                        SendFailure::Network => SendFailure::Tls,
                        other => other,
                    })?;
                }
                Ok(conn)
            }
            Route::Loopback(addr) => {
                AsyncSmtpConnection::connect_tokio1(*addr, connect_timeout, &self.hello, None, None)
                    .await
                    .map_err(|e| before_content(&e))
            }
        }
    }

    async fn login(&self, conn: &mut AsyncSmtpConnection) -> Result<(), SendFailure> {
        if let Route::Tls { credentials, .. } = &self.route {
            // Défense en profondeur : jamais d'identifiant sur une connexion non chiffrée.
            if !conn.is_encrypted() {
                return Err(SendFailure::Tls);
            }
            conn.auth(&[Mechanism::Plain, Mechanism::Login], credentials).await.map_err(|e| at_login(&e))?;
        }
        Ok(())
    }

    /// Essai de la boîte (P2-T38b) : connexion et mot de passe, rien d'autre. Aucun message n'est commencé.
    pub async fn try_out(&self) -> Result<(), SendFailure> {
        let attempt = async {
            let mut conn = self.connect().await?;
            let result = self.login(&mut conn).await;
            Ok((conn, result))
        };
        match tokio::time::timeout(session_timeout(self.session_timeout, 0), attempt).await {
            Ok(Ok((conn, result))) => {
                close(conn).await;
                result
            }
            Ok(Err(failure)) => Err(failure),
            Err(_) => Err(SendFailure::Network),
        }
    }

    async fn dialogue(
        &self,
        conn: &mut AsyncSmtpConnection,
        from: Address,
        to: Address,
        raw: &[u8],
        content_started: &AtomicBool,
    ) -> Result<(), SendFailure> {
        self.login(conn).await?;
        conn.command(Mail::new(Some(from), vec![])).await.map_err(|e| before_content(&e))?;
        conn.command(Rcpt::new(to, vec![])).await.map_err(|e| before_content(&e))?;
        conn.command(Data).await.map_err(|e| before_content(&e))?;
        // À partir d'ici le message peut avoir été reçu en entier sans que nous le sachions.
        content_started.store(true, Ordering::SeqCst);
        conn.message(raw).await.map(|_| ()).map_err(|e| after_content(&e))
    }
}

impl OutboundMail for SmtpSender {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        let content_started = AtomicBool::new(false);
        match tokio::time::timeout(
            session_timeout(self.session_timeout, mail.raw.len()),
            self.session(mail, &content_started),
        )
        .await
        {
            // Hors du délai de la session : la réponse du serveur ne se perd pas dans la fermeture.
            Ok(Ok((conn, result))) => {
                close(conn).await;
                result
            }
            Ok(Err(failure)) => Err(failure),
            Err(_) if content_started.load(Ordering::SeqCst) => Err(SendFailure::Unknown),
            Err(_) => Err(SendFailure::Network),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p1_t7_smtp_timeout_follows_message_size() {
        let mib = 1024 * 1024;
        assert_eq!(session_timeout(None, 0), Duration::from_secs(120));
        assert_eq!(session_timeout(None, 20 * mib), Duration::from_secs(200));
        assert_eq!(session_timeout(Some(Duration::from_millis(50)), 20 * mib), Duration::from_millis(50));
    }
}
