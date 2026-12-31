//! Réglages d'une boîte mail tels qu'on les tape à l'écran (P2-T38c, EMAIL §1) : serveurs, dossiers et nom de ses secrets,
//! jamais un mot de passe. Chaque refus nomme le champ en cause.

use crate::auth::AuthservId;
use crate::email::{EmailAddress, check_domain};
use crate::mailbox::SecretName;

/// Port de la réception, IMAP chiffré dès la connexion : le seul que le pare-feu du serveur laisse sortir.
pub const IMAP_PORT: u16 = 993;

/// Serveur de réception ou d'envoi : un nom public (« imap.example.org »), en minuscules ; jamais une adresse IP ni un nom
/// de la machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailHost(String);

impl MailHost {
    pub fn parse(input: &str) -> Option<Self> {
        check_domain(input).ok().map(|()| Self(input.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Chiffrement de l'envoi : dès la connexion, ou exigé juste après (STARTTLS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpPort {
    Tls,
    StartTls,
}

impl SmtpPort {
    pub const ALL: [Self; 2] = [Self::Tls, Self::StartTls];

    pub fn number(self) -> u16 {
        match self {
            Self::Tls => 465,
            Self::StartTls => 587,
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|port| port.number().to_string() == input)
    }
}

/// Compte d'un fournisseur d'envoi séparé (P2-T38a) : son identifiant et le nom de son secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendLogin {
    pub user: String,
    pub secret: SecretName,
}

/// Les champs d'une boîte, tels que tapés. Vides : dossiers, serveur de confiance et compte d'envoi séparé sont facultatifs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Typed {
    pub imap_host: String,
    pub smtp_host: String,
    pub smtp_port: String,
    pub secret: String,
    pub send_user: String,
    pub send_secret: String,
    pub junk_folder: String,
    pub sent_folder: String,
    pub authserv_id: String,
    /// Le fournisseur range lui-même nos réponses dans « Envoyés ».
    pub server_copies: bool,
    /// L'adresse accepte « support+… » : une réponse retrouve sa demande par là.
    pub plus_addressing: bool,
    pub enabled: bool,
}

/// Le champ refusé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Address,
    ImapHost,
    SmtpHost,
    SmtpPort,
    Secret,
    SendUser,
    SendSecret,
    JunkFolder,
    SentFolder,
    AuthservId,
}

impl Field {
    /// Nom du champ dans le formulaire.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::ImapHost => "imap_host",
            Self::SmtpHost => "smtp_host",
            Self::SmtpPort => "smtp_port",
            Self::Secret => "secret",
            Self::SendUser => "send_user",
            Self::SendSecret => "send_secret",
            Self::JunkFolder => "junk_folder",
            Self::SentFolder => "sent_folder",
            Self::AuthservId => "authserv_id",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxSettings {
    pub imap_host: MailHost,
    pub smtp_host: MailHost,
    pub smtp_port: SmtpPort,
    pub secret: SecretName,
    pub send_login: Option<SendLogin>,
    pub junk_folder: Option<String>,
    pub sent_folder: Option<String>,
    pub authserv_id: Option<AuthservId>,
    pub server_copies: bool,
    pub plus_addressing: bool,
    pub enabled: bool,
}

impl MailboxSettings {
    pub fn parse(typed: &Typed) -> Result<Self, Field> {
        Self::read(typed, false)
    }

    /// Une boîte qui existe : le dossier qui manquait déjà peut manquer encore, sinon rien d'autre ne se changerait.
    pub fn parse_change(was: &Typed, typed: &Typed) -> Result<Self, Field> {
        Self::read(typed, was.server_copies && was.sent_folder.trim().is_empty())
    }

    fn read(typed: &Typed, may_lack_folder: bool) -> Result<Self, Field> {
        let secret = SecretName::parse(typed.secret.trim()).map_err(|_| Field::Secret)?;
        let sent_folder = folder(&typed.sent_folder, Field::SentFolder)?;
        // Le contrôle d'un envoi au résultat inconnu cherche la réponse dans ce dossier (EMAIL §4.4).
        if typed.server_copies && sent_folder.is_none() && !may_lack_folder {
            return Err(Field::SentFolder);
        }
        Ok(Self {
            imap_host: MailHost::parse(typed.imap_host.trim()).ok_or(Field::ImapHost)?,
            smtp_host: MailHost::parse(typed.smtp_host.trim()).ok_or(Field::SmtpHost)?,
            smtp_port: SmtpPort::parse(typed.smtp_port.trim()).ok_or(Field::SmtpPort)?,
            send_login: send_login(typed, &secret)?,
            secret,
            junk_folder: folder(&typed.junk_folder, Field::JunkFolder)?,
            sent_folder,
            authserv_id: match typed.authserv_id.trim() {
                "" => None,
                id => Some(AuthservId::parse(id).map_err(|_| Field::AuthservId)?),
            },
            server_copies: typed.server_copies,
            plus_addressing: typed.plus_addressing,
            enabled: typed.enabled,
        })
    }

    /// Les secrets que cette boîte lira sur le serveur.
    pub fn secrets(&self) -> impl Iterator<Item = &SecretName> {
        std::iter::once(&self.secret).chain(self.send_login.as_ref().map(|login| &login.secret))
    }
}

/// Domaine des adresses de réponse et des `Message-ID` d'une boîte neuve : celui de son adresse (EMAIL §3).
pub fn reply_domain(address: &EmailAddress) -> &str {
    address.as_str().rsplit_once('@').map_or("", |(_, domain)| domain)
}

/// Les deux ou aucun, et jamais le secret de la réception : il partirait chez le fournisseur d'envoi.
fn send_login(typed: &Typed, receiving: &SecretName) -> Result<Option<SendLogin>, Field> {
    let (user, secret) = (typed.send_user.trim(), typed.send_secret.trim());
    if user.is_empty() && secret.is_empty() {
        return Ok(None);
    }
    if !(1..=255).contains(&user.len()) || !user.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Field::SendUser);
    }
    let secret = SecretName::parse(secret).ok().filter(|name| name != receiving).ok_or(Field::SendSecret)?;
    Ok(Some(SendLogin { user: user.to_owned(), secret }))
}

fn folder(typed: &str, field: Field) -> Result<Option<String>, Field> {
    let name = typed.trim();
    if name.chars().count() > 255 || name.chars().any(char::is_control) {
        return Err(field);
    }
    Ok((!name.is_empty()).then(|| name.to_owned()))
}
