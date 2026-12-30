//! P1-T7b2a : protocole du dossier d'échange entre `app` et le service `render` (sans réseau). Une requête est un
//! fichier `<id>.req`, la réponse est `<id>.thumb` (vignette) puis `<id>.png` (copie), ou `<id>.err` (`unsupported`, `too_large` ou `corrupt`).
//! Un processus mort en plein travail laisse `<id>.processing` : au redémarrage, la réponse est `corrupt`.

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use image::{DynamicImage, ImageFormat, RgbaImage};
use render::exchange::{self, ExchangeError};
use render::{RenderError, Rendered};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn scratch(name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("waqf-render-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn png() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_fn(8, 8, |x, y| image::Rgba([x as u8 * 30, y as u8 * 30, 7, 255])))
        .write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

#[test]
fn ac_p1_t7_render_exchange_answers_with_png() -> TestResult {
    let dir = scratch("png")?;
    fs::write(dir.join("aa11.req"), png()?)?;
    assert_eq!(exchange::serve_pending(&dir)?, 1);
    let copy = fs::read(dir.join("aa11.png"))?;
    assert_eq!(copy.get(..4), Some(&[0x89, b'P', b'N', b'G'][..]));
    let thumbnail = fs::read(dir.join("aa11.thumb"))?;
    assert_eq!(thumbnail.get(..3), Some(&[0xFF, 0xD8, 0xFF][..]), "la vignette, un JPEG");
    assert!(!dir.join("aa11.req").exists() && !dir.join("aa11.processing").exists(), "requête consommée");
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_refusals_are_codes_not_content() -> TestResult {
    let dir = scratch("refusals")?;
    fs::write(dir.join("b1.req"), b"PK\x03\x04 not an image")?;
    fs::write(dir.join("b2.req"), [&b"\x89PNG\r\n\x1a\n"[..], &[0u8; 40]].concat())?;
    fs::write(dir.join("b3.req"), b"")?;
    assert_eq!(exchange::serve_pending(&dir)?, 3);
    assert_eq!(fs::read_to_string(dir.join("b1.err"))?, "unsupported");
    assert_eq!(fs::read_to_string(dir.join("b2.err"))?, "corrupt");
    assert_eq!(fs::read_to_string(dir.join("b3.err"))?, "unsupported");
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_dead_process_means_unreadable_image() -> TestResult {
    let dir = scratch("dead")?;
    // Le processus est mort (mémoire, plantage) pendant ce traitement : la requête ne sera jamais rejouée.
    fs::write(dir.join("c1.processing"), png()?)?;
    fs::write(dir.join("c2.req"), png()?)?;
    exchange::recover(&dir)?;
    assert_eq!(fs::read_to_string(dir.join("c1.err"))?, "corrupt");
    assert!(!dir.join("c1.processing").exists());
    assert!(dir.join("c2.req").exists(), "une requête en attente n'est pas touchée");
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_rejects_odd_names_and_non_files() -> TestResult {
    let dir = scratch("names")?;
    fs::write(dir.join("..evil.req"), png()?)?;
    fs::write(dir.join("UPPER.req"), png()?)?;
    fs::write(dir.join(format!("{}.req", "a".repeat(65))), png()?)?;
    fs::create_dir(dir.join("d1.req"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hostname", dir.join("e1.req"))?;
    // Seul le lien est répondu (et jamais suivi) ; le dossier, le nom en majuscules et le nom trop long sont ignorés.
    assert_eq!(exchange::serve_pending(&dir)?, usize::from(cfg!(unix)));
    assert!(!dir.join("d1.png").exists() && !dir.join("UPPER.png").exists());
    #[cfg(unix)]
    {
        assert_eq!(fs::read_to_string(dir.join("e1.err"))?, "corrupt", "un lien n'est jamais suivi");
    }
    assert!(exchange::is_valid_id("a1-b2") && !exchange::is_valid_id("") && !exchange::is_valid_id("a/b"));
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_request_too_large_refused() -> TestResult {
    let dir = scratch("big")?;
    let file = fs::File::create(dir.join("f1.req"))?;
    file.set_len(domain::limits::MAX_RAW_EMAIL_BYTES as u64 + 1)?;
    assert_eq!(exchange::serve_pending(&dir)?, 1);
    assert_eq!(fs::read_to_string(dir.join("f1.err"))?, "too_large");
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_timeout_fails_closed() {
    let slow = exchange::with_deadline(Duration::from_millis(50), || {
        std::thread::sleep(Duration::from_secs(5));
        1
    });
    assert_eq!(slow, Err(ExchangeError::TimedOut));
    assert_eq!(exchange::with_deadline(Duration::from_secs(5), || 7), Ok(7));
}

#[test]
fn ac_p1_t7_render_daemon_serves_and_recovers_after_restart() -> TestResult {
    let dir = scratch("daemon")?;
    fs::write(dir.join("g1.processing"), png()?)?;
    fs::write(dir.join("g2.req"), png()?)?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_render"))
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    while !(dir.join("g2.png").exists() && dir.join("g1.err").exists()) {
        assert!(start.elapsed() < Duration::from_secs(20), "le démon n'a pas répondu");
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill()?;
    child.wait()?;
    assert_eq!(fs::read_to_string(dir.join("g1.err"))?, "corrupt");
    Ok(())
}

#[test]
fn ac_p2_t53_render_daemon_stops_when_asked() -> TestResult {
    let dir = scratch("stop")?;
    // Une demande restée d'avant ne doit pas empêcher le démarrage.
    exchange::ask_stop(&dir)?;
    fs::write(dir.join("s1.req"), png()?)?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_render")).arg(&dir).stdin(Stdio::null()).spawn()?;
    let start = Instant::now();
    while !dir.join("s1.png").exists() {
        assert!(start.elapsed() < Duration::from_secs(20), "le démon n'a pas répondu");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!exchange::stop_asked(&dir));
    let asked = Command::new(env!("CARGO_BIN_EXE_render")).arg("--stop").arg(&dir).status()?;
    assert!(asked.success());
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "le démon ne s'arrête pas");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());
    assert!(!Command::new(env!("CARGO_BIN_EXE_render")).arg("--stop").arg(dir.join("absent")).status()?.success());
    Ok(())
}

#[test]
fn ac_p1_t7_render_daemon_refuses_missing_exchange_dir() -> TestResult {
    let status = Command::new(env!("CARGO_BIN_EXE_render"))
        .arg(std::env::temp_dir().join("waqf-render-absent-dir"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    assert!(!status.success());
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_recovery_survives_hostile_entries() -> TestResult {
    let dir = scratch("hostile")?;
    // Dossiers à la place de fichiers : la reprise ne doit ni échouer ni boucler (sinon le service redémarre sans fin).
    fs::create_dir(dir.join("h1.tmp"))?;
    fs::create_dir(dir.join("h2.processing"))?;
    fs::write(dir.join("h3.processing"), png()?)?;
    exchange::recover(&dir)?;
    exchange::recover(&dir)?;
    assert!(!dir.join("h1.tmp").exists() && !dir.join("h2.processing").exists());
    assert_eq!(fs::read_to_string(dir.join("h3.err"))?, "corrupt");
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_many_leftovers_do_not_hide_requests() -> TestResult {
    let dir = scratch("many")?;
    for n in 0..300 {
        fs::write(dir.join(format!("a{n:03}.err")), "corrupt")?;
    }
    fs::write(dir.join("zz.req"), png()?)?;
    assert_eq!(exchange::serve_pending(&dir)?, 1);
    assert!(dir.join("zz.png").exists());
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_reused_id_gets_no_second_answer() -> TestResult {
    let dir = scratch("reuse")?;
    fs::write(dir.join("k1.err"), "unsupported")?;
    fs::write(dir.join("k1.req"), png()?)?;
    exchange::serve_pending(&dir)?;
    assert_eq!(fs::read_to_string(dir.join("k1.err"))?, "unsupported", "ancienne réponse intacte");
    assert!(!dir.join("k1.png").exists() && !dir.join("k1.req").exists(), "demande jetée, jamais rejouée");
    Ok(())
}

fn slow(_: Vec<u8>) -> Result<Rendered, RenderError> {
    std::thread::sleep(Duration::from_secs(3));
    Err(RenderError::Corrupt)
}

#[cfg(test)]
mod crash {
    use render::{RenderError, Rendered};

    pub fn crashing(_: Vec<u8>) -> Result<Rendered, RenderError> {
        // Plantage du décodeur : le fil meurt sans répondre.
        panic!("plantage simulé")
    }
}
use crash::crashing;

#[test]
fn ac_p1_t7_render_exchange_timeout_stops_process_and_restart_answers_corrupt() -> TestResult {
    let dir = scratch("deadline")?;
    fs::write(dir.join("m1.req"), png()?)?;
    let result = exchange::serve_pending_with(&dir, Duration::from_millis(100), slow);
    assert_eq!(result, Err(ExchangeError::TimedOut), "le processus doit s'arrêter");
    assert!(dir.join("m1.processing").exists() && !dir.join("m1.req").exists());
    // Redémarrage : image illisible, jamais rejouée.
    exchange::recover(&dir)?;
    assert_eq!(fs::read_to_string(dir.join("m1.err"))?, "corrupt");
    assert_eq!(exchange::serve_pending(&dir)?, 0);
    Ok(())
}

#[test]
fn ac_p1_t7_render_exchange_decoder_crash_is_unreadable_image() -> TestResult {
    let dir = scratch("crash")?;
    fs::write(dir.join("n1.req"), png()?)?;
    assert_eq!(exchange::serve_pending_with(&dir, Duration::from_secs(5), crashing)?, 1);
    assert_eq!(fs::read_to_string(dir.join("n1.err"))?, "corrupt");
    Ok(())
}

/// Audit du 22 déc. 2026 (m1) : un tube nommé déposé comme requête ne bloque pas le service (son ouverture attendrait un
/// écrivain pour toujours, hors du délai de traitement) ; un lien n'est ni suivi ni ouvert. La requête suivante passe.
#[test]
fn ac_p1_t7_render_exchange_named_pipe_never_blocks() -> TestResult {
    let dir = scratch("pipe")?;
    assert!(Command::new("mkfifo").arg(dir.join("p1.req")).status()?.success());
    assert!(Command::new("mkfifo").arg(dir.join("cible")).status()?.success());
    std::os::unix::fs::symlink(dir.join("cible"), dir.join("p2.req"))?;
    fs::write(dir.join("p3.req"), png()?)?;
    let (sender, receiver) = std::sync::mpsc::channel();
    let served = dir.clone();
    std::thread::spawn(move || sender.send(exchange::serve_pending(&served)));
    let served = receiver.recv_timeout(Duration::from_secs(10)).map_err(|_| "service bloqué par un tube")?;
    assert_eq!(served?, 3);
    assert_eq!(fs::read_to_string(dir.join("p1.err"))?, "corrupt");
    assert_eq!(fs::read_to_string(dir.join("p2.err"))?, "corrupt");
    assert!(dir.join("p3.png").exists());
    Ok(())
}
