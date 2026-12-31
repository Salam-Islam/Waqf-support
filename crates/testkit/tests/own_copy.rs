//! P2-T54e : une organisation installe et met à jour depuis sa propre copie du dépôt, par un seul fichier de root.
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type TestResult = Result<(), Box<dyn Error>>;

const SCRIPTS: [&str; 6] = ["deploy.sh", "first-deploy.sh", "release.sh", "update.sh", "waqf", "waqf-compose"];

fn stack() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

/// De `readonly SOURCE=` à la ligne de l'image, puis la ligne du signataire quand le script vérifie une signature.
fn source_block(script: &str) -> Result<(String, Option<String>), Box<dyn Error>> {
    let text = fs::read_to_string(stack().join(script))?;
    let from = text.find("readonly SOURCE=").ok_or("bloc absent")?;
    let image = "readonly IMAGE=ghcr.io/${repo,,}\n";
    let to = from + text[from..].find(image).ok_or("image absente")? + image.len();
    let signer = text.lines().find(|l| l.starts_with("readonly IDENTITY=")).map(str::to_owned);
    Ok((text[from..to].to_owned(), signer))
}

#[test]
fn ac_p2_t54_every_script_follows_the_same_source() -> TestResult {
    let (block, signer) = source_block("deploy.sh")?;
    let signer = signer.ok_or("signataire")?;
    for script in SCRIPTS {
        let (same, by) = source_block(script)?;
        assert_eq!(same, block, "{script}");
        assert!(by.is_none_or(|by| by == signer), "{script}");
    }
    // Rien d'autre ne nomme notre registre dans ce qui tourne sur le serveur, sauf la valeur par défaut de la pile.
    for entry in fs::read_dir(stack())? {
        let path = entry?.path();
        let Ok(text) = fs::read_to_string(&path) else { continue };
        for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
            let line = line.replace("${WAQF_IMAGE:-ghcr.io/salam-islam/waqf-support}", "");
            assert!(!line.contains("ghcr.io/salam-islam"), "{} : {line}", path.display());
        }
    }
    Ok(())
}

#[test]
fn ac_p2_t54_source_names_the_image_and_its_signer() -> TestResult {
    let dir = std::env::temp_dir().join(format!("waqf-source-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("etc/waqf"))?;
    let (block, signer) = source_block("deploy.sh")?;
    let script = format!("set -euo pipefail\n{block}{}\necho \"$IMAGE $IDENTITY\"", signer.ok_or("signataire")?);
    let run = || Command::new("bash").arg("-c").arg(&script).env("WAQF_PREFIX", &dir).output();
    let workflow = ".github/workflows/ci.yml@refs/heads/main";
    let ours = format!("ghcr.io/salam-islam/waqf-support https://github.com/Salam-Islam/Waqf-support/{workflow}\n");
    assert_eq!(String::from_utf8(run()?.stdout)?, ours, "sans fichier, notre dépôt");
    fs::write(dir.join("etc/waqf/source"), "Autre-Asso/Mon.Support\n")?;
    let theirs = format!("ghcr.io/autre-asso/mon.support https://github.com/Autre-Asso/Mon.Support/{workflow}\n");
    assert_eq!(String::from_utf8(run()?.stdout)?, theirs);
    // Illisible : jamais de retour silencieux à un autre dépôt que celui qui a été choisi.
    for wrong in ["", "seul", "a/b/c", "https://github.com/a/b", "a/b c", "a/b\nc/d"] {
        fs::write(dir.join("etc/waqf/source"), wrong)?;
        let out = run()?;
        assert!(!out.status.success() && out.stdout.is_empty(), "accepté : {wrong:?}");
    }
    fs::remove_dir_all(&dir)?;
    Ok(())
}
