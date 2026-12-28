//! Ce que l'outil envoie par email, réglé à l'écran (P2-T37b, F-ADMIN-1) : les réponses, les accusés de réception et l'email
//! canari. Le serveur garde le dernier mot : un verrou de sa configuration, ou un secret absent, éteint tout de même.

/// Ce qui part vers les personnes qui écrivent. Un accusé ne part jamais sans les réponses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Sending {
    #[default]
    Off,
    Replies,
    RepliesAndAcks,
}

impl Sending {
    pub const ALL: [Self; 3] = [Self::Off, Self::Replies, Self::RepliesAndAcks];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Replies => "replies",
            Self::RepliesAndAcks => "replies_acks",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Outgoing {
    pub sending: Sending,
    /// Chaque boîte s'écrit à elle-même une fois par heure (P2-T17).
    pub canary: bool,
}

impl Outgoing {
    pub fn acks(self) -> bool {
        self.sending == Sending::RepliesAndAcks
    }

    /// Passer de `old` à `self` fait-il partir plus d'emails ?
    pub fn sends_more_than(self, old: Self) -> bool {
        self.sending > old.sending || self.canary && !old.canary
    }
}

/// Ce qui empêche l'envoi, quoi que dise l'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    /// La configuration du serveur dit `send_replies = false`.
    Server,
    /// Aucun dossier de secrets : aucune boîte ne peut s'ouvrir.
    Secrets,
    /// Le secret `reply_key`, qui signe l'adresse de réponse, manque.
    ReplyKey,
}

impl Lock {
    /// L'email canari part-il quand même ? Il n'écrit qu'à la boîte elle-même, sans adresse signée.
    pub fn allows_canary(self) -> bool {
        self != Self::Secrets
    }
}

/// Ce que dit le serveur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ground {
    /// Vaut tant que rien n'est enregistré à l'écran.
    pub start: Outgoing,
    pub lock: Option<Lock>,
    /// L'adresse publique de cette installation.
    pub origin: String,
}

/// Ce qui est enregistré à l'écran, et l'adresse de l'installation où une personne l'a décidé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub outgoing: Outgoing,
    pub origin: String,
}

impl Ground {
    /// Décidé pour une autre adresse : une base copiée ailleurs n'écrit à personne avant qu'un propriétaire le confirme.
    pub fn is_elsewhere(&self, decided: Option<&Chosen>) -> bool {
        decided.is_some_and(|decided| decided.origin != self.origin)
    }

    /// L'outil peut-il se servir des boîtes pour l'équipe : ses annonces (sécurité comprise) et le contrôle des envois au
    /// résultat inconnu ? « Rien » à l'écran n'éteint que ce qui part aux personnes : un compte volé ne fait pas taire les alertes.
    pub fn serves_team(&self, decided: Option<&Chosen>) -> bool {
        let chosen = decided.is_some() || self.start.sending != Sending::Off;
        chosen && self.lock.is_none() && !self.is_elsewhere(decided)
    }

    /// Ce qui part vraiment.
    pub fn in_force(&self, decided: Option<&Chosen>) -> Outgoing {
        let wanted = match decided {
            None => self.start,
            Some(_) if self.is_elsewhere(decided) => Outgoing::default(),
            Some(decided) => decided.outgoing,
        };
        self.lock
            .map_or(wanted, |lock| Outgoing { sending: Sending::Off, canary: wanted.canary && lock.allows_canary() })
    }
}
