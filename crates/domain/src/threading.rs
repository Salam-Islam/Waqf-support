//! Rattachement d'un email à une conversation (EMAIL §3, P1-T5a), pur. La couche base fournit ce qu'elle a trouvé
//! (`KnownConversation`) ; cette fonction applique l'ordre de priorité et les règles de sécurité :
//! 1. jeton de réponse signé valide : rattache, même un autre expéditeur (un collègue en copie), alors non concordant ;
//! 2. `In-Reply-To` puis `References` : rattache seulement si l'expéditeur est le contact du fil (D6 durci). Sinon,
//!    nouvelle conversation liée, non concordante : un Message-ID se devine ou se recopie ;
//! 3. `[WS-n]` du sujet : seulement si l'expéditeur est le contact ;
//! 4. sinon, nouvelle conversation. Un fil `Closed` donne une nouvelle conversation liée.
//!
//! Une nouvelle conversation liée ne s'ouvre qu'une fois par expéditeur : tant que la sienne est active, `follow_up` y mène.

use crate::EmailAddress;
use crate::auth::{AuthResults, AuthVerdict, dmarc_aligned};
use crate::bounce::BounceOutcome;
use crate::conversation_number::{ConversationNumber, ConversationPrefix};
use crate::ids::{AckId, ConversationId, MessageId};
use crate::parsed::ParsedEmail;

/// Résultat de la vérification du jeton de réponse (`reply_token::recipients_token`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenCheck {
    Absent,
    Invalid,
    Valid(ConversationId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationState {
    /// Ouverte, en attente, en pause ou résolue : un message y entre.
    Active,
    Closed,
    /// Le message y entre sans bruit (EMAIL §3).
    Spam,
}

/// L'adresse de l'expéditeur est-elle l'un des emails du contact de cette conversation, ou celle tapée dans le formulaire ?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SenderCheck {
    Contact,
    Mismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownConversation {
    pub id: ConversationId,
    pub state: ConversationState,
    pub sender: SenderCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInput {
    pub token: TokenCheck,
    /// Conversations des Message-ID connus, `In-Reply-To` d'abord, puis `References` du plus récent au plus ancien.
    pub header_matches: Vec<ConversationId>,
    /// Conversation du numéro `[WS-n]` du sujet.
    pub subject_match: Option<ConversationId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadVia {
    Token,
    Headers,
    Subject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadDecision {
    Attach {
        conversation: ConversationId,
        via: ThreadVia,
        sender: SenderCheck,
    },
    /// Avis de non-remise qui cite exactement notre réponse `message` (P2-T4c2, `bounce`) : il entre dans sa conversation.
    /// Jamais rendu par `resolve_thread`.
    Bounce {
        conversation: ConversationId,
        message: MessageId,
        outcome: BounceOutcome,
    },
    /// Avis de non-remise qui cite exactement notre accusé `ack` (P1-T16c) : il entre dans la demande accusée, même fermée,
    /// sans rien changer à son statut. Jamais rendu par `resolve_thread`.
    AckBounce {
        conversation: ConversationId,
        ack: AckId,
        outcome: BounceOutcome,
    },
    /// Nouvelle conversation liée à `previous` : fil `Closed`, ou Message-ID d'un fil dont l'expéditeur n'est pas le contact.
    NewLinked {
        previous: ConversationId,
        sender: SenderCheck,
    },
    New,
}

/// Numéro `[<préfixe>-n]` du sujet (EMAIL §3, étape 3) : le premier entre crochets qui est valide pour cette instance.
pub fn subject_number(subject: &str, prefix: &ConversationPrefix) -> Option<ConversationNumber> {
    subject.split('[').skip(1).find_map(|part| bracketed_number(part, prefix)).map(|(number, _)| number)
}

/// Le numéro valide qui commence `part` (le texte qui suit un `[`), et ce qui suit son `]`.
fn bracketed_number<'a>(part: &'a str, prefix: &ConversationPrefix) -> Option<(ConversationNumber, &'a str)> {
    let (inside, rest) = part.split_once(']')?;
    ConversationNumber::parse(inside, prefix).ok().map(|number| (number, rest))
}

/// Le sujet sans aucun des numéros que `subject_number` lirait. Chacun laisse une espace : ce qui l'entoure ne peut pas en
/// former un autre (`[WS-[WS-1]2]`).
#[must_use]
pub fn without_numbers(subject: &str, prefix: &ConversationPrefix) -> String {
    let mut parts = subject.split('[');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (mark, kept) = bracketed_number(part, prefix).map_or(('[', part), |(_, rest)| (' ', rest));
        out.push(mark);
        out.push_str(kept);
    }
    out
}

/// L'adresse de l'expéditeur, sauf si le serveur de confiance voit DMARC échouer (`fail`, `permerror`) : un tel email
/// n'est le contact de personne. Sans vérification (`Unknown`) ou avec `none`, l'adresse compte (relecture de P1-T5a).
pub fn claimed_sender(email: &ParsedEmail) -> Option<&EmailAddress> {
    let failed = |auth: &AuthResults| match auth {
        AuthResults::Trusted(verified) => matches!(verified.dmarc, Some(AuthVerdict::Fail | AuthVerdict::PermError)),
        AuthResults::Unknown => false,
    };
    if failed(&email.auth) { None } else { email.from.address.as_ref() }
}

/// Rattaché par les en-têtes, le sujet ou un avis de non-remise sans DMARC `pass` du serveur de confiance pour le domaine exact du `From` :
/// rien ne prouve que le message vient du contact (un `[WS-n]` ou un Message-ID se devine ou se recopie, relecture du
/// 7 déc. 2026). Il reste dans le fil, mais l'agent en est averti. Le jeton signé prouve l'adresse de réponse : pas d'alerte.
pub fn attached_unverified(decision: &ThreadDecision, auth: &AuthResults, from_domain: Option<&str>) -> bool {
    let by_guessable_key = matches!(
        decision,
        ThreadDecision::Attach { via: ThreadVia::Headers | ThreadVia::Subject, .. }
            | ThreadDecision::Bounce { .. }
            | ThreadDecision::AckBounce { .. }
    );
    by_guessable_key && !dmarc_aligned(auth, from_domain)
}

pub fn resolve_thread(input: &ThreadInput, known: &[KnownConversation]) -> ThreadDecision {
    resolve(input.token, &input.header_matches, input.subject_match, known)
}

/// La suite `open` déjà ouverte par le même expéditeur après la conversation citée, et encore active, plutôt qu'une
/// deuxième (P1-T17b). Rattachée comme par les en-têtes : même un jeton signé ne vaut que pour la conversation citée, donc
/// l'agent est averti si rien ne prouve l'expéditeur (`attached_unverified`).
#[must_use]
pub fn follow_up(decision: ThreadDecision, open: Option<ConversationId>) -> ThreadDecision {
    match (decision, open) {
        (ThreadDecision::NewLinked { .. }, Some(conversation)) => {
            ThreadDecision::Attach { conversation, via: ThreadVia::Headers, sender: SenderCheck::Contact }
        }
        (decision, _) => decision,
    }
}

/// Forme sur des tranches, pour les preuves Kani (K7).
pub(crate) fn resolve(
    token: TokenCheck,
    headers: &[ConversationId],
    subject: Option<ConversationId>,
    known: &[KnownConversation],
) -> ThreadDecision {
    let find = |id: ConversationId| known.iter().find(|k| k.id == id).copied();
    if let TokenCheck::Valid(id) = token
        && let Some(found) = find(id)
    {
        return attach(found, ThreadVia::Token);
    }
    let matches = || headers.iter().filter_map(|id| find(*id));
    if let Some(own) = matches().find(|k| k.sender == SenderCheck::Contact) {
        return attach(own, ThreadVia::Headers);
    }
    if let Some(other) = matches().next() {
        return ThreadDecision::NewLinked { previous: other.id, sender: SenderCheck::Mismatch };
    }
    match subject.and_then(find) {
        Some(found) if found.sender == SenderCheck::Contact => attach(found, ThreadVia::Subject),
        _ => ThreadDecision::New,
    }
}

fn attach(found: KnownConversation, via: ThreadVia) -> ThreadDecision {
    match found.state {
        ConversationState::Closed => ThreadDecision::NewLinked { previous: found.id, sender: found.sender },
        ConversationState::Active | ConversationState::Spam => {
            ThreadDecision::Attach { conversation: found.id, via, sender: found.sender }
        }
    }
}
