//! Relais de sortie vers les services d'IA (P6-T11c, ADR 0031) : un proxy HTTP `CONNECT` à liste fermée de noms.
//!
//! L'application n'a pas d'accès à Internet ; elle demande ici un passage vers un service de la liste, puis chiffre de bout en
//! bout avec lui. Le relais n'a aucun secret, ne déchiffre rien, et ne journalise ni nom refusé ni contenu.

mod gate;

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use domain::ai_service::{KNOWN_SERVICES, ServiceHost};
use domain::limits;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;

pub use gate::{Hello, all_public, asked_host, read_hello};

/// Pourquoi un passage ne s'ouvre pas. Aucune raison ne porte de contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("demande illisible : seulement CONNECT nom:443")]
    Request,
    #[error("nom absent de la liste")]
    NotListed,
    #[error("nom introuvable, ou qui mène ailleurs que sur Internet")]
    Address,
    #[error("service injoignable")]
    Unreachable,
    #[error("le chiffrement demandé ne vise pas le nom annoncé")]
    OtherName,
    #[error("délai dépassé ou connexion coupée")]
    Interrupted,
}

impl Refusal {
    /// Réponse au client, avant tout passage. Après (`OtherName`), la connexion se ferme sans un mot.
    const fn answer(self) -> Option<&'static str> {
        match self {
            Self::Request => Some("HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            Self::NotListed => Some("HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            Self::Address | Self::Unreachable => {
                Some("HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            }
            Self::OtherName | Self::Interrupted => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ListError {
    #[error("un nom ajouté est invalide : un nom complet comme api.example.org, sans port ni chemin")]
    Name,
    #[error("trop de noms ajoutés")]
    TooMany,
}

/// Les seuls noms joignables : les services connus, et ceux que le serveur ajoute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed(Vec<ServiceHost>);

impl Allowed {
    pub fn with(extra: &[String]) -> Result<Self, ListError> {
        if extra.len() > limits::AI_RELAY_EXTRA_HOSTS_MAX {
            return Err(ListError::TooMany);
        }
        let names = KNOWN_SERVICES.iter().map(|known| known.host).chain(extra.iter().map(String::as_str));
        let hosts: Result<_, _> = names.map(ServiceHost::parse).collect();
        Ok(Self(hosts.map_err(|_| ListError::Name)?))
    }

    fn contains(&self, host: &ServiceHost) -> bool {
        self.0.contains(host)
    }
}

/// Trouve les adresses d'un nom. Seul [`SystemDns`] sert en production ; les essais mettent un serveur local.
pub trait Resolve: Send + Sync + 'static {
    fn resolve(&self, host: &str) -> impl Future<Output = Result<Vec<SocketAddr>, Refusal>> + Send;
}

/// Le résolveur du système : une seule adresse qui n'est pas d'Internet suffit à tout refuser.
pub struct SystemDns;

impl Resolve for SystemDns {
    async fn resolve(&self, host: &str) -> Result<Vec<SocketAddr>, Refusal> {
        let found = tokio::net::lookup_host((host, 443)).await.map_err(|_| Refusal::Address)?;
        let addresses: Vec<SocketAddr> = found.take(16).collect();
        if all_public(&addresses) { Ok(addresses) } else { Err(Refusal::Address) }
    }
}

/// Temps donné pour ouvrir un passage, puis pour s'en servir. [`Times::LIMITS`] en production ; les essais les raccourcissent.
#[derive(Debug, Clone, Copy)]
pub struct Times {
    pub open: Duration,
    pub tunnel: Duration,
}

impl Times {
    pub const LIMITS: Self = Self { open: limits::AI_RELAY_OPEN_TIMEOUT, tunnel: limits::AI_RELAY_TUNNEL_MAX };
}

/// Sert sans fin. Au-delà de `AI_RELAY_TUNNELS_MAX` passages, les suivants attendent leur tour.
pub async fn serve<R: Resolve>(listener: TcpListener, allowed: Allowed, dns: R, times: Times) -> io::Result<()> {
    let (allowed, dns) = (Arc::new(allowed), Arc::new(dns));
    let places = Arc::new(Semaphore::new(limits::AI_RELAY_TUNNELS_MAX));
    loop {
        let place = places.clone().acquire_owned().await.map_err(io::Error::other)?;
        let Ok((client, _)) = listener.accept().await else {
            // Plus de descripteurs, client déjà parti : on reprend, sans tourner à vide.
            tokio::time::sleep(limits::AI_RELAY_ACCEPT_PAUSE).await;
            continue;
        };
        let (allowed, dns) = (allowed.clone(), dns.clone());
        tokio::spawn(async move {
            if let Err(refusal) = pass(client, &allowed, &*dns, times).await {
                eprintln!("relay : passage refusé : {refusal}");
            }
            drop(place);
        });
    }
}

/// Un passage : ouvert dans le délai, puis les octets chiffrés dans les deux sens, sans les lire.
async fn pass<R: Resolve>(mut client: TcpStream, allowed: &Allowed, dns: &R, times: Times) -> Result<(), Refusal> {
    let opened = timeout(times.open, open(&mut client, allowed, dns)).await;
    let mut service = match opened.unwrap_or(Err(Refusal::Interrupted)) {
        Ok(service) => service,
        Err(refusal) => {
            if let Some(answer) = refusal.answer() {
                let _ = timeout(times.open, client.write_all(answer.as_bytes())).await;
            }
            return Err(refusal);
        }
    };
    // Une coupure d'un côté ou de l'autre est la fin normale d'un échange.
    let _ = timeout(times.tunnel, carry(&mut client, &mut service)).await;
    Ok(())
}

/// Porte les octets jusqu'au départ du client, qui rend sa place tout de suite : un service lent à fermer ne la garde pas.
async fn carry(client: &mut TcpStream, service: &mut TcpStream) {
    let (mut from_client, mut to_client) = client.split();
    let (mut from_service, mut to_service) = service.split();
    let answers = async {
        let _ = tokio::io::copy(&mut from_service, &mut to_client).await;
        // Le service a fini : le client lit la fin, puis ferme à son tour.
        let _ = to_client.shutdown().await;
        std::future::pending::<()>().await;
    };
    tokio::select! {
        _ = tokio::io::copy(&mut from_client, &mut to_service) => {}
        () = answers => {}
    }
}

async fn open<R: Resolve>(client: &mut TcpStream, allowed: &Allowed, dns: &R) -> Result<TcpStream, Refusal> {
    let host = asked_host(&read_head(client).await?)?;
    if !allowed.contains(&host) {
        return Err(Refusal::NotListed);
    }
    let addresses = dns.resolve(host.as_str()).await?;
    let mut service = TcpStream::connect(addresses.as_slice()).await.map_err(|_| Refusal::Unreachable)?;
    client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.map_err(|_| Refusal::Interrupted)?;
    let mut start = Vec::new();
    loop {
        let read = client.take(4_096).read_buf(&mut start).await.map_err(|_| Refusal::Interrupted)?;
        match read_hello(&start) {
            Hello::For(name) if name == host => break,
            Hello::Partial if read > 0 && start.len() < limits::AI_RELAY_HELLO_MAX_BYTES => {}
            Hello::For(_) | Hello::Partial | Hello::Unreadable => return Err(Refusal::OtherName),
        }
    }
    service.write_all(&start).await.map_err(|_| Refusal::Interrupted)?;
    Ok(service)
}

/// La demande, jusqu'à sa ligne vide. Le client attend notre réponse avant de parler : rien ne la suit.
async fn read_head(client: &mut TcpStream) -> Result<Vec<u8>, Refusal> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let read = client.take(512).read_buf(&mut head).await.map_err(|_| Refusal::Interrupted)?;
        if read == 0 || head.len() > limits::AI_RELAY_HEAD_MAX_BYTES {
            return Err(Refusal::Request);
        }
    }
    Ok(head)
}
