//! P0-T8b2a : IP du client, empreinte à clé de l'IP et limitation des tentatives de connexion (SECURITY §3, §8).
//! L'IP ne vient que de la socket (développement) ou de l'en-tête qu'écrit Caddy (staging, production), jamais d'un
//! en-tête choisi par le client (correction B du plan T8b). Table de limitation pleine : la clé la plus
//! ancienne est évincée (relecture de sécurité de P0, M1).

use std::error::Error;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue};
use domain::audit::IpHash;
use domain::{Timestamp, limits};
use web::client_ip::{ClientIpSource, client_ip, ip_hash, ip_prefix_hash};
use web::pending::Pending;
use web::rate_limit::{RateLimiter, Verdict};
use web::{IpHashKey, PublicOrigin};

type R<T> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_796_000_000_000_000;

fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(*name, HeaderValue::from_static(value));
    }
    map
}

fn ip(text: &str) -> R<IpAddr> {
    Ok(text.parse()?)
}

#[test]
fn ac_p0_t8b_client_ip_only_from_trusted_proxy() -> R<()> {
    let caddy: SocketAddr = "172.18.0.3:44120".parse()?;
    let proxy = ClientIpSource::parse("proxy", &PublicOrigin::parse("https://support.example.org")?)?;
    let spoofed =
        [("x-forwarded-for", "198.51.100.1"), ("x-real-ip", "198.51.100.2"), ("forwarded", "for=198.51.100.3")];
    assert_eq!(client_ip(&proxy, &headers(&spoofed), Some(caddy)), None, "jamais un en-tête du client ni la socket");
    let set_by_caddy = [spoofed.as_slice(), &[("x-waqf-client-ip", "203.0.113.7")]].concat();
    assert_eq!(client_ip(&proxy, &headers(&set_by_caddy), Some(caddy)), Some(ip("203.0.113.7")?));
    assert_eq!(client_ip(&proxy, &headers(&[("x-waqf-client-ip", "2001:db8::7")]), None), Some(ip("2001:db8::7")?));
    for bad in [
        &[("x-waqf-client-ip", "203.0.113.7"), ("x-waqf-client-ip", "203.0.113.8")][..],
        &[("x-waqf-client-ip", "203.0.113.7:443")],
        &[("x-waqf-client-ip", "203.0.113.7, 10.0.0.1")],
        &[("x-waqf-client-ip", "localhost")],
        &[("x-waqf-client-ip", "")],
    ] {
        assert_eq!(client_ip(&proxy, &headers(bad), Some(caddy)), None, "{bad:?}");
    }

    // Développement : la socket seulement, même si un en-tête est présent.
    let peer = ClientIpSource::parse("peer", &PublicOrigin::parse("http://localhost:8080")?)?;
    let local: SocketAddr = "127.0.0.1:53000".parse()?;
    let forged = headers(&[("x-waqf-client-ip", "203.0.113.7")]);
    assert_eq!(client_ip(&peer, &forged, Some(local)), Some(ip("127.0.0.1")?));
    assert_eq!(client_ip(&peer, &forged, None), None);
    Ok(())
}

/// Exigence de l'architecte : derrière Caddy, toutes les requêtes viennent de la même socket, la limite par IP deviendrait
/// une limite globale. `peer` n'est donc admis que pour une origine locale.
#[test]
fn ac_p0_t8b_client_ip_peer_refused_off_localhost() -> R<()> {
    for origin in ["http://localhost:8080", "http://127.0.0.1:8080", "http://[::1]:8080", "https://localhost"] {
        assert!(ClientIpSource::parse("peer", &PublicOrigin::parse(origin)?).is_ok(), "{origin}");
    }
    let public = PublicOrigin::parse("https://support.example.org")?;
    assert!(ClientIpSource::parse("peer", &public).is_err());
    assert!(ClientIpSource::parse("proxy", &public).is_ok());
    for bad in ["", "Peer", "x-forwarded-for", "auto"] {
        assert!(ClientIpSource::parse(bad, &public).is_err(), "{bad:?}");
    }
    Ok(())
}

#[test]
fn ac_p0_t8b_ip_hash_keyed_and_grouped() -> R<()> {
    let key = IpHashKey::from_hex(&"21".repeat(32))?;
    let other = IpHashKey::from_hex(&"22".repeat(32))?;
    assert!(IpHashKey::from_hex(&"21".repeat(31)).is_err(), "au moins 32 octets");
    assert!(IpHashKey::from_hex("zz").is_err());
    assert_eq!(format!("{key:?}"), "IpHashKey(<masquée>)");

    let v4 = ip("203.0.113.7")?;
    assert_ne!(ip_hash(&key, v4), ip_hash(&other, v4), "empreinte à clé");
    assert_ne!(ip_hash(&key, v4), ip_hash(&key, ip("203.0.113.8")?));
    assert_eq!(ip_hash(&key, v4), ip_hash(&key, ip("::ffff:203.0.113.7")?), "IPv4 encapsulée en IPv6 : même client");
    // Un client IPv6 dispose de tout un /64 : on le compte comme une seule adresse.
    assert_eq!(ip_hash(&key, ip("2001:db8:1:2::1")?), ip_hash(&key, ip("2001:db8:1:2:ffff::9")?));
    assert_ne!(ip_hash(&key, ip("2001:db8:1:2::1")?), ip_hash(&key, ip("2001:db8:1:3::1")?));
    Ok(())
}

fn key(n: u16) -> IpHash {
    let mut bytes = [0; 32];
    for (slot, byte) in bytes.iter_mut().zip(n.to_be_bytes()) {
        *slot = byte;
    }
    IpHash::from_bytes(bytes)
}

fn after(start: Timestamp, elapsed: Duration) -> R<Timestamp> {
    Ok(start.checked_add(elapsed)?)
}

#[test]
fn ac_p0_t8b_rate_limit_counts_per_window() -> R<()> {
    let limiter = RateLimiter::login();
    let start = Timestamp::from_unix_micros(NOW)?;
    for _ in 0..limits::LOGIN_MAX_ATTEMPTS_PER_IP {
        assert_eq!(limiter.hit(key(1), start), Verdict::Allowed);
    }
    assert_eq!(limiter.hit(key(1), start), Verdict::Limited);
    assert_eq!(limiter.hit(key(2), start), Verdict::Allowed, "une autre IP n'est pas touchée");
    let almost = after(start, limits::LOGIN_ATTEMPT_WINDOW - Duration::from_micros(1))?;
    assert_eq!(limiter.hit(key(1), almost), Verdict::Limited);
    assert_eq!(limiter.hit(key(1), after(start, limits::LOGIN_ATTEMPT_WINDOW)?), Verdict::Allowed, "fenêtre écoulée");
    Ok(())
}

/// Relecture de sécurité de P0 (M1) : table pleine, la clé la plus ancienne est évincée au lieu de refuser toute IP
/// nouvelle (changement de règle accepté par l'architecte : la disponibilité prime, une passkey ne se devine pas).
#[test]
fn ac_p0_t8b_rate_limit_full_evicts_oldest() -> R<()> {
    let limiter = RateLimiter::login();
    let start = Timestamp::from_unix_micros(NOW)?;
    let next = after(start, Duration::from_micros(1))?;
    let max = u16::try_from(limits::RATE_LIMIT_ENTRIES_MAX)?;
    assert_eq!(limiter.hit(key(0), start), Verdict::Allowed);
    for n in 1..max {
        assert_eq!(limiter.hit(key(n), next), Verdict::Allowed);
    }
    assert_eq!(limiter.hit(key(max), next), Verdict::Allowed, "table pleine : la nouvelle IP passe");
    for _ in 1..limits::LOGIN_MAX_ATTEMPTS_PER_IP {
        assert_eq!(limiter.hit(key(1), next), Verdict::Allowed);
    }
    assert_eq!(limiter.hit(key(1), next), Verdict::Limited, "les autres compteurs sont gardés");
    Ok(())
}

/// Relecture de sécurité de P0 (M1) : au plus `LOGIN_PENDING_PER_IP_MAX` cérémonies par empreinte d'IP, la plus
/// ancienne de cette IP remplacée ; les autres IP ne sont pas touchées.
#[test]
fn ac_p0_t8b_login_pending_capped_per_ip() -> R<()> {
    let pending = Pending::new(limits::LOGIN_CHALLENGE_VALIDITY, limits::LOGIN_PENDING_MAX);
    let start = Timestamp::from_unix_micros(NOW)?;
    let per_ip = u8::try_from(limits::LOGIN_PENDING_PER_IP_MAX)?;
    assert!(pending.put_capped(key(2), [99], 99, start));
    for n in 0..=per_ip {
        assert!(pending.put_capped(key(1), [n], n, after(start, Duration::from_micros(u64::from(n)))?));
    }
    let now = after(start, Duration::from_secs(1))?;
    assert_eq!(pending.take(&[0], now), None, "la plus ancienne de cette IP est remplacée");
    for n in 1..=per_ip {
        assert_eq!(pending.take(&[n], now), Some(n));
    }
    assert_eq!(pending.take(&[99], now), Some(99), "autre IP intacte");

    // Table pleine : refus, sans évincer les cérémonies des autres.
    let full = Pending::new(limits::LOGIN_CHALLENGE_VALIDITY, 2);
    assert!(full.put_capped(key(1), [1], 1, start) && full.put_capped(key(2), [2], 2, start));
    assert!(!full.put_capped(key(3), [3], 3, start));
    Ok(())
}

/// Relecture de sécurité de P0 (M1) : seconde limite par réseau, /48 en IPv6 et /24 en IPv4, avec une empreinte
/// distincte de celle de l'IP.
#[test]
fn ac_p0_t8b_ip_prefix_hash_groups_networks() -> R<()> {
    let key = IpHashKey::from_hex(&"07".repeat(32))?;
    let prefix = |text: &str| -> R<IpHash> { ip_prefix_hash(&key, ip(text)?).ok_or_else(|| "empreinte".into()) };
    assert_eq!(prefix("2001:db8:1:1::1")?, prefix("2001:db8:1:ffff::9")?, "même /48");
    assert_ne!(prefix("2001:db8:1::1")?, prefix("2001:db8:2::1")?);
    assert_eq!(prefix("203.0.113.7")?, prefix("203.0.113.200")?, "même /24");
    assert_eq!(prefix("203.0.113.7")?, prefix("::ffff:203.0.113.9")?, "IPv4 encapsulée");
    assert_ne!(prefix("203.0.113.7")?, prefix("203.0.114.7")?);
    assert_ne!(Some(prefix("203.0.113.7")?), ip_hash(&key, ip("203.0.113.7")?), "jamais l'empreinte de l'IP");
    let limiter = RateLimiter::login_prefix();
    let start = Timestamp::from_unix_micros(NOW)?;
    for _ in 0..limits::LOGIN_MAX_ATTEMPTS_PER_PREFIX {
        assert_eq!(limiter.hit(prefix("2001:db8:1::1")?, start), Verdict::Allowed);
    }
    assert_eq!(limiter.hit(prefix("2001:db8:1::1")?, start), Verdict::Limited);
    Ok(())
}

/// Relecture du lot 9c : la lecture sensible n'est marquée qu'après une inscription réussie. `already_counted` ne
/// compte rien : tant que `hit` n'a pas suivi (écriture échouée ou en cours), la lecture suivante réécrit.
#[test]
fn ac_p1_t8b_sensitive_view_marked_only_after_write() -> R<()> {
    let limiter = RateLimiter::sensitive_view();
    let start = Timestamp::from_unix_micros(NOW)?;
    let k = [7u8; 32];
    assert!(!limiter.already_counted(&k, start));
    assert!(!limiter.already_counted(&k, start), "regarder ne marque pas");
    assert_eq!(limiter.hit(k, start), Verdict::Allowed);
    assert!(limiter.already_counted(&k, start));
    assert!(!limiter.already_counted(&k, after(start, limits::SENSITIVE_VIEW_AUDIT_WINDOW)?), "fenêtre écoulée");
    Ok(())
}
