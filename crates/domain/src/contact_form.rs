//! Demande envoyée par le formulaire de contact (SPEC F-WIDGET-3, 4b et 6, P3-T1a) : du texte reçu à une demande admise.
//! Aucune règle ne regarde les contacts connus : un refus ne peut donc rien apprendre sur une adresse. L'adresse d'une
//! demande admise reste **non vérifiée**.

use std::collections::HashSet;
use std::fmt;

use crate::authz::{CanHandleLists, CanIngest};
use crate::bot::graph::Filed;
use crate::bot::graph::joined::Joined;
use crate::bot::graph::trail::Trail;
use crate::catalogue::CatalogueCode;
use crate::conversation::DomainError;
use crate::decide::{Command, Conversation, Decided, State, apply, decide, language_from_email};
use crate::email::{EmailAddress, EmailError};
use crate::ids::ConversationId;
use crate::language::detect;
use crate::limits;
use crate::locale::Locale;
use crate::proof_of_work::{ChallengeCrypto, ProofError, SolvedChallenge, verify};
use crate::response::forbidden;
use crate::routing::{Given, Ranked};
use crate::timestamp::Timestamp;
use crate::version::Version;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ContactMessageError {
    /// Vide, ou fait seulement de blancs et de caractères invisibles.
    #[error("message vide")]
    Empty,
    #[error("message trop long")]
    TooLong,
}

/// Message du visiteur : même nettoyage qu'une réponse (caractères de contrôle et contrôles bidirectionnels retirés, sauf
/// retour à la ligne et tabulation ; `\r\n` et les séparateurs U+2028 et U+2029 deviennent `\n`), sans blanc autour, au
/// moins un caractère visible, au plus `WIDGET_MAX_MESSAGE_CHARS` caractères. Texte brut, jamais interprété comme du HTML.
#[derive(Clone, PartialEq, Eq)]
pub struct ContactMessage(String);

impl ContactMessage {
    pub fn parse(input: &str) -> Result<Self, ContactMessageError> {
        if input.len() > limits::WIDGET_MESSAGE_RAW_MAX_BYTES {
            return Err(ContactMessageError::TooLong);
        }
        let kept = |c: &char| {
            matches!(c, '\n' | '\t')
                || !(c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        };
        let text: String = input.replace(['\u{2028}', '\u{2029}'], "\n").chars().filter(kept).collect();
        let text = text.trim();
        if text.chars().all(|c| c.is_whitespace() || forbidden(c)) {
            return Err(ContactMessageError::Empty);
        }
        if text.chars().count() > limits::WIDGET_MAX_MESSAGE_CHARS {
            return Err(ContactMessageError::TooLong);
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ContactMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ContactMessage(<masqué>)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DomainListError {
    /// `entry` : rang dans la liste, à partir de 1.
    #[error("domaine jetable n° {entry} invalide")]
    Invalid { entry: usize },
    #[error("trop de domaines jetables")]
    TooMany,
}

/// Domaines d'adresses jetables refusés, avec leurs sous-domaines. Vide sans réglage.
#[derive(Debug, Clone, Default)]
pub struct DisposableDomains(HashSet<String>);

impl DisposableDomains {
    /// Noms de domaine seuls (domaine international en punycode), au plus `WIDGET_DISPOSABLE_DOMAINS_MAX`.
    pub fn parse(entries: &[String]) -> Result<Self, DomainListError> {
        if entries.len() > limits::WIDGET_DISPOSABLE_DOMAINS_MAX {
            return Err(DomainListError::TooMany);
        }
        let mut domains = HashSet::new();
        for (index, entry) in entries.iter().enumerate() {
            // Mêmes règles que le domaine d'une adresse : un nom qu'aucune adresse ne peut porter est une faute de frappe.
            let address = EmailAddress::parse(&format!("x@{entry}"));
            let address = address.map_err(|_| DomainListError::Invalid { entry: index + 1 })?;
            domains.insert(domain_of(&address).to_owned());
        }
        Ok(Self(domains))
    }

    /// Les domaines, tels que retenus, dans l'ordre alphabétique.
    pub fn to_sorted(&self) -> Vec<String> {
        let mut domains: Vec<String> = self.0.iter().cloned().collect();
        domains.sort_unstable();
        domains
    }

    fn contains(&self, address: &EmailAddress) -> bool {
        let mut rest = Some(domain_of(address));
        while let Some(domain) = rest {
            if self.0.contains(domain) {
                return true;
            }
            rest = domain.split_once('.').map(|(_, parent)| parent);
        }
        false
    }
}

fn domain_of(address: &EmailAddress) -> &str {
    address.as_str().split_once('@').map_or("", |(_, domain)| domain)
}

/// Pourquoi une demande est refusée. Ne contient jamais ce qui a été reçu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// Champ caché rempli : un robot, ou un navigateur trop zélé. Le refus se dit : une vraie personne ne doit jamais
    /// croire sa demande partie.
    #[error("champ piège rempli")]
    Trap,
    #[error(transparent)]
    Proof(#[from] ProofError),
    #[error(transparent)]
    Email(#[from] EmailError),
    #[error("adresse jetable")]
    DisposableDomain,
    #[error(transparent)]
    Message(#[from] ContactMessageError),
}

/// Ce que le navigateur envoie, tel que reçu. Pas de `Debug` : contient l'adresse et le message.
pub struct Submission {
    pub email: String,
    pub message: String,
    /// Langue de la page ; illisible, elle est inconnue.
    pub locale: Option<String>,
    /// Code du produit choisi ; mal écrit, il est inconnu.
    pub product: Option<String>,
    /// Parcours du bot suivi avant d'écrire ([`Trail`]) ; mal écrit, il est inconnu.
    pub from: Option<String>,
    /// Sorties prises dans le bot et réponses du visiteur : elles ne font jamais refuser la demande.
    pub joined: Joined,
    /// Champ caché du formulaire, vide chez une vraie personne.
    pub trap: String,
    pub challenge: String,
    pub solution: String,
}

impl Submission {
    /// Du moins cher au plus cher ; la preuve avant les champs : sans travail, aucune réponse sur leur contenu.
    pub fn admit(
        &self,
        disposable: &DisposableDomains,
        crypto: &dyn ChallengeCrypto,
    ) -> Result<AdmittedRequest, Refusal> {
        if !self.trap.is_empty() {
            return Err(Refusal::Trap);
        }
        let proof = verify(&self.challenge, &self.solution, crypto)?;
        let email = EmailAddress::parse(self.email.trim())?;
        if disposable.contains(&email) {
            return Err(Refusal::DisposableDomain);
        }
        let message = ContactMessage::parse(&self.message)?;
        let locale = self.locale.as_deref().and_then(|l| Locale::parse(l).ok());
        let product = self.product.as_deref().and_then(|p| CatalogueCode::parse(p).ok());
        let trail = self.from.as_deref().and_then(Trail::parse);
        Ok(AdmittedRequest { email, message, locale, product, trail, joined: self.joined.clone(), proof })
    }
}

/// Demande admise : seul [`Submission::admit`] en crée, la preuve de travail est donc toujours vérifiée. La création doit
/// encore consommer `proof` (usage unique) dans sa transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedRequest {
    email: EmailAddress,
    message: ContactMessage,
    locale: Option<Locale>,
    product: Option<CatalogueCode>,
    trail: Option<Trail>,
    joined: Joined,
    proof: SolvedChallenge,
}

impl AdmittedRequest {
    /// Adresse déclarée, **non vérifiée** : ne jamais rattacher la demande à la fiche qui la porte (F-WIDGET-4b).
    pub fn email(&self) -> &EmailAddress {
        &self.email
    }

    pub fn message(&self) -> &ContactMessage {
        &self.message
    }

    pub fn locale(&self) -> Option<Locale> {
        self.locale
    }

    /// Produit déclaré par la personne ; le catalogue peut ne pas le connaître.
    pub fn product(&self) -> Option<&CatalogueCode> {
        self.product.as_ref()
    }

    /// Parcours du bot déclaré ; la version peut être inconnue ou trop ancienne.
    pub fn trail(&self) -> Option<&Trail> {
        self.trail.as_ref()
    }

    /// Réponses données au bot, pas encore vérifiées.
    pub fn joined(&self) -> &Joined {
        &self.joined
    }

    pub fn proof(&self) -> &SolvedChallenge {
        &self.proof
    }

    /// Langue du message, lue dans son texte ; la langue de la page seulement s'il ne suffit pas (comme
    /// `Content-Language` pour un email).
    pub fn language(&self) -> Option<Locale> {
        detect("", self.message.as_str(), self.locale.as_ref().map(Locale::as_str))
    }

    /// Ouvre la demande `id`, puis fixe sa langue si elle est connue, au nom du système. Une demande admise
    /// est la preuve que le formulaire peut ouvrir (`authz`) ; seules des décisions sortent d'ici, jamais la capacité.
    pub fn open(&self, id: ConversationId, now: Timestamp) -> Result<Opening, DomainError> {
        opening(id, || CanIngest::for_admitted_request(self), self.language(), now)
    }

    /// Donne la demande que celle-ci vient d'ouvrir à l'agent choisi par la répartition (P1-T13d), au nom du système.
    pub fn route(&self, opened: Conversation, to: Given, now: Timestamp) -> Result<Decided, DomainError> {
        let command = Command::Route { cap: CanIngest::for_admitted_request(self), to };
        decide(&State::Opened(Box::new(opened)), command, now)
    }

    /// Fixe la priorité qu'une règle donne à la demande que celle-ci vient d'ouvrir (P2-T23), au nom du système.
    pub fn rank(&self, opened: Conversation, to: Ranked, now: Timestamp) -> Result<Decided, DomainError> {
        let Ranked { priority, rule } = to;
        let cap = CanIngest::for_admitted_request(self);
        decide(&State::Opened(Box::new(opened)), Command::SetPriorityBySystem { cap, priority, rule: Some(rule) }, now)
    }

    /// Pose le classement du bot sur la demande que celle-ci vient d'ouvrir (P5-T15e), au nom du système : les décisions, dans
    /// l'ordre où les écrire. Le produit n'en est pas une : il se fixe à l'ouverture.
    pub fn file(&self, opened: Conversation, filed: &Filed, now: Timestamp) -> Result<Vec<Decided>, DomainError> {
        let cap = || CanIngest::for_admitted_request(self);
        let tags = filed.tags.iter().map(|tag| Command::TagByBot { cap: cap(), tag: *tag });
        let priority = filed.priority.map(|priority| Command::SetPriorityBySystem { cap: cap(), priority, rule: None });
        let (mut state, mut done) = (State::Opened(Box::new(opened)), Vec::new());
        for command in tags.chain(priority) {
            match decide(&state, command, now) {
                Ok(decided) => {
                    state = apply(&state, decided.events())?;
                    done.push(decided);
                }
                Err(DomainError::NoChange | DomainError::TooManyTags) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(done)
    }
}

fn opening(
    id: ConversationId,
    cap: impl Fn() -> CanIngest,
    language: Option<Locale>,
    now: Timestamp,
) -> Result<Opening, DomainError> {
    let opened = decide(&State::NotOpened, Command::Open { cap: cap(), id }, now)?;
    let state = apply(&State::NotOpened, opened.events())?;
    let State::Opened(conversation) = state else { return Err(DomainError::NotOpened) };
    let version = conversation.version();
    let language = match language {
        Some(spoken) => language_from_email(*conversation, cap(), spoken, now)?,
        None => None,
    };
    Ok(Opening { opened, version, language })
}

/// Entrée d'une liste sans demande que l'équipe transforme en demande (P5-T16c3) : seul qui traite les listes en crée. L'adresse
/// reste déclarée, **non vérifiée**, comme celle du formulaire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    email: EmailAddress,
    message: ContactMessage,
    locale: Locale,
}

impl ListRequest {
    /// `texts` : les réponses hors adresse, dans l'ordre du parcours ; elles font le message.
    pub fn new(_cap: &CanHandleLists, email: &str, texts: &[&str], locale: Locale) -> Result<Self, Refusal> {
        let (email, message) = (EmailAddress::parse(email)?, ContactMessage::parse(&texts.join("\n\n"))?);
        Ok(Self { email, message, locale })
    }

    pub fn email(&self) -> &EmailAddress {
        &self.email
    }

    pub fn message(&self) -> &ContactMessage {
        &self.message
    }

    pub fn language(&self) -> Option<Locale> {
        detect("", self.message.as_str(), Some(self.locale.as_str()))
    }

    /// Ouvre la demande `id` comme le fait le formulaire ; seules des décisions sortent d'ici.
    pub fn open(&self, id: ConversationId, now: Timestamp) -> Result<Opening, DomainError> {
        opening(id, || CanIngest::for_list_request(self), self.language(), now)
    }
}

/// Décisions d'ouverture d'une demande du formulaire, dans l'ordre où les écrire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    pub opened: Decided,
    /// Version de la demande après `opened`, avant `language`.
    pub version: Version,
    pub language: Option<Decided>,
}

/// Refus d'une clé d'idempotence mal écrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("clé d'idempotence invalide")]
pub struct IdempotencyKeyError;

/// En-tête `Idempotency-Key` : tirée au hasard par le navigateur pour une demande, renvoyée à chaque relance. Lettres,
/// chiffres, `-` et `_`, de `IDEMPOTENCY_KEY_MIN_BYTES` (128 bits en base 64) à `IDEMPOTENCY_KEY_MAX_BYTES`. `Debug` la masque.
#[derive(Clone, PartialEq, Eq)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    pub fn parse(input: &str) -> Result<Self, IdempotencyKeyError> {
        let sized = (limits::IDEMPOTENCY_KEY_MIN_BYTES..=limits::IDEMPOTENCY_KEY_MAX_BYTES).contains(&input.len());
        let plain = input.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        if sized && plain { Ok(Self(input.to_owned())) } else { Err(IdempotencyKeyError) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IdempotencyKey(<masquée>)")
    }
}
