//! Fichiers joints au formulaire de contact (P3-T3d) : lecture du corps (la demande sur la première ligne, puis les fichiers bout à
//! bout) et places d'envoi. Tout est borné en taille et en temps.

use std::sync::Mutex;

use axum::body::BodyDataStream;
use domain::audit::IpHash;
use domain::{Timestamp, limits};
use futures_util::StreamExt;
use tokio::time::{Instant, timeout, timeout_at};

use crate::contact_form::No;
use crate::rate_limit::RateLimiter;

/// Envois de fichiers en cours, et volume gardé chaque jour. Un réseau seul n'épuise ni l'un, ni l'autre.
pub(crate) struct Uploads {
    /// Réseau de chaque envoi en cours, au plus `WIDGET_UPLOADS_MAX`.
    running: Mutex<Vec<IpHash>>,
    /// En Mio commencés.
    network_volume: RateLimiter<IpHash>,
    volume: RateLimiter<()>,
}

/// Une place d'envoi, rendue quand elle est abandonnée.
pub(crate) struct Slot<'a> {
    uploads: &'a Uploads,
    network: IpHash,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if let Ok(mut running) = self.uploads.running.lock()
            && let Some(mine) = running.iter().position(|network| *network == self.network)
        {
            running.swap_remove(mine);
        }
    }
}

impl Uploads {
    pub(crate) fn new() -> Self {
        let day = limits::WIDGET_FILES_WINDOW;
        Self {
            running: Mutex::new(Vec::new()),
            network_volume: RateLimiter::new(day, limits::WIDGET_FILES_MIB_PER_NETWORK),
            volume: RateLimiter::new(day, limits::WIDGET_FILES_MIB),
        }
    }

    /// Prend une place, s'il en reste une et si le volume du jour n'est pas atteint.
    pub(crate) fn enter(&self, network: &IpHash, now: Timestamp) -> Option<Slot<'_>> {
        if self.volume.is_full(&(), now) {
            tracing::warn!("formulaire de contact : volume de fichiers du jour atteint, fichiers refusés");
            return None;
        }
        let mut running = self.running.lock().ok()?;
        let mine = running.iter().filter(|other| *other == network).count();
        if self.network_volume.is_full(network, now)
            || mine >= limits::WIDGET_UPLOADS_PER_NETWORK
            || running.len() >= limits::WIDGET_UPLOADS_MAX
        {
            return None;
        }
        running.push(*network);
        Some(Slot { uploads: self, network: *network })
    }

    /// Compte les fichiers d'une demande créée. Des envois simultanés peuvent dépasser la limite de leur propre poids.
    pub(crate) fn count(&self, network: &IpHash, bytes: usize, now: Timestamp) {
        for _ in 0..bytes.div_ceil(limits::MIB) {
            let _ = (self.network_volume.hit(*network, now), self.volume.hit((), now));
        }
    }
}

/// Le corps jusqu'au premier retour à la ligne, au plus `WIDGET_BODY_MAX_BYTES`, et ce qui a déjà été reçu après lui.
pub(crate) async fn first_line(parts: &mut BodyDataStream) -> Result<(Vec<u8>, Vec<u8>), No> {
    let mut line = Vec::new();
    while let Some(part) = parts.next().await {
        let part = part.map_err(|_| No::Refused)?;
        let mut pieces = part.splitn(2, |byte| *byte == b'\n');
        line.extend_from_slice(pieces.next().unwrap_or_default());
        if line.len() > limits::WIDGET_BODY_MAX_BYTES {
            return Err(No::MessageTooLong);
        }
        if let Some(rest) = pieces.next() {
            return Ok((line, rest.to_vec()));
        }
    }
    Ok((line, Vec::new()))
}

/// Les fichiers, bout à bout : la lecture s'arrête au premier morceau qui dépasse `total`, ou quand l'envoi traîne.
pub(crate) async fn contents(parts: &mut BodyDataStream, start: Vec<u8>, total: usize) -> Result<Vec<u8>, No> {
    let end = Instant::now() + limits::WIDGET_UPLOAD_MAX;
    let mut read = start;
    read.reserve_exact(total.saturating_sub(read.len()));
    while read.len() <= total {
        let next = timeout(limits::WIDGET_UPLOAD_STALL_MAX, parts.next());
        let Ok(Ok(part)) = timeout_at(end, next).await else { return Err(No::Late) };
        let Some(part) = part else { break };
        read.extend_from_slice(&part.map_err(|_| No::Refused)?);
    }
    Ok(read)
}

/// Après un refus, lit la suite de l'envoi sans la garder, au plus le poids d'une demande et `WIDGET_DRAIN_MAX` : sinon la
/// connexion serait coupée pendant que le navigateur envoie encore, et la personne ne lirait pas pourquoi.
pub(crate) async fn drain(parts: &mut BodyDataStream) {
    let mut left = limits::WIDGET_MAX_ATTACHMENTS_BYTES.saturating_add(limits::WIDGET_BODY_MAX_BYTES);
    let rest = async {
        while let Some(Ok(part)) = parts.next().await {
            left = left.saturating_sub(part.len());
            if left == 0 {
                break;
            }
        }
    };
    let _ = timeout(limits::WIDGET_DRAIN_MAX, rest).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: i64) -> Timestamp {
        Timestamp::from_unix_micros(1_796_000_000_000_000 + day * 86_400_000_000).unwrap()
    }

    /// Places par réseau et en tout, rendues ; volume du jour par réseau et en tout, en Mio commencés.
    #[test]
    fn ac_p3_t3_upload_slots_and_daily_volume() {
        let net = |n: u8| IpHash::from_bytes([n; 32]);
        let uploads = Uploads::new();
        let mut held = Vec::new();
        for n in 0..3 {
            for _ in 0..limits::WIDGET_UPLOADS_PER_NETWORK {
                held.push(uploads.enter(&net(n), at(0)).unwrap());
            }
            assert!(uploads.enter(&net(n), at(0)).is_none(), "réseau {n}");
        }
        assert_eq!(held.len(), limits::WIDGET_UPLOADS_MAX);
        assert!(uploads.enter(&net(9), at(0)).is_none(), "plus de place");
        drop(held.pop());
        assert!(uploads.enter(&net(1), at(0)).is_none(), "la place rendue est celle du réseau 2");
        assert!(uploads.enter(&net(2), at(0)).is_some());
        held.clear();

        let mib = limits::MIB;
        uploads.count(&net(0), mib * 58, at(0));
        uploads.count(&net(0), 1, at(0));
        assert!(uploads.enter(&net(0), at(0)).is_some());
        uploads.count(&net(0), 1, at(0));
        assert!(uploads.enter(&net(0), at(0)).is_none() && uploads.enter(&net(1), at(0)).is_some());
        for n in 1..5 {
            assert!(uploads.enter(&net(9), at(0)).is_some());
            uploads.count(&net(n), mib * 60, at(0));
        }
        assert!(uploads.enter(&net(9), at(0)).is_none(), "volume du jour atteint");
        assert!(uploads.enter(&net(9), at(1)).is_some() && uploads.enter(&net(0), at(1)).is_some());
    }
}
