//! Limitation des tentatives par empreinte d'IP (P0-T8b2a) ou d'adresse (P0-T8b3b), en mémoire : une seule instance en
//! P0 (OPERATIONS). Fenêtre fixe par clé ; table bornée qui, pleine, évince la clé la plus ancienne (relecture de
//! sécurité de P0, M1 : refuser toute clé nouvelle bloquait la connexion de tous).

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::Duration;

use domain::audit::IpHash;
use domain::{Timestamp, limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    /// Trop de tentatives pour cette clé dans la fenêtre.
    Limited,
}

pub struct RateLimiter<K> {
    window: Duration,
    max: u32,
    entries: Mutex<HashMap<K, (Timestamp, u32)>>,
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
}

impl RateLimiter<[u8; 32]> {
    /// Connexion par code de récupération : `RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT` par `RECOVERY_ATTEMPT_WINDOW`,
    /// par empreinte HMAC du couple (IP, adresse).
    #[must_use]
    pub fn recovery_ip_account() -> Self {
        Self::new(limits::RECOVERY_ATTEMPT_WINDOW, limits::RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT)
    }
}

impl RateLimiter<[u8; 32]> {
    /// Lecture d'une demande sensible : une inscription au journal par clé (agent, demande) et par
    /// `SENSITIVE_VIEW_AUDIT_WINDOW` (audit du 9 déc. 2026, M7).
    #[must_use]
    pub fn sensitive_view() -> Self {
        Self::new(limits::SENSITIVE_VIEW_AUDIT_WINDOW, 1)
    }
}

impl<K: Eq + Hash + Clone> RateLimiter<K> {
    /// Vrai si `key` a déjà atteint son maximum dans sa fenêtre à `now`, sans rien compter. Verrou empoisonné :
    /// faux, pour que l'appelant refasse son inscription plutôt que de l'omettre.
    pub fn already_counted(&self, key: &K, now: Timestamp) -> bool {
        let Ok(entries) = self.entries.lock() else { return false };
        entries.get(key).is_some_and(|(start, count)| {
            *count >= self.max && now.duration_since(*start).is_none_or(|age| age < self.window)
        })
    }

    fn new(window: Duration, max: u32) -> Self {
        Self { window, max, entries: Mutex::new(HashMap::new()) }
    }

    /// Compte une tentative de `ip` (ou de l'adresse) à `now`.
    pub fn hit(&self, ip: K, now: Timestamp) -> Verdict {
        // Verrou empoisonné (jamais : aucune panique sous le verrou) : refus, par prudence.
        let Ok(mut entries) = self.entries.lock() else { return Verdict::Limited };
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
            tracing::warn!("table de limitation pleine : la clé la plus ancienne est évincée");
            let oldest = entries.iter().min_by_key(|(_, (start, _))| *start).map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                entries.remove(&oldest);
            }
        }
        entries.insert(ip, (now, 1));
        Verdict::Allowed
    }
}
