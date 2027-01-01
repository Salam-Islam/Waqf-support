//! Le relais de bout en bout, contre un faux service local : ce qu'il ouvre, ce qu'il refuse (P6-T11c, ADR 0031).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use domain::limits;
use relay::{Allowed, Hello, ListError, Refusal, Resolve, SystemDns, Times, read_hello, serve};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OPENED: &str = "HTTP/1.1 200 OK\r\n\r\n";

/// Tous les noms mènent au faux service.
struct Here(SocketAddr);

impl Resolve for Here {
    async fn resolve(&self, _: &str) -> Result<Vec<SocketAddr>, Refusal> {
        Ok(vec![self.0])
    }
}

/// Un faux service : dit ce qu'il a reçu, puis répond « vu » ; les noms joints par le relais y mènent tous.
async fn bench(extra: &[&str]) -> R<(SocketAddr, mpsc::UnboundedReceiver<Vec<u8>>)> {
    bench_within(extra, Times::LIMITS).await
}

async fn bench_within(extra: &[&str], times: Times) -> R<(SocketAddr, mpsc::UnboundedReceiver<Vec<u8>>)> {
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let here = Here(service.local_addr()?);
    let (tell, seen) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = service.accept().await {
            let tell = tell.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0_u8; 32 * 1024];
                while let Ok(read @ 1..) = socket.read(&mut buffer).await {
                    let _ = tell.send(buffer.iter().take(read).copied().collect());
                    let _ = socket.write_all(b"vu").await;
                }
            });
        }
    });
    let extra: Vec<String> = extra.iter().map(|&name| name.to_owned()).collect();
    Ok((start(Allowed::with(&extra)?, here, times).await?, seen))
}

async fn start<D: Resolve>(allowed: Allowed, dns: D, times: Times) -> R<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(serve(listener, allowed, dns, times));
    Ok(address)
}

/// Demande un passage ; rend la connexion et la réponse, jusqu'à sa ligne vide ou la fin.
async fn ask(relay: SocketAddr, request: &str) -> R<(TcpStream, String)> {
    let mut client = TcpStream::connect(relay).await?;
    client.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") && client.read_buf(&mut answer).await? > 0 {}
    Ok((client, String::from_utf8(answer)?))
}

fn connect(host: &str) -> String {
    format!("CONNECT {host}:443 HTTP/1.1\r\nhost: {host}:443\r\n\r\n")
}

/// Le vrai début d'une connexion TLS vers ce nom.
fn hello(host: &str) -> R<Vec<u8>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(RootCertStore::empty())
        .with_no_client_auth();
    let mut client = ClientConnection::new(Arc::new(config), ServerName::try_from(host.to_owned())?)?;
    let mut bytes = Vec::new();
    while client.wants_write() {
        client.write_tls(&mut bytes)?;
    }
    Ok(bytes)
}

async fn closed(client: &mut TcpStream) -> bool {
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut rest)).await;
    end.is_ok() && rest.is_empty()
}

#[tokio::test]
async fn ac_p6_t11_relay_only_opens_listed_names() -> R {
    let (relay, mut seen) = bench(&["ia.example.org"]).await?;
    for host in ["api.openai.com", "ia.example.org"] {
        let (mut client, answer) = ask(relay, &connect(host)).await?;
        assert_eq!(answer, OPENED, "{host}");
        // En deux morceaux : rien ne part vers le service avant que le nom soit lu en entier.
        let hello = hello(host)?;
        let (first, rest) = hello.split_at(100);
        client.write_all(first).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(seen.try_recv().is_err());
        client.write_all(rest).await?;
        assert_eq!(seen.recv().await, Some(hello), "{host}");
        let mut back = [0_u8; 2];
        client.read_exact(&mut back).await?;
        client.write_all(b"suite").await?;
        assert_eq!((&back, seen.recv().await), (b"vu", Some(b"suite".to_vec())), "{host}");
    }
    // Une demande tout juste au plafond est encore lue : c'est son nom qui la fait refuser.
    let mut longest = "CONNECT autre.example.org:443 HTTP/1.1\r\nx: ".to_owned();
    longest.push_str(&"a".repeat(limits::AI_RELAY_HEAD_MAX_BYTES - longest.len() - 4));
    longest.push_str("\r\n\r\n");
    for (request, status) in [
        (longest, "403"),
        (connect("autre.example.org"), "403"),
        (connect("ia.example.org.pirate.example"), "403"),
        (connect("127.0.0.1"), "400"),
        ("CONNECT api.openai.com:80 HTTP/1.1\r\n\r\n".to_owned(), "400"),
        ("GET http://api.openai.com/ HTTP/1.1\r\n\r\n".to_owned(), "400"),
        (
            format!(
                "CONNECT api.openai.com:443 HTTP/1.1\r\nx: {}\r\n\r\n",
                "a".repeat(limits::AI_RELAY_HEAD_MAX_BYTES)
            ),
            "400",
        ),
    ] {
        let (_, answer) = ask(relay, &request).await?;
        assert!(answer.starts_with(&format!("HTTP/1.1 {status} ")), "{status} : {answer}");
    }
    assert!(seen.try_recv().is_err(), "aucun refus n'a joint le service");
    Ok(())
}

/// Note les noms qu'on lui demande.
struct Notes(SocketAddr, mpsc::UnboundedSender<String>);

impl Resolve for Notes {
    async fn resolve(&self, host: &str) -> Result<Vec<SocketAddr>, Refusal> {
        let _ = self.1.send(host.to_owned());
        Ok(vec![self.0])
    }
}

/// Un nom hors liste n'est même pas cherché : une recherche de nom sort du serveur, et porterait ce qu'on y a écrit.
#[tokio::test]
async fn ac_p6_t11_relay_never_looks_up_an_unlisted_name() -> R {
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let (tell, mut asked) = mpsc::unbounded_channel();
    let relay = start(Allowed::with(&[])?, Notes(service.local_addr()?, tell), Times::LIMITS).await?;
    let (_, answer) = ask(relay, &connect("mot-secret.pirate.example")).await?;
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
    let (_open, answer) = ask(relay, &connect("api.openai.com")).await?;
    assert_eq!(answer, OPENED);
    assert_eq!(asked.recv().await.as_deref(), Some("api.openai.com"), "le premier nom cherché");
    assert!(asked.try_recv().is_err());
    Ok(())
}

/// Un passage ouvert pour un service de la liste ne sert pas à en joindre un autre derrière la même adresse.
#[tokio::test]
async fn ac_p6_t11_relay_checks_the_name_inside_tls() -> R {
    let (relay, mut seen) = bench(&[]).await?;
    // Un début de TLS bien formé mais sans fin : 65 280 octets annoncés, en morceaux de 4 Kio. Seul le plafond l'arrête.
    let piece = |first: &[u8]| [&[22, 3, 1, 0x10, 0][..], first, &vec![0; 4_096 - first.len()]].concat();
    let endless = [piece(&[1, 0, 0xff, 0]), piece(&[]), piece(&[]), piece(&[]), piece(&[])].concat();
    assert_eq!(read_hello(&endless), Hello::Partial);
    // Tout juste au plafond, puis plus rien : refusé tout de suite, sans attendre la suite.
    let full = endless.iter().copied().take(limits::AI_RELAY_HELLO_MAX_BYTES).collect();
    let page = b"GET / HTTP/1.1\r\n\r\n".to_vec();
    for start in [hello("autre.example.org")?, hello("9.9.9.9")?, page, endless, full] {
        let (mut client, answer) = ask(relay, &connect("api.openai.com")).await?;
        assert_eq!(answer, OPENED);
        let _ = client.write_all(&start).await;
        assert!(closed(&mut client).await);
    }
    assert!(seen.try_recv().is_err(), "rien n'est parti");
    assert_eq!(read_hello(&[]), Hello::Partial);
    assert_eq!(read_hello(&hello("9.9.9.9")?), Hello::Unreadable, "sans nom");
    Ok(())
}

/// Le résolveur de production refuse ce qui n'est pas d'Internet ; un service injoignable se dit aussi.
#[tokio::test]
async fn ac_p6_t11_relay_says_when_a_service_is_out_of_reach() -> R {
    assert_eq!(SystemDns.resolve("127.0.0.1").await, Err(Refusal::Address));
    assert_eq!(SystemDns.resolve("9.9.9.9").await, Ok(vec!["9.9.9.9:443".parse()?]));
    let nobody = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let relay = start(Allowed::with(&[])?, Here(nobody), Times::LIMITS).await?;
    let (_, answer) = ask(relay, &connect("api.openai.com")).await?;
    assert!(answer.starts_with("HTTP/1.1 502 "), "{answer}");
    Ok(())
}

/// Les passages ouverts sont bornés : le suivant attend qu'une place se libère.
#[tokio::test]
async fn ac_p6_t11_relay_bounds_its_tunnels() -> R {
    let (relay, _seen) = bench(&[]).await?;
    let mut open = Vec::new();
    for _ in 0..limits::AI_RELAY_TUNNELS_MAX {
        open.push(ask(relay, &connect("api.openai.com")).await?.0);
    }
    let request = connect("api.openai.com");
    let mut next = Box::pin(ask(relay, &request));
    assert!(tokio::time::timeout(Duration::from_millis(200), &mut next).await.is_err());
    open.pop();
    let (_, answer) = tokio::time::timeout(Duration::from_secs(5), next).await.map_err(|_| "aucune place rendue")??;
    assert_eq!(answer, OPENED);
    Ok(())
}

/// Des clients muets, avant la demande ou après l'ouverture, ou un échange sans fin : chacun rend sa place dans le délai.
#[tokio::test]
async fn ac_p6_t11_relay_gives_back_places_in_time() -> R {
    let short = Duration::from_millis(300);
    let long = Duration::from_secs(60);
    for (times, stage) in [
        (Times { open: short, tunnel: long }, "avant la demande"),
        (Times { open: short, tunnel: long }, "après l'ouverture"),
        (Times { open: long, tunnel: short }, "échange sans fin"),
    ] {
        let (relay, _seen) = bench_within(&[], times).await?;
        let mut held = Vec::new();
        for _ in 0..limits::AI_RELAY_TUNNELS_MAX {
            if stage == "avant la demande" {
                held.push(TcpStream::connect(relay).await?);
                continue;
            }
            let (mut client, _) = ask(relay, &connect("api.openai.com")).await?;
            if stage == "échange sans fin" {
                client.write_all(&hello("api.openai.com")?).await?;
            }
            held.push(client);
        }
        let request = connect("api.openai.com");
        let (_, answer) = tokio::time::timeout(Duration::from_secs(10), ask(relay, &request)).await??;
        assert_eq!(answer, OPENED, "{stage}");
        drop(held);
    }
    Ok(())
}

/// Le client parti, sa place se libère même si le service garde la connexion ouverte.
#[tokio::test]
async fn ac_p6_t11_relay_frees_the_place_of_a_gone_client() -> R {
    let service = TcpListener::bind("127.0.0.1:0").await?;
    let relay = start(Allowed::with(&[])?, Here(service.local_addr()?), Times::LIMITS).await?;
    let mut kept = Vec::new();
    for _ in 0..limits::AI_RELAY_TUNNELS_MAX {
        let (mut client, _) = ask(relay, &connect("api.openai.com")).await?;
        let (mut socket, _) = service.accept().await?;
        client.write_all(&hello("api.openai.com")?).await?;
        socket.read_exact(&mut [0_u8; 1]).await?;
        kept.push(socket);
    }
    let request = connect("api.openai.com");
    let (_, answer) = tokio::time::timeout(Duration::from_secs(5), ask(relay, &request)).await??;
    assert_eq!(answer, OPENED);
    Ok(())
}

#[test]
fn ac_p6_t11_relay_list_is_closed() {
    let names = |count: usize| vec!["ia.example.org".to_owned(); count];
    assert!(Allowed::with(&names(limits::AI_RELAY_EXTRA_HOSTS_MAX)).is_ok());
    assert_eq!(Allowed::with(&names(limits::AI_RELAY_EXTRA_HOSTS_MAX + 1)), Err(ListError::TooMany));
    for refused in ["*", "*.example.org", "interne", "10.0.0.5", "https://ia.example.org", ""] {
        assert_eq!(Allowed::with(&[refused.to_owned()]), Err(ListError::Name), "{refused}");
    }
}

/// Le programme s'arrête en échec, avec la raison, quand il ne peut pas démarrer.
#[test]
fn ac_p6_t11_relay_program_refuses_to_start_wrongly() -> Result<(), Box<dyn std::error::Error>> {
    for (args, said) in [
        (&[][..], "adresse d'écoute absente"),
        (&["127.0.0.1:0", "127.0.0.1"][..], "un nom ajouté est invalide"),
        (&["pas une adresse"][..], "démarrage impossible"),
    ] {
        let done = std::process::Command::new(env!("CARGO_BIN_EXE_relay")).args(args).output()?;
        let error = String::from_utf8(done.stderr)?;
        assert!(done.status.code() == Some(1) && error.contains(said), "{args:?} : {:?}, {error}", done.status);
    }
    Ok(())
}
