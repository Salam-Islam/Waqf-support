//! P1-T9b2a : envoi SMTP (lettre) contre un serveur scripté sur la boucle locale. Données inventées, domaines `example.*`.
//! Le serveur enregistre tout ce qu'il reçoit : on vérifie aussi ce qui n'est jamais parti (TLS exigé).

use std::error::Error;
use std::net::SocketAddr;

use domain::EmailAddress;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use mail::smtp::{SmtpSender, SmtpSettings};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

type R<T> = Result<T, Box<dyn Error>>;

const RAW: &[u8] =
    b"From: support@example.org\r\nTo: nadia@example.net\r\nSubject: Re: test\r\n\r\nSalam\r\n.point seul\r\n";

/// Réponses du serveur scripté.
#[derive(Clone, Copy)]
struct Script {
    rcpt: &'static str,
    after_data: &'static str,
    /// Coupe la connexion après DATA, sans répondre.
    drop_after_data: bool,
}

const OK: Script = Script { rcpt: "250 ok", after_data: "250 2.0.0 queued", drop_after_data: false };

#[derive(Default)]
struct Seen {
    commands: Vec<String>,
    data: Vec<u8>,
}

async fn serve(script: Script) -> R<(SocketAddr, JoinHandle<Seen>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let mut seen = Seen::default();
        let Ok((stream, _)) = listener.accept().await else { return seen };
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let _ = write.write_all(b"220 test ESMTP\r\n").await;
        while let Ok(Some(line)) = lines.next_line().await {
            seen.commands.push(line.clone());
            let upper = line.to_ascii_uppercase();
            let reply: &str = if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                "250-test\r\n250 8BITMIME"
            } else if upper.starts_with("RCPT") {
                script.rcpt
            } else if upper.starts_with("DATA") {
                let _ = write.write_all(b"354 go\r\n").await;
                while let Ok(Some(l)) = lines.next_line().await {
                    if l == "." {
                        break;
                    }
                    seen.data.extend_from_slice(l.strip_prefix('.').unwrap_or(&l).as_bytes());
                    seen.data.extend_from_slice(b"\r\n");
                }
                if script.drop_after_data {
                    return seen;
                }
                script.after_data
            } else if upper.starts_with("QUIT") {
                let _ = write.write_all(b"221 bye\r\n").await;
                return seen;
            } else {
                "250 ok"
            };
            let _ = write.write_all(format!("{reply}\r\n").as_bytes()).await;
        }
        seen
    });
    Ok((addr, task))
}

fn mail() -> R<OutgoingMail> {
    Ok(OutgoingMail {
        from: EmailAddress::parse("support@example.org")?,
        to: EmailAddress::parse("nadia@example.net")?,
        raw: RAW.to_vec(),
    })
}

/// Le message part tel quel (lignes commençant par un point comprises), avec l'enveloppe attendue.
#[tokio::test]
async fn ac_p1_t9b_smtp_delivers_raw_message() -> R<()> {
    let (addr, server) = serve(OK).await?;
    SmtpSender::plaintext_loopback(addr)?.send(&mail()?).await.map_err(|e| format!("{e:?}"))?;
    let seen = server.await?;
    assert_eq!(seen.data, RAW);
    assert!(
        seen.commands.iter().any(|c| c.eq_ignore_ascii_case("MAIL FROM:<support@example.org>")),
        "{:?}",
        seen.commands
    );
    assert!(seen.commands.iter().any(|c| c.eq_ignore_ascii_case("RCPT TO:<nadia@example.net>")), "{:?}", seen.commands);
    Ok(())
}

/// 5xx : refus définitif. Le texte du serveur (qui peut citer l'adresse) n'entre ni dans l'erreur ni dans son code.
#[tokio::test]
async fn ac_p1_t9b_smtp_5xx_is_permanent_and_carries_no_address() -> R<()> {
    let script = Script { rcpt: "550 5.1.1 <nadia@example.net> unknown user", ..OK };
    let (addr, _server) = serve(script).await?;
    let failure = SmtpSender::plaintext_loopback(addr)?.send(&mail()?).await.err().ok_or("aurait dû échouer")?;
    assert_eq!(failure, SendFailure::Permanent { code: Some(550) });
    for text in [failure.error_code(), format!("{failure:?}"), failure.to_string()] {
        assert!(!text.contains("nadia") && !text.contains("example.net"), "{text}");
    }
    assert_eq!(failure.error_code(), "smtp_permanent:550");
    Ok(())
}

/// 4xx : refus temporaire, à relancer.
#[tokio::test]
async fn ac_p1_t9b_smtp_4xx_is_transient() -> R<()> {
    let script = Script { after_data: "451 4.3.0 try later", ..OK };
    let (addr, _server) = serve(script).await?;
    let failure = SmtpSender::plaintext_loopback(addr)?.send(&mail()?).await.err().ok_or("aurait dû échouer")?;
    assert_eq!(failure, SendFailure::Transient { code: Some(451) });
    assert_eq!(failure.error_code(), "smtp_transient:451");
    Ok(())
}

/// Connexion coupée après DATA : le résultat est inconnu ; en T9b2 c'est une erreur réseau, relancée avec le même
/// `Message-ID` (la détection du doublon est le sujet de T9c).
#[tokio::test]
async fn ac_p1_t9b_smtp_dropped_connection_is_network() -> R<()> {
    let script = Script { drop_after_data: true, ..OK };
    let (addr, _server) = serve(script).await?;
    let failure = SmtpSender::plaintext_loopback(addr)?.send(&mail()?).await.err().ok_or("aurait dû échouer")?;
    assert_eq!(failure, SendFailure::Network);
    assert_eq!(failure.error_code(), "network");
    Ok(())
}

/// Le texte en clair n'est possible que vers la boucle locale.
#[test]
fn ac_p1_t9b_smtp_plaintext_refused_off_loopback() -> R<()> {
    for addr in ["192.0.2.1:25", "10.0.0.5:587", "[2001:db8::1]:25"] {
        assert!(SmtpSender::plaintext_loopback(addr.parse()?).is_err(), "{addr}");
    }
    assert!(SmtpSender::plaintext_loopback("127.0.0.1:2525".parse()?).is_ok());
    assert!(SmtpSender::plaintext_loopback("[::1]:2525".parse()?).is_ok());
    Ok(())
}

/// Un serveur qui n'offre pas STARTTLS : rien ne part en clair (ni identifiant, ni message).
#[tokio::test]
async fn ac_p1_t9b_smtp_tls_required_nothing_sent_in_clear() -> R<()> {
    let (addr, server) = serve(OK).await?;
    let settings =
        SmtpSettings { host: "127.0.0.1".to_owned(), port: addr.port(), user: "support@example.org".to_owned() };
    let sender = SmtpSender::connect_tls(&settings, "mot-de-passe-inventé".as_bytes(), &[])?;
    let failure = sender.send(&mail()?).await.err().ok_or("aurait dû échouer")?;
    assert_eq!(failure, SendFailure::Tls);
    let seen = server.await?;
    for command in &seen.commands {
        let upper = command.to_ascii_uppercase();
        assert!(!["AUTH", "MAIL", "RCPT", "DATA"].iter().any(|c| upper.starts_with(c)), "{command}");
    }
    assert!(seen.data.is_empty());
    assert!(!seen.commands.iter().any(|c| c.contains("mot-de-passe")));
    Ok(())
}
