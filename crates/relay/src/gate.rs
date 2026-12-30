//! Les contrôles du relais, sans réseau : la demande, les adresses, le nom dans le début du TLS.

use std::net::{IpAddr, SocketAddr};

use domain::ai_service::ServiceHost;
use rustls::server::Acceptor;

use crate::Refusal;

/// Nom demandé par `CONNECT nom:443 HTTP/1.1`. Les autres lignes ne servent pas : c'est la première qui décide.
pub fn asked_host(head: &[u8]) -> Result<ServiceHost, Refusal> {
    let text = std::str::from_utf8(head).map_err(|_| Refusal::Request)?;
    let first = text.split("\r\n").next().unwrap_or_default();
    let target = first.strip_prefix("CONNECT ").and_then(|rest| rest.strip_suffix(" HTTP/1.1"));
    let host = target.and_then(|target| target.strip_suffix(":443")).ok_or(Refusal::Request)?;
    ServiceHost::parse(host).map_err(|_| Refusal::Request)
}

/// Ce que dit le début du TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hello {
    Partial,
    For(ServiceHost),
    /// Pas du TLS, ou sans nom de service.
    Unreadable,
}

/// Lit le nom que le client annonce au service. Il doit être celui de la demande : sinon un passage ouvert pour un service de
/// la liste servirait à en joindre un autre, hébergé derrière la même adresse.
pub fn read_hello(start: &[u8]) -> Hello {
    let mut acceptor = Acceptor::default();
    let mut rest = start;
    while !rest.is_empty() {
        if acceptor.read_tls(&mut rest).is_err() {
            return Hello::Unreadable;
        }
        match acceptor.accept() {
            Ok(None) => {}
            Ok(Some(accepted)) => {
                let name = accepted.client_hello().server_name().map(ServiceHost::parse);
                return name.and_then(Result::ok).map_or(Hello::Unreadable, Hello::For);
            }
            Err(_) => return Hello::Unreadable,
        }
    }
    Hello::Partial
}

/// Au moins une adresse, et toutes sur Internet.
pub fn all_public(addresses: &[SocketAddr]) -> bool {
    !addresses.is_empty() && addresses.iter().all(|a| public(a.ip()))
}

/// Adresse d'Internet : ni la machine, ni un réseau privé, d'opérateur, de lien (métadonnées d'un hébergeur), réservé, de
/// documentation ou de diffusion ; ni 168.63.129.16, service interne d'Azure à une adresse d'apparence publique. En IPv6,
/// seulement 2000::/3, sans les plages de documentation ni celles qui cachent une adresse IPv4 (Teredo, 6to4). L'adresse
/// publique du serveur lui-même n'est pas reconnue : la liste fermée et le filtre de l'hôte s'en chargent.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            let reserved = matches!(
                (a, b, c),
                (0 | 224.., ..) | (100, 64..=127, _) | (192, 0, 0) | (192, 88, 99) | (198, 18 | 19, _)
            );
            let azure = v4.octets() == [168, 63, 129, 16];
            !(v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_documentation() || reserved || azure)
        }
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.segments();
            let documentation = (a == 0x2001 && b == 0x0db8) || (a == 0x3fff && b < 0x1000);
            a & 0xe000 == 0x2000 && a != 0x2002 && !(a == 0x2001 && b < 0x0200) && !documentation
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(addresses: &[&str]) -> Result<Vec<SocketAddr>, std::net::AddrParseError> {
        addresses.iter().map(|a| a.parse().map(|ip: IpAddr| SocketAddr::new(ip, 443))).collect()
    }

    /// Un nom de la liste ne mène jamais à la machine, à la pile ni à l'hébergeur, quoi que réponde le résolveur.
    #[test]
    fn ac_p6_t11_relay_refuses_inside_addresses() -> Result<(), Box<dyn std::error::Error>> {
        for inside in [
            "127.0.0.1",
            "10.0.0.5",
            "172.18.0.3",
            "192.168.1.2",
            "169.254.169.254",
            "168.63.129.16",
            "0.0.0.0",
            "100.64.0.1",
            "100.127.0.1",
            "192.0.0.8",
            "192.0.2.1",
            "192.88.99.1",
            "198.18.0.1",
            "198.19.0.1",
            "198.51.100.1",
            "203.0.113.5",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fd00::2",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "64:ff9b::a00:5",
            "2002:a00:5::1",
            "2001::1",
            "2001:1ff::1",
            "2001:db8::1",
            "3fff::1",
            "3fff:fff::1",
        ] {
            assert!(!all_public(&list(&[inside])?), "{inside}");
            assert!(!all_public(&list(&["9.9.9.9", inside])?), "9.9.9.9 puis {inside}");
        }
        for outside in [
            "9.9.9.9",
            "100.63.0.1",
            "100.128.0.1",
            "168.63.129.17",
            "172.32.0.1",
            "192.0.1.1",
            "192.88.98.1",
            "198.17.0.1",
            "198.20.0.1",
            "223.255.255.1",
            "2001:200::1",
            "2001:db9::1",
            "2003::1",
            "2003:db8::1",
            "2606:4700::1",
            "3fff:1000::1",
        ] {
            assert!(all_public(&list(&[outside])?), "{outside}");
        }
        assert!(all_public(&list(&["9.9.9.9", "2606:4700::1"])?));
        assert!(!all_public(&[]));
        Ok(())
    }

    #[test]
    fn ac_p6_t11_relay_only_reads_connect_443() {
        let asked = |line: &str| asked_host(format!("{line}\r\nhost: autre.example.org\r\n\r\n").as_bytes());
        assert!(asked("CONNECT API.example.org:443 HTTP/1.1").is_ok_and(|h| h.as_str() == "api.example.org"));
        for refused in [
            "GET http://api.example.org/ HTTP/1.1",
            "CONNECT api.example.org:80 HTTP/1.1",
            "CONNECT api.example.org HTTP/1.1",
            "CONNECT api.example.org:443 HTTP/1.0",
            "CONNECT api.example.org:443@interne:443 HTTP/1.1",
            "CONNECT 127.0.0.1:443 HTTP/1.1",
            "CONNECT [::1]:443 HTTP/1.1",
            "connect api.example.org:443 HTTP/1.1",
            "",
        ] {
            assert_eq!(asked(refused), Err(Refusal::Request), "{refused}");
        }
        assert_eq!(asked_host(b"CONNECT \xff.org:443 HTTP/1.1\r\n\r\n"), Err(Refusal::Request));
    }
}
