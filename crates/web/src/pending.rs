//! Cérémonies WebAuthn en cours (P0-T8a, P0-T8b) : l'état de webauthn-rs entre les options et la réponse de
//! l'authentificateur reste en mémoire, borné, expiré, jamais sérialisé. Pour la connexion, ouverte à tous, au plus
//! `limits::LOGIN_PENDING_PER_IP_MAX` par empreinte d'IP (relecture de sécurité de P0, M1).

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::Duration;

use domain::audit::IpHash;
use domain::{Timestamp, limits};

struct Entry<T> {
    started: Timestamp,
    owner: Option<IpHash>,
    value: T,
}

/// Au plus `max` cérémonies, chacune valable `validity`.
pub struct Pending<K, T> {
    validity: Duration,
    max: usize,
    map: Mutex<HashMap<K, Entry<T>>>,
}

impl<K: Eq + Hash + Clone, T> Pending<K, T> {
    #[must_use]
    pub fn new(validity: Duration, max: usize) -> Self {
        Self { validity, max, map: Mutex::new(HashMap::new()) }
    }

    fn live(&self, started: Timestamp, now: Timestamp) -> bool {
        // Horloge revenue avant le début (`None`) : expiré, par prudence.
        now.duration_since(started).is_some_and(|age| age < self.validity)
    }

    fn insert(&self, key: K, owner: Option<IpHash>, value: T, now: Timestamp) -> bool {
        let Ok(mut map) = self.map.lock() else { return false };
        map.retain(|_, entry| self.live(entry.started, now));
        if let Some(owner) = owner {
            let mine = map.iter().filter(|(_, entry)| entry.owner == Some(owner));
            if mine.clone().count() >= limits::LOGIN_PENDING_PER_IP_MAX {
                let oldest = mine.min_by_key(|(_, entry)| entry.started).map(|(key, _)| key.clone());
                if let Some(oldest) = oldest {
                    map.remove(&oldest);
                }
            }
        }
        if map.len() >= self.max && !map.contains_key(&key) {
            return false;
        }
        map.insert(key, Entry { started: now, owner, value });
        true
    }

    /// Range un état (en remplaçant celui de la même clé). Refuse si la table est pleine, sans rien évincer.
    pub fn put(&self, key: K, value: T, now: Timestamp) -> bool {
        self.insert(key, None, value, now)
    }

    /// Comme `put`, pour une cérémonie ouverte depuis l'IP `owner` : au-delà de `limits::LOGIN_PENDING_PER_IP_MAX`, la
    /// plus ancienne de cette IP est remplacée, sans toucher aux autres.
    pub fn put_capped(&self, owner: IpHash, key: K, value: T, now: Timestamp) -> bool {
        self.insert(key, Some(owner), value, now)
    }

    /// Range un état sans jamais refuser pour cause de table pleine : le plus ancien cède alors sa place. Pour un
    /// état que son propriétaire peut redemander (aperçu d'email) : une table pleine ne bloque personne durablement ; `false` seulement si la table est inutilisable.
    pub fn put_evicting(&self, key: K, value: T, now: Timestamp) -> bool {
        let Ok(mut map) = self.map.lock() else { return false };
        map.retain(|_, entry| self.live(entry.started, now));
        if map.len() >= self.max && !map.contains_key(&key) {
            let oldest = map.iter().min_by_key(|(_, entry)| entry.started).map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                map.remove(&oldest);
            }
        }
        map.insert(key, Entry { started: now, owner: None, value });
        true
    }

    /// Retire l'état de cette clé, s'il n'a pas expiré.
    pub fn take(&self, key: &K, now: Timestamp) -> Option<T> {
        let entry = self.map.lock().ok()?.remove(key)?;
        self.live(entry.started, now).then_some(entry.value)
    }
}
