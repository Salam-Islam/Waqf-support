//! Limitation des tentatives par empreinte d'IP (P0-T8b2a) ou d'adresse (P0-T8b3b), et des exports des chiffres et du journal d'audit par
//! compte (P2-T6b, P2-T24), en mémoire : une seule instance en P0 (OPERATIONS). Fenêtre fixe par clé ; table bornée qui, pleine, évince la clé la plus ancienne (relecture de
//! sécurité de P0, M1 : refuser toute clé nouvelle bloquait la connexion de tous).

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::Duration;

use domain::audit::IpHash;
use domain::ids::MailboxId;
use domain::{AgentId, Timestamp, limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    /// Trop de tentatives pour cette clé dans la fenêtre.
    Limited,
}

pub struct RateLimiter<K> {
    window: Duration,
    max: u32,
    table: Mutex<Table<K>>,
}

struct Table<K> {
    entries: HashMap<K, (Timestamp, u32)>,
    /// Dernier avertissement de table pleine : un par fenêtre au plus, sinon chaque requête d'une attaque en écrirait un.
    warned: Option<Timestamp>,
}

impl RateLimiter<IpHash> {
    /// Connexion : `LOGIN_MAX_ATTEMPTS_PER_IP` par `LOGIN_ATTEMPT_WINDOW`.
    #[must_use]
    pub fn login() -> Self {
        Self::new(limits::LOGIN_ATTEMPT_WINDOW, limits::LOGIN_MAX_ATTEMPTS_PER_IP)
    }

    /// Connexion, par réseau (`client_ip::ip_prefix_hash`) : `LOGIN_MAX_ATTEMPTS_PER_PREFIX` par `LOGIN_ATTEMPT_WINDOW`.
    #[must_use]
    pub fn login_prefix() -> Self {
        Self::new(limits::LOGIN_ATTEMPT_WINDOW, limits::LOGIN_MAX_ATTEMPTS_PER_PREFIX)
    }

    /// Pages du centre d'aide public : `HELP_PAGES_MAX_PER_IP` par `HELP_WINDOW`.
    #[must_use]
    pub fn help_pages() -> Self {
        Self::new(limits::HELP_WINDOW, limits::HELP_PAGES_MAX_PER_IP)
    }

    /// Ses images : `HELP_IMAGES_MAX_PER_IP` par `HELP_WINDOW`.
    #[must_use]
    pub fn help_images() -> Self {
        Self::new(limits::HELP_WINDOW, limits::HELP_IMAGES_MAX_PER_IP)
    }

    /// Avis sur les articles : `ARTICLE_FEEDBACK_MAX_PER_IP` par `ARTICLE_FEEDBACK_WINDOW`.
    pub(crate) fn feedback() -> Self {
        Self::new(limits::ARTICLE_FEEDBACK_WINDOW, limits::ARTICLE_FEEDBACK_MAX_PER_IP)
    }

    /// Les avis, par réseau.
    pub(crate) fn feedback_prefix() -> Self {
        Self::new(limits::ARTICLE_FEEDBACK_WINDOW, limits::ARTICLE_FEEDBACK_MAX_PER_PREFIX)
    }

    /// Les pages, par réseau (`client_ip::ip_prefix_hash`).
    pub(crate) fn help_pages_prefix() -> Self {
        Self::new(limits::HELP_WINDOW, limits::HELP_PAGES_MAX_PER_PREFIX)
    }

    /// Les images, par réseau.
    pub(crate) fn help_images_prefix() -> Self {
        Self::new(limits::HELP_WINDOW, limits::HELP_IMAGES_MAX_PER_PREFIX)
    }
}

impl RateLimiter<[u8; 32]> {
    /// Connexion par code de récupération : `RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT` par `RECOVERY_ATTEMPT_WINDOW`,
    /// par empreinte HMAC du couple (IP, adresse).
    #[must_use]
    pub fn recovery_ip_account() -> Self {
        Self::new(limits::RECOVERY_ATTEMPT_WINDOW, limits::RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT)
    }
}

impl RateLimiter<AgentId> {
    /// Export CSV des chiffres : `REPORT_EXPORT_MAX_PER_WINDOW` par `REPORT_EXPORT_WINDOW` et par compte.
    #[must_use]
    pub fn report_export() -> Self {
        Self::new(limits::REPORT_EXPORT_WINDOW, limits::REPORT_EXPORT_MAX_PER_WINDOW)
    }

    /// Export du journal d'audit : `AUDIT_EXPORT_MAX_PER_WINDOW` par `AUDIT_EXPORT_WINDOW` et par compte.
    pub(crate) fn audit_export() -> Self {
        Self::new(limits::AUDIT_EXPORT_WINDOW, limits::AUDIT_EXPORT_MAX_PER_WINDOW)
    }
}

impl RateLimiter<MailboxId> {
    /// Essais d'une boîte mail : `MAILBOX_TESTS_PER_WINDOW` par `MAILBOX_TEST_WINDOW` et par boîte.
    pub(crate) fn mailbox_tests() -> Self {
        Self::new(limits::MAILBOX_TEST_WINDOW, limits::MAILBOX_TESTS_PER_WINDOW)
    }
}

impl<K: Eq + Hash + Clone> RateLimiter<K> {
    pub(crate) fn new(window: Duration, max: u32) -> Self {
        Self { window, max, table: Mutex::new(Table { entries: HashMap::new(), warned: None }) }
    }

    /// `ip` a-t-elle atteint sa limite à `now` ? Ne compte rien.
    pub(crate) fn is_full(&self, ip: &K, now: Timestamp) -> bool {
        let Ok(table) = self.table.lock() else { return true };
        let open = |start: Timestamp| now.duration_since(start).is_none_or(|age| age < self.window);
        table.entries.get(ip).is_some_and(|(start, count)| open(*start) && *count >= self.max)
    }

    /// Compte une tentative de `ip` (ou de l'adresse) à `now`.
    pub fn hit(&self, ip: K, now: Timestamp) -> Verdict {
        // Verrou empoisonné (jamais : aucune panique sous le verrou) : refus, par prudence.
        let Ok(mut table) = self.table.lock() else { return Verdict::Limited };
        let Table { entries, warned } = &mut *table;
        // Horloge revenue avant le début d'une fenêtre (`None`) : la fenêtre continue, par prudence.
        let open = |start: Timestamp| now.duration_since(start).is_none_or(|age| age < self.window);
        entries.retain(|_, (start, _)| open(*start));
        if let Some((_, count)) = entries.get_mut(&ip) {
            if *count >= self.max {
                return Verdict::Limited;
            }
            *count = count.saturating_add(1);
            return Verdict::Allowed;
        }
        if entries.len() >= limits::RATE_LIMIT_ENTRIES_MAX {
            if !warned.is_some_and(open) {
                *warned = Some(now);
                tracing::warn!("table de limitation pleine : la clé la plus ancienne est évincée");
            }
            let oldest = entries.iter().min_by_key(|(_, (start, _))| *start).map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                entries.remove(&oldest);
            }
        }
        entries.insert(ip, (now, 1));
        Verdict::Allowed
    }
}
