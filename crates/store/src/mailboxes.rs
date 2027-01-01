//! Boîtes mail activées (P1-T2) : lignes de `mailboxes` converties en types du domaine à la lecture. Rôle `app_rw`.

use domain::EmailAddress;
use domain::auth::AuthservId;
use domain::ids::MailboxId;
use domain::limits;
use domain::mailbox::SecretName;
use sqlx::{PgExecutor, PgPool};

#[derive(Debug, thiserror::Error)]
pub enum MailboxError {
    /// Une ligne viole un invariant du domaine ; seul son identifiant est cité.
    #[error("boîte mail {0} incohérente en base")]
    Corrupt(String),
    /// Plus de boîtes activées que `MAX_MAILBOXES` : refus plutôt qu'en ignorer une.
    #[error("trop de boîtes mail activées")]
    TooMany,
    /// Authentification que la relève ne sait pas faire (XOAUTH2) ; seul l'identifiant de la boîte est cité.
    #[error("boîte mail {0} : authentification non prise en charge")]
    Unsupported(String),
    #[error("base de données (SQLSTATE {})", sqlstate.as_deref().unwrap_or("inconnu"))]
    Database { sqlstate: Option<String> },
}

impl From<sqlx::Error> for MailboxError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        Self::Database { sqlstate: error.as_database_error().and_then(|e| e.code()).map(|c| c.into_owned()) }
    }
}

/// Ce que la relève doit savoir d'une boîte activée. L'adresse (`login`) ne va jamais dans les journaux : seul `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxConfig {
    pub id: MailboxId,
    pub secret_ref: SecretName,
    /// Secret propre à l'envoi (P2-T38a), contrôlé au démarrage comme l'autre ; `None` : l'envoi prend `secret_ref`.
    pub send_secret: Option<SecretName>,
    /// Dossier IMAP des indésirables ; `None` : seule la réception est relevée.
    pub junk_folder: Option<String>,
    /// Dossier IMAP « Envoyés » ; `None` : le contrôle du résultat inconnu est impossible, et la copie d'une réponse va dans
    /// le dossier annoncé `\Sent` (EMAIL §4.4).
    pub sent_folder: Option<String>,
    pub imap_host: String,
    pub imap_port: u16,
    /// Identifiant de connexion IMAP : l'adresse de la boîte.
    pub login: String,
    /// Serveur de confiance (P1-T3a) ; `None` : authentification des emails inconnue.
    pub authserv_id: Option<AuthservId>,
    /// Domaine des adresses de réponse et des `Message-ID` sortants (EMAIL §3).
    pub reply_domain: String,
    /// Adresses `support+r.<conv>.<mac>@…` acceptées par le fournisseur : le jeton de réponse est lu (P1-T5c2).
    pub plus_addressing: bool,
}

/// La boîte `address` est-elle activée et en service (ses envois partent, `send_mode = 'live'`) ?
pub async fn is_live(pool: &PgPool, address: &EmailAddress) -> Result<bool, MailboxError> {
    let live = "SELECT EXISTS (SELECT 1 FROM mailboxes WHERE address = $1::citext AND enabled AND send_mode = 'live')";
    Ok(sqlx::query_scalar(live).bind(address.as_str()).fetch_one(pool).await?)
}

/// Les adresses des boîtes en service, dans l'ordre alphabétique.
pub async fn live(db: impl PgExecutor<'_>) -> Result<Vec<String>, MailboxError> {
    let most = i64::try_from(limits::MAX_MAILBOXES).unwrap_or(i64::MAX);
    let live = "SELECT address::text FROM mailboxes WHERE enabled AND send_mode = 'live' ORDER BY address LIMIT $1";
    Ok(sqlx::query_scalar(live).bind(most).fetch_all(db).await?)
}

/// Ce qui manque à une boîte en service pour que tout l'envoi marche.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Gaps {
    pub address: String,
    /// Sans `authserv_id`, aucun accusé de réception ne part (EMAIL §4.2).
    pub no_acks: bool,
    /// Sans `sent_folder`, un envoi au résultat inconnu n'est pas retrouvé dans « Envoyés » (EMAIL §4.4).
    pub no_check: bool,
}

pub async fn gaps(db: impl PgExecutor<'_>) -> Result<Vec<Gaps>, MailboxError> {
    let most = i64::try_from(limits::MAX_MAILBOXES).unwrap_or(i64::MAX);
    let gaps = "SELECT address::text, authserv_id IS NULL AS no_acks, sent_folder IS NULL AND sent_copy = 'server' AS no_check
                FROM mailboxes
                WHERE enabled AND send_mode = 'live' AND (authserv_id IS NULL OR sent_folder IS NULL AND sent_copy = 'server')
                ORDER BY address LIMIT $1";
    Ok(sqlx::query_as(gaps).bind(most).fetch_all(db).await?)
}

type Row = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    i32,
    String,
    String,
    Option<String>,
    String,
    bool,
);

pub async fn enabled(pool: &PgPool) -> Result<Vec<MailboxConfig>, MailboxError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id::text, secret_ref, smtp_secret_ref, junk_folder, sent_folder, imap_host, imap_port, address::text, imap_auth, authserv_id, reply_domain,
                plus_addressing
         FROM mailboxes WHERE enabled ORDER BY id LIMIT $1",
    )
    .bind(i64::try_from(limits::MAX_MAILBOXES).unwrap_or(i64::MAX).saturating_add(1))
    .fetch_all(pool)
    .await?;
    if rows.len() > limits::MAX_MAILBOXES {
        return Err(MailboxError::TooMany);
    }
    rows.into_iter()
        .map(
            |(
                id,
                secret_ref,
                send_secret,
                junk_folder,
                sent_folder,
                imap_host,
                port,
                login,
                auth,
                authserv_id,
                reply_domain,
                plus_addressing,
            )| {
                if auth != "password" {
                    return Err(MailboxError::Unsupported(id));
                }
                let parsed =
                    MailboxId::parse(&id).ok().zip(SecretName::parse(&secret_ref).ok()).zip(u16::try_from(port).ok());
                let authserv_id = authserv_id.map(|a| AuthservId::parse(&a)).transpose();
                let send_secret = send_secret.map(|name| SecretName::parse(&name)).transpose();
                let ((((id, secret_ref), imap_port), authserv_id), send_secret) =
                    parsed.zip(authserv_id.ok()).zip(send_secret.ok()).ok_or(MailboxError::Corrupt(id))?;
                Ok(MailboxConfig {
                    id,
                    secret_ref,
                    send_secret,
                    junk_folder,
                    sent_folder,
                    imap_host,
                    imap_port,
                    login,
                    authserv_id,
                    reply_domain,
                    plus_addressing,
                })
            },
        )
        .collect()
}
