//! P1-T9b2a et P1-T9c1 : envoi SMTP (lettre) contre un serveur scripté sur la boucle locale, en clair, en STARTTLS et en
//! TLS dès la connexion (certificats de test créés avec `openssl`, comme `just mail-up`). Données inventées.
//! Le serveur enregistre tout ce qu'il reçoit : on vérifie aussi ce qui n'est jamais parti.

use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::EmailAddress;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use mail::smtp::{SmtpSender, SmtpSettings};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

type R<T> = Result<T, Box<dyn Error>>;

const RAW: &[u8] =
    b"From: support@example.org\r\nTo: nadia@example.net\r\nSubject: Re: test\r\n\r\nSalam\r\n.point seul\r\n";
const PASSWORD: &str = "mot-de-passe-inventé";

/// Comportement du serveur scripté.
#[derive(Clone, Default)]
struct Script {
    rcpt: Option<&'static str>,
    after_data: Option<&'static str>,
    /// Ferme la connexion à cette commande (préfixe), ou `END` après le message.
    drop_on: Option<&'static str>,
    /// Se tait à cette commande (préfixe), ou `END` après le message.
    stall_on: Option<&'static str>,
    /// Offre STARTTLS (en clair) avec ce certificat.
    starttls: Option<TlsAcceptor>,
    /// Mécanismes annoncés à `AUTH` (par défaut `PLAIN LOGIN`).
    auth: Option<&'static str>,
    /// Réponse à `AUTH PLAIN` (par défaut 235).
    auth_reply: Option<&'static str>,
}

#[derive(Default)]
struct Seen {
    /// (la commande, reçue sur une connexion chiffrée)
    commands: Vec<(String, bool)>,
    data: Vec<u8>,
}

trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

async fn converse(stream: Box<dyn Duplex>, script: Script, seen: Arc<Mutex<Seen>>, secure: bool) {
    let mut stream = BufReader::new(stream);
    let say = |text: String| async move { text };
    let _ = say(String::new()).await;
    let mut line = String::new();
    if !secure {
        let _ = stream.get_mut().write_all(b"220 test ESMTP\r\n").await;
    }
    loop {
        line.clear();
        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let command = line.trim_end().to_owned();
        if let Ok(mut s) = seen.lock() {
            s.commands.push((command.clone(), secure));
        }
        let upper = command.to_ascii_uppercase();
        let hits = |what: Option<&'static str>| what.is_some_and(|p| upper.starts_with(p));
        if hits(script.drop_on) {
            return;
        }
        if hits(script.stall_on) {
            tokio::time::sleep(Duration::from_secs(60)).await;
            return;
        }
        let reply: String = if upper.starts_with("EHLO") {
            let mut r = String::from("250-test\r\n");
            if script.starttls.is_some() && !secure {
                r.push_str("250-STARTTLS\r\n");
            }
            if secure {
                r.push_str(&format!("250-AUTH {}\r\n", script.auth.unwrap_or("PLAIN LOGIN")));
            }
            r.push_str("250 8BITMIME");
            r
        } else if upper.starts_with("STARTTLS") {
            let Some(acceptor) = script.starttls.clone() else { return };
            let _ = stream.get_mut().write_all(b"220 go\r\n").await;
            let Ok(tls) = acceptor.accept(stream.into_inner()).await else { return };
            Box::pin(converse(Box::new(tls), script, seen, true)).await;
            return;
        } else if upper.starts_with("AUTH PLAIN") {
            script.auth_reply.unwrap_or("235 2.7.0 ok").to_owned()
        } else if upper.starts_with("RCPT") {
            script.rcpt.unwrap_or("250 ok").to_owned()
        } else if upper.starts_with("DATA") {
            let _ = stream.get_mut().write_all(b"354 go\r\n").await;
            let mut body = Vec::new();
            loop {
                line.clear();
                if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let l = line.trim_end_matches(['\r', '\n']);
                if l == "." {
                    break;
                }
                body.extend_from_slice(l.strip_prefix('.').unwrap_or(l).as_bytes());
                body.extend_from_slice(b"\r\n");
            }
            if let Ok(mut s) = seen.lock() {
                s.data = body;
            }
            if script.drop_on == Some("END") {
                return;
            }
            if script.stall_on == Some("END") {
                tokio::time::sleep(Duration::from_secs(60)).await;
                return;
            }
            script.after_data.unwrap_or("250 2.0.0 queued").to_owned()
        } else if upper.starts_with("QUIT") {
            let _ = stream.get_mut().write_all(b"221 bye\r\n").await;
            return;
        } else {
            "250 ok".to_owned()
        };
        let _ = stream.get_mut().write_all(format!("{reply}\r\n").as_bytes()).await;
    }
}

/// Un serveur : `implicit` = TLS dès la connexion avec ce certificat.
async fn serve(script: Script, implicit: Option<TlsAcceptor>) -> R<(SocketAddr, Arc<Mutex<Seen>>, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let shared = Arc::clone(&seen);
    let task = tokio::spawn(async move {
        let Ok((tcp, _)) = listener.accept().await else { return };
        match implicit {
            None => converse(Box::new(tcp), script, shared, false).await,
            Some(acceptor) => {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                let _ = tls.write_all(b"220 test ESMTP\r\n").await;
                converse(Box::new(tls), script, shared, true).await;
            }
        }
    });
    Ok((addr, seen, task))
}

fn commands(seen: &Arc<Mutex<Seen>>) -> Vec<(String, bool)> {
    seen.lock().map(|s| s.commands.clone()).unwrap_or_default()
}

fn mail() -> R<OutgoingMail> {
    Ok(OutgoingMail {
        from: EmailAddress::parse("support@example.org")?,
        to: EmailAddress::parse("nadia@example.net")?,
        raw: RAW.to_vec(),
    })
}

async fn plain(script: Script) -> R<(SmtpSender, Arc<Mutex<Seen>>, JoinHandle<()>)> {
    let (addr, seen, task) = serve(script, None).await?;
    Ok((SmtpSender::plaintext_loopback(addr)?, seen, task))
}

async fn failure(sender: &SmtpSender) -> R<SendFailure> {
    Ok(sender.send(&mail()?).await.err().ok_or("aurait dû échouer")?)
}

// ---- en clair, vers la boucle locale ----

/// Le message part tel quel (lignes commençant par un point comprises), avec l'enveloppe attendue.
#[tokio::test]
async fn ac_p1_t9b_smtp_delivers_raw_message() -> R<()> {
    let (sender, seen, task) = plain(Script::default()).await?;
    sender.send(&mail()?).await.map_err(|e| format!("{e:?}"))?;
    task.await?;
    assert_eq!(seen.lock().map_err(|_| "verrou")?.data, RAW);
    let sent = commands(&seen);
    let has = |text: &str| sent.iter().any(|(c, _)| c.eq_ignore_ascii_case(text));
    assert!(has("MAIL FROM:<support@example.org>") && has("RCPT TO:<nadia@example.net>"), "{sent:?}");
    Ok(())
}

/// 5xx : refus définitif. Le texte du serveur (qui peut citer l'adresse) n'entre ni dans l'erreur ni dans son code.
#[tokio::test]
async fn ac_p1_t9b_smtp_5xx_is_permanent_and_carries_no_address() -> R<()> {
    let script = Script { rcpt: Some("550 5.1.1 <nadia@example.net> unknown user"), ..Script::default() };
    let (sender, _, _) = plain(script).await?;
    let failed = failure(&sender).await?;
    assert_eq!(failed, SendFailure::Permanent { code: Some(550) });
    for text in [failed.error_code(), format!("{failed:?}"), failed.to_string()] {
        assert!(!text.contains("nadia") && !text.contains("example.net"), "{text}");
    }
    assert_eq!(failed.error_code(), "smtp_permanent:550");
    Ok(())
}

/// 4xx sur le message : refus temporaire, le serveur ne l'a pas accepté, à relancer.
#[tokio::test]
async fn ac_p1_t9b_smtp_4xx_is_transient() -> R<()> {
    let script = Script { after_data: Some("451 4.3.0 try later"), ..Script::default() };
    let (sender, _, _) = plain(script).await?;
    let failed = failure(&sender).await?;
    assert_eq!(failed, SendFailure::Transient { code: Some(451) });
    assert_eq!(failed.error_code(), "smtp_transient:451");
    Ok(())
}

/// Condition de l'architecte (T9c) : seules les coupures APRÈS le début du contenu sont « inconnues ».
/// Coupure ou silence après le message : inconnu, jamais relancé.
#[tokio::test]
async fn ac_p1_t9c_drop_or_stall_after_content_is_unknown() -> R<()> {
    for script in
        [Script { drop_on: Some("END"), ..Script::default() }, Script { stall_on: Some("END"), ..Script::default() }]
    {
        let (sender, _, _) = plain(script).await?;
        let failed = failure(&sender.with_session_timeout(Duration::from_millis(400))).await?;
        assert_eq!(failed, SendFailure::Unknown);
        assert_eq!(failed.error_code(), "unknown_result");
        assert_eq!(failed.retry_after(1), None);
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (E5) : le serveur a répondu au contenu, puis se tait ou coupe à `QUIT`. Sa réponse compte :
/// accepté reste accepté, refusé reste refusé, jamais « inconnu », même si la fermeture dépasse la fin de la session.
#[tokio::test]
async fn ac_p1_t9c_silence_at_quit_keeps_the_answer() -> R<()> {
    let stall = Script { stall_on: Some("QUIT"), ..Script::default() };
    let drop = Script { drop_on: Some("QUIT"), ..Script::default() };
    for (script, want) in [
        (stall.clone(), Ok(())),
        (drop, Ok(())),
        (
            Script { after_data: Some("550 5.7.1 refused"), ..stall.clone() },
            Err(SendFailure::Permanent { code: Some(550) }),
        ),
        (Script { after_data: Some("451 4.3.0 later"), ..stall }, Err(SendFailure::Transient { code: Some(451) })),
    ] {
        let (sender, seen, _) = plain(script).await?;
        let started = std::time::Instant::now();
        assert_eq!(sender.with_session_timeout(Duration::from_millis(400)).send(&mail()?).await, want);
        assert!(started.elapsed() < Duration::from_secs(10), "la fermeture est bornée");
        assert!(commands(&seen).iter().any(|(c, _)| c == "QUIT"));
    }
    Ok(())
}

/// Coupure ou silence avant le contenu (connexion, `MAIL FROM`, `RCPT TO`, `DATA`) : rien n'est parti, relance normale.
#[tokio::test]
async fn ac_p1_t9c_drop_or_stall_before_content_is_retryable() -> R<()> {
    for command in ["EHLO", "MAIL", "RCPT", "DATA"] {
        for script in [
            Script { drop_on: Some(command), ..Script::default() },
            Script { stall_on: Some(command), ..Script::default() },
        ] {
            let (sender, _, _) = plain(script).await?;
            let failed = failure(&sender.with_session_timeout(Duration::from_millis(400))).await?;
            assert_eq!(failed, SendFailure::Network, "{command}");
            assert!(failed.retry_after(1).is_some());
        }
    }
    Ok(())
}

/// Serveur injoignable : rien n'est parti, relance normale.
#[tokio::test]
async fn ac_p1_t9c_unreachable_server_is_network() -> R<()> {
    let addr = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let sender = SmtpSender::plaintext_loopback(addr)?;
    assert_eq!(failure(&sender).await?, SendFailure::Network);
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

// ---- avec TLS ----

/// Autorité et certificat de test pour `localhost`, créés avec `openssl` dans un dossier propre au test.
struct Pki {
    ca_pem: Vec<u8>,
    acceptor: TlsAcceptor,
}

fn pki(test: &str) -> R<Pki> {
    let dir: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("smtp-tls").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let run = |args: &[&str]| -> R<()> {
        let out = std::process::Command::new("openssl").args(args).current_dir(&dir).output()?;
        if out.status.success() { Ok(()) } else { Err(format!("openssl {args:?} a échoué").into()) }
    };
    std::fs::write(dir.join("ext.cnf"), "subjectAltName=DNS:localhost\n")?;
    run(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-days",
        "2",
        "-subj",
        "/CN=Waqf test CA",
        "-keyout",
        "ca.key",
        "-out",
        "ca.crt",
    ])?;
    run(&[
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-subj",
        "/CN=localhost",
        "-keyout",
        "tls.key",
        "-out",
        "tls.csr",
    ])?;
    run(&[
        "x509",
        "-req",
        "-in",
        "tls.csr",
        "-CA",
        "ca.crt",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-days",
        "2",
        "-extfile",
        "ext.cnf",
        "-out",
        "tls.crt",
    ])?;
    let certs = CertificateDer::pem_file_iter(dir.join("tls.crt"))?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(dir.join("tls.key"))?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(Pki { ca_pem: std::fs::read(dir.join("ca.crt"))?, acceptor: TlsAcceptor::from(Arc::new(config)) })
}

fn tls_sender(addr: SocketAddr, host: &str, implicit_tls: bool, pki: &Pki, trust: bool) -> R<SmtpSender> {
    let settings = SmtpSettings {
        host: host.to_owned(),
        port: addr.port(),
        implicit_tls,
        user: "support@example.org".to_owned(),
        hello_name: "reply.example.org".to_owned(),
    };
    let roots = if trust { vec![pki.ca_pem.clone()] } else { vec![] };
    Ok(SmtpSender::connect_tls(&settings, PASSWORD.as_bytes(), &roots)?)
}

/// Chemin TLS réussi, STARTTLS : l'identifiant et le message ne partent qu'après le chiffrement.
#[tokio::test]
async fn ac_p1_t9b_smtp_tls_success_starttls() -> R<()> {
    let pki = pki("starttls")?;
    let (addr, seen, task) = serve(Script { starttls: Some(pki.acceptor.clone()), ..Script::default() }, None).await?;
    tls_sender(addr, "localhost", false, &pki, true)?.send(&mail()?).await.map_err(|e| format!("{e:?}"))?;
    task.await?;
    let sent = commands(&seen);
    for (command, secure) in &sent {
        let upper = command.to_ascii_uppercase();
        if ["AUTH", "MAIL", "RCPT", "DATA"].iter().any(|c| upper.starts_with(c)) {
            assert!(secure, "{command} parti en clair");
        }
    }
    assert!(sent.iter().any(|(c, s)| *s && c.to_ascii_uppercase().starts_with("AUTH PLAIN")), "{sent:?}");
    assert!(sent.iter().any(|(c, _)| c == "EHLO reply.example.org"), "{sent:?}");
    assert_eq!(seen.lock().map_err(|_| "verrou")?.data, RAW);
    Ok(())
}

/// Chemin TLS réussi, TLS dès la connexion (port 465 en production).
#[tokio::test]
async fn ac_p1_t9b_smtp_tls_success_implicit() -> R<()> {
    let pki = pki("implicit")?;
    let (addr, seen, task) = serve(Script::default(), Some(pki.acceptor.clone())).await?;
    tls_sender(addr, "localhost", true, &pki, true)?.send(&mail()?).await.map_err(|e| format!("{e:?}"))?;
    task.await?;
    let sent = commands(&seen);
    assert!(sent.iter().all(|(_, secure)| *secure), "{sent:?}");
    assert!(sent.iter().any(|(c, _)| c.to_ascii_uppercase().starts_with("AUTH PLAIN")), "{sent:?}");
    assert_eq!(seen.lock().map_err(|_| "verrou")?.data, RAW);
    Ok(())
}

/// Un serveur qui n'offre pas STARTTLS : rien ne part en clair (ni identifiant, ni message).
#[tokio::test]
async fn ac_p1_t9b_smtp_tls_required_nothing_sent_in_clear() -> R<()> {
    let pki = pki("no-starttls")?;
    let (addr, seen, task) = serve(Script::default(), None).await?;
    assert_eq!(failure(&tls_sender(addr, "localhost", false, &pki, true)?).await?, SendFailure::Tls);
    let _ = task.await;
    let sent = commands(&seen);
    assert!(
        !sent
            .iter()
            .any(|(c, _)| ["AUTH", "MAIL", "RCPT", "DATA"].iter().any(|p| c.to_ascii_uppercase().starts_with(p))),
        "{sent:?}"
    );
    assert!(seen.lock().map_err(|_| "verrou")?.data.is_empty());
    assert!(!sent.iter().any(|(c, _)| c.contains(PASSWORD)));
    Ok(())
}

/// Nom d'hôte absent du certificat, ou autorité inconnue : refusés, sans identifiant ni message.
#[tokio::test]
async fn ac_p1_t9b_smtp_tls_refuses_wrong_hostname_and_unknown_authority() -> R<()> {
    let pki = pki("refused")?;
    // Le certificat ne couvre que `localhost` : se connecter par `127.0.0.1` échoue à la vérification du nom.
    for (host, trust) in [("127.0.0.1", true), ("localhost", false)] {
        let (addr, seen, task) =
            serve(Script { starttls: Some(pki.acceptor.clone()), ..Script::default() }, None).await?;
        assert_eq!(failure(&tls_sender(addr, host, false, &pki, trust)?).await?, SendFailure::Tls, "{host} {trust}");
        let _ = task.await;
        let sent = commands(&seen);
        assert!(
            !sent
                .iter()
                .any(|(c, _)| ["AUTH", "MAIL", "RCPT", "DATA"].iter().any(|p| c.to_ascii_uppercase().starts_with(p))),
            "{host} {sent:?}"
        );
        assert!(seen.lock().map_err(|_| "verrou")?.data.is_empty());
    }
    Ok(())
}

/// Demande de l'architecte sur #19 : une erreur « client » de lettre (aucun mécanisme d'authentification commun) n'est
/// pas un problème de chiffrement, et le code ne dit pas `tls`. Elle vise la boîte, pas le message : relancée comme un
/// mot de passe refusé (audit du 22 déc. 2026, E4).
#[tokio::test]
async fn ac_p1_t9c_client_error_is_not_tls() -> R<()> {
    let pki = pki("no-auth-mechanism")?;
    let script = Script { starttls: Some(pki.acceptor.clone()), auth: Some("XOAUTH2"), ..Script::default() };
    let (addr, seen, _) = serve(script, None).await?;
    let failed = failure(&tls_sender(addr, "localhost", false, &pki, true)?).await?;
    assert_eq!(failed, SendFailure::Auth { code: None });
    assert_eq!(failed.error_code(), "smtp_transient");
    assert!(!commands(&seen).iter().any(|(c, _)| c.to_ascii_uppercase().starts_with("MAIL")));
    Ok(())
}

/// Audit du 22 déc. 2026 (E4) : un mot de passe refusé vise la boîte, pas le message. La réponse est relancée ; ni
/// destinataire ni contenu n'est parti, et le texte du serveur n'est pas gardé.
#[tokio::test]
async fn ac_p1_t9c_refused_password_is_retryable() -> R<()> {
    let pki = pki("auth-refused")?;
    let script = Script {
        starttls: Some(pki.acceptor.clone()),
        auth_reply: Some("535 5.7.8 <support@example.org> bad credentials"),
        ..Script::default()
    };
    let (addr, seen, _) = serve(script, None).await?;
    let failed = failure(&tls_sender(addr, "localhost", false, &pki, true)?).await?;
    assert_eq!(failed, SendFailure::Auth { code: Some(535) });
    assert!(failed.retry_after(1).is_some());
    assert_eq!(failed.error_code(), "smtp_transient:535");
    assert!(!format!("{failed:?} {failed}").contains("support@"), "{failed:?}");
    let sent = commands(&seen);
    assert!(sent.iter().any(|(c, _)| c.starts_with("AUTH")), "{sent:?}");
    assert!(!sent.iter().any(|(c, _)| c.starts_with("MAIL") || c.starts_with("DATA")), "{sent:?}");
    Ok(())
}

/// Une panne passagère à l'identification (4xx, coupure) garde son sens : ce n'est pas un mot de passe refusé.
#[tokio::test]
async fn ac_p1_t9c_brief_login_trouble_is_not_a_refused_password() -> R<()> {
    let pki = pki("auth-brief")?;
    let base = Script { starttls: Some(pki.acceptor.clone()), ..Script::default() };
    for (script, expected) in [
        (
            Script { auth_reply: Some("454 4.7.0 try later"), ..base.clone() },
            SendFailure::Transient { code: Some(454) },
        ),
        (Script { drop_on: Some("AUTH"), ..base }, SendFailure::Network),
    ] {
        let (addr, _, _) = serve(script, None).await?;
        assert_eq!(failure(&tls_sender(addr, "localhost", false, &pki, true)?).await?, expected);
    }
    Ok(())
}

/// P2-T38b : l'essai va jusqu'au mot de passe, jamais plus loin ; chaque panne garde son sens.
#[tokio::test]
async fn ac_p2_t38_send_try_out_stops_at_the_password() -> R<()> {
    let pki = pki("essai")?;
    for (name, auth_reply, want) in [
        ("accepte", None, Ok(())),
        ("refuse", Some("535 5.7.8 bad credentials"), Err(SendFailure::Auth { code: Some(535) })),
    ] {
        let script = Script { starttls: Some(pki.acceptor.clone()), auth_reply, ..Script::default() };
        let (addr, seen, _) = serve(script, None).await?;
        assert_eq!(tls_sender(addr, "localhost", false, &pki, true)?.try_out().await, want, "{name}");
        let sent = commands(&seen);
        assert!(sent.iter().any(|(c, secure)| c.starts_with("AUTH") && *secure), "{name} : {sent:?}");
        assert!(!sent.iter().any(|(c, _)| c.starts_with("MAIL") || c.starts_with("DATA")), "{name} : {sent:?}");
    }
    // Sans chiffrement offert, l'identifiant ne part pas.
    let (addr, seen, _) = serve(Script::default(), None).await?;
    assert_eq!(tls_sender(addr, "localhost", false, &pki, true)?.try_out().await, Err(SendFailure::Tls));
    assert!(!commands(&seen).iter().any(|(c, _)| c.starts_with("AUTH")));
    // Serveur muet : borné.
    let (sender, _, _) = plain(Script { stall_on: Some("EHLO"), ..Script::default() }).await?;
    let sender = sender.with_session_timeout(Duration::from_millis(400));
    assert_eq!(sender.try_out().await, Err(SendFailure::Network));
    Ok(())
}
