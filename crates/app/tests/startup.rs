//! Démarrage du vrai binaire sans PostgreSQL (audit du 22 déc. 2026, T10) : après un redémarrage du serveur, la base peut
//! être plus lente que `app`. Dossiers jetables, secrets de forme valide et sans valeur, aucune boîte.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Le service lancé, tué à la fin du test quoi qu'il arrive.
struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Lance `app` avec `send_replies = true` et une base absente (dossier de socket vide). Rend le service, son adresse et
/// son journal.
fn start(root: &Path, secrets: &[(&str, &str)]) -> Result<(App, String, PathBuf), Box<dyn std::error::Error>> {
    let _ = fs::remove_dir_all(root);
    let (credentials, blobs, no_database) = (root.join("credentials"), root.join("blobs"), root.join("pg"));
    for dir in [&credentials, &blobs, &no_database] {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    for (name, value) in secrets {
        fs::write(credentials.join(name), value)?;
        fs::set_permissions(credentials.join(name), fs::Permissions::from_mode(0o400))?;
    }
    let listen = TcpListener::bind("127.0.0.1:0")?.local_addr()?.to_string();
    let config = root.join("config.toml");
    let text = format!(
        "listen = \"{listen}\"\npublic_origin = \"http://localhost\"\nclient_ip = \"peer\"\nlog_level = \"info\"\n\
         database_url = \"postgres:///waqf?host={}&user=app_rw\"\nconversation_prefix = \"WS\"\nblob_dir = \"{}\"\n\
         send_replies = true\n",
        no_database.display(),
        blobs.display()
    );
    fs::write(&config, text)?;
    let journal = root.join("journal");
    let out = fs::File::create(&journal)?;
    let child = Command::new(env!("CARGO_BIN_EXE_app"))
        .arg(&config)
        .env("CREDENTIALS_DIRECTORY", &credentials)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()?;
    Ok((App(child), listen, journal))
}

/// Première ligne de la réponse à `GET /readyz`, ou `None` tant que rien n'écoute.
fn readyz(listen: &str) -> Option<String> {
    let mut socket = TcpStream::connect(listen).ok()?;
    socket.set_read_timeout(Some(Duration::from_secs(20))).ok()?;
    socket.write_all(b"GET /readyz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").ok()?;
    let mut answer = String::new();
    socket.read_to_string(&mut answer).ok()?;
    answer.lines().next().map(str::to_owned)
}

const CSRF: (&str, &str) = ("csrf_key", "1111111111111111111111111111111111111111111111111111111111111111");
const IP: (&str, &str) = ("ip_hash_key", "2121212121212121212121212121212121212121212121212121212121212121");
const REPLY: (&str, &str) = ("reply_key", "3333333333333333333333333333333333333333333333333333333333333333");

/// Base absente et envoi allumé : le service démarre, dit qu'il n'est pas prêt (503), et la tâche d'envoi essaie.
#[test]
fn ac_p1_t9b_service_starts_without_database() -> TestResult {
    let root = std::env::temp_dir().join(format!("waqf-startup-{}", std::process::id()));
    let (mut app, listen, journal) = start(&root, &[CSRF, IP, REPLY])?;
    let began = Instant::now();
    let (mut answer, mut trying) = (None, false);
    while answer.is_none() || !trying {
        let written = fs::read_to_string(&journal)?;
        assert!(app.0.try_wait()?.is_none(), "le service s'est arrêté : {written}");
        assert!(began.elapsed() < Duration::from_secs(90), "{answer:?} : {written}");
        trying = written.contains("envoi des réponses : base illisible");
        answer = answer.or_else(|| readyz(&listen));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(answer.as_deref(), Some("HTTP/1.1 503 Service Unavailable"));
    drop(app);
    fs::remove_dir_all(root)?;
    Ok(())
}

/// Le secret `reply_key` manquant refuse toujours le démarrage, base présente ou non : il ne dépend pas d'elle.
#[test]
fn ac_p1_t9b_missing_reply_key_refuses_to_start_without_database() -> TestResult {
    let root = std::env::temp_dir().join(format!("waqf-startup-key-{}", std::process::id()));
    let (mut app, _, journal) = start(&root, &[CSRF, IP])?;
    let began = Instant::now();
    let status = loop {
        if let Some(status) = app.0.try_wait()? {
            break status;
        }
        assert!(began.elapsed() < Duration::from_secs(90), "le service tourne sans clé de réponse");
        std::thread::sleep(Duration::from_millis(100));
    };
    let written = fs::read_to_string(&journal)?;
    assert!(!status.success() && written.contains("secret « reply_key » exigé"), "{status} : {written}");
    fs::remove_dir_all(root)?;
    Ok(())
}
