//! P1-T25e : `deploy/stack/voice-model.sh` pose le modèle de voix. Un fichier inattendu ne sert jamais. `curl` est simulé.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

const MODEL: &[u8] = b"modele de test";
/// `sha256sum` de [`MODEL`], à la place de l'empreinte du vrai fichier.
const REAL: &str = "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb";

struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-voice-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("state"))?;
        fs::write(dir.join("modele"), MODEL)?;
        let sum = Command::new("sha256sum").arg(dir.join("modele")).output()?;
        let sum = String::from_utf8(sum.stdout)?;
        let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/voice-model.sh");
        let script = fs::read_to_string(real)?;
        assert_eq!(script.matches(REAL).count(), 1);
        fs::write(dir.join("voice-model.sh"), script.replace(REAL, sum.split(' ').next().ok_or("empreinte")?))?;
        fs::write(dir.join("waqf.env"), format!("WAQF_STATE={}\n", dir.join("state").display()))?;
        let curl = "#!/bin/sh\necho \"$*\" >> \"$HERE/calls\"\n[ -n \"$FAKE\" ] || exit 22\nwhile [ \"$1\" != --output ]; do shift; done\ncp \"$FAKE\" \"$2\"\n";
        fs::write(dir.join("bin/curl"), curl)?;
        fs::set_permissions(dir.join("bin/curl"), fs::Permissions::from_mode(0o755))?;
        Ok(Self(dir))
    }

    /// `sent` : le fichier que rend le site ; vide : il ne répond pas.
    fn run(&self, sent: &str) -> Result<Output, Box<dyn Error>> {
        let fake = if sent.is_empty() { String::new() } else { self.0.join(sent).display().to_string() };
        Ok(Command::new("bash")
            .args(["-c", "umask 077; exec bash \"$0\""])
            .arg(self.0.join("voice-model.sh"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("HERE", &self.0)
            .env("FAKE", fake)
            .output()?)
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.0.join("calls")).unwrap_or_default().lines().count()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ac_p1_t25_voice_model_is_checked_before_it_serves() -> TestResult {
    let place = Place::new("pose")?;
    let file = place.0.join("state/voice/ggml-small-q5_1.bin");
    fs::write(place.0.join("autre"), "autre chose")?;
    for sent in ["", "autre"] {
        assert!(!place.run(sent)?.status.success(), "{sent:?}");
        assert_eq!(fs::read_dir(place.0.join("state/voice"))?.count(), 0, "aucun reste : {sent:?}");
    }
    let out = place.run("modele")?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fs::read(&file)?, MODEL);
    assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o644, "lisible par le conteneur");
    assert_eq!(fs::metadata(place.0.join("state/voice"))?.permissions().mode() & 0o005, 0o005);

    let before = place.calls();
    assert!(place.run("")?.status.success(), "déjà en place");
    assert_eq!(place.calls(), before, "rien n'est téléchargé de nouveau");
    // Abîmé : repris. Un envoi inattendu laisse ce qui était là.
    fs::write(&file, "abime")?;
    assert!(!place.run("autre")?.status.success());
    assert_eq!(fs::read(&file)?, b"abime");
    assert!(place.run("modele")?.status.success());
    assert_eq!(fs::read(&file)?, MODEL);
    Ok(())
}
