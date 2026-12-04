//! IP du client (P0-T8b2a, SECURITY §8) : lue à un seul endroit, jamais gardée en clair, seulement son empreinte à clé.
//! Derrière Caddy, la socket est celle de Caddy : l'IP vient de l'en-tête `X-Waqf-Client-Ip`, que Caddy écrase
//! toujours (`header_up … {remote_host}`). Aucun autre en-tête (`X-Forwarded-For`, `Forwarded`) n'est lu.

use std::net::{IpAddr, SocketAddr};

use axum::http::HeaderMap;
use domain::audit::IpHash;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::settings::{IpHashKey, PublicOrigin, SettingsError};

/// En-tête posé par Caddy (deploy/staging/Caddyfile).
pub const CLIENT_IP_HEADER: &str = "x-waqf-client-ip";

/// D'où vient l'IP du client. Pas de valeur par défaut : `client_ip` est exigé dans la configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientIpSource {
    /// Adresse de la socket : seulement pour une origine locale, sinon toutes les requêtes auraient l'IP du proxy
    /// et la limite par IP deviendrait une limite globale.
    Peer,
    /// En-tête `CLIENT_IP_HEADER` écrit par le proxy de confiance.
    Proxy,
}

impl ClientIpSource {
    pub fn parse(value: &str, origin: &PublicOrigin) -> Result<Self, SettingsError> {
        match value {
            "proxy" => Ok(Self::Proxy),
            "peer" if origin.is_local() => Ok(Self::Peer),
            _ => Err(SettingsError::InvalidClientIp),
        }
    }
}

/// IP du client, ou `None` si elle manque ou est ambiguë (l'appelant refuse alors la requête : jamais d'IP supposée).
#[must_use]
pub fn client_ip(source: &ClientIpSource, headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
    match source {
        ClientIpSource::Peer => peer.map(|addr| addr.ip()),
        ClientIpSource::Proxy => {
            let mut values = headers.get_all(CLIENT_IP_HEADER).iter();
            let (Some(value), None) = (values.next(), values.next()) else { return None };
            value.to_str().ok()?.parse().ok()
        }
    }
}

/// Empreinte HMAC-SHA-256 à clé de l'IP. Une IPv4 encapsulée en IPv6 compte comme l'IPv4, et une IPv6 par son /64
/// (un client en dispose entièrement). `None` seulement si la clé est refusée par HMAC (jamais : toute taille convient).
#[must_use]
pub fn ip_hash(key: &IpHashKey, ip: IpAddr) -> Option<IpHash> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
    match ip.to_canonical() {
        IpAddr::V4(v4) => mac.update(&v4.octets()),
        IpAddr::V6(v6) => mac.update(&(v6.to_bits() >> 64).to_be_bytes()),
    }
    Some(IpHash::from_bytes(mac.finalize().into_bytes().into()))
}

/// Empreinte HMAC-SHA-256 à clé du réseau de l'IP, pour la seconde limite de la connexion (relecture de sécurité de
/// P0, M1) : /24 en IPv4, /48 en IPv6 (ce qu'un tunnel gratuit fournit). Séparée de `ip_hash` par un préfixe.
#[must_use]
pub fn ip_prefix_hash(key: &IpHashKey, ip: IpAddr) -> Option<IpHash> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
    mac.update(b"waqf:ip-prefix:");
    match ip.to_canonical() {
        IpAddr::V4(v4) => mac.update(&(v4.to_bits() >> 8).to_be_bytes()),
        IpAddr::V6(v6) => mac.update(&(v6.to_bits() >> 80).to_be_bytes()),
    }
    Some(IpHash::from_bytes(mac.finalize().into_bytes().into()))
}
