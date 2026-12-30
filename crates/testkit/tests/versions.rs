//! Versions numérotées (P2-T51) : `docs/VERSIONS.md` et `deploy/version.sh`, sur un vrai dépôt git jetable, sans réseau.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn entry(version: &str, change: &str) -> String {
    format!(
        "## {version} (1 janvier 2027)\n\n- **Ce qui change** : {change}\n- **À faire avant** : rien.\n\
         - **Retour arrière** : possible.\n- **Sécurité** : non.\n\n"
    )
}

/// Dépôt jetable où `docs/VERSIONS.md` prend tour à tour ces contenus, un commit chacun (`None` : pas de fichier).
struct Repo(PathBuf);

impl Repo {
    fn new(name: &str, contents: &[Option<String>]) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-versions-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("docs"))?;
        fs::create_dir_all(dir.join("deploy"))?;
        fs::copy(repo().join("deploy/version.sh"), dir.join("deploy/version.sh"))?;
        let made = Self(dir);
        made.git(&["init", "-q", "-b", "main"])?;
        for (i, content) in contents.iter().enumerate() {
            fs::write(made.0.join("autre"), i.to_string())?;
            if let Some(content) = content {
                fs::write(made.0.join("docs/VERSIONS.md"), format!("# Versions\n\n{content}"))?;
            }
            made.git(&["add", "."])?;
            made.git(&["-c", "user.name=t", "-c", "user.email=t@example.org", "commit", "-q", "-m", "c"])?;
        }
        Ok(made)
    }

    fn git(&self, args: &[&str]) -> Result<String, Box<dyn Error>> {
        let out = Command::new("git").args(args).current_dir(&self.0).output()?;
        assert!(out.status.success(), "git {args:?} : {}", String::from_utf8_lossy(&out.stderr));
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    fn run(&self, what: &str) -> Result<Output, Box<dyn Error>> {
        Ok(Command::new("bash").arg(self.0.join("deploy/version.sh")).arg(what).output()?)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// Le commit qui écrit un nouveau numéro en tête est cette version ; les suivants disent d'où ils partent, avec leur code.
#[test]
fn ac_p2_t51_new_number_makes_the_version() -> TestResult {
    let first = Some(entry("0.9.0", "un."));
    let second = Some(format!("{}{}", entry("0.10.0", "deux."), entry("0.9.0", "un.")));
    for (name, contents, expected) in
        [("premiere", vec![None, first.clone()], "0.9.0"), ("suivante", vec![first.clone(), second], "0.10.0")]
    {
        let out = Repo::new(name, &contents)?.run("name")?;
        assert!(out.status.success(), "{}", said(&out));
        assert_eq!(String::from_utf8(out.stdout)?, format!("{expected}\n"));
    }
    let after = Repo::new("apres", &[first.clone(), first])?;
    let commit = after.git(&["rev-parse", "HEAD"])?;
    let out = after.run("name")?;
    assert_eq!(String::from_utf8(out.stdout)?, format!("0.9.0+{}\n", commit.get(..12).ok_or("commit")?));
    Ok(())
}

/// Plutôt aucune image qu'une image au mauvais numéro.
#[test]
fn ac_p2_t51_doubtful_version_refused() -> TestResult {
    let (old, new) = (entry("0.9.0", "un."), entry("0.10.0", "deux."));
    for (name, contents, reason) in [
        ("recule", vec![Some(new.clone()), Some(old.clone())], "ne suit pas"),
        ("sans-ligne", vec![None, Some(old.replace("- **Retour arrière** : possible.\n", ""))], "Retour arrière"),
        ("vide", vec![None, Some(old.replace("possible.", ""))], "Retour arrière"),
        ("flou", vec![None, Some(old.replace("possible.", "peut-être."))], "Retour arrière"),
        ("securite", vec![None, Some(old.replace("**Sécurité** : non.", "**Sécurité** : bof."))], "Sécurité"),
        ("forme", vec![None, Some(old.replace("0.9.0", "v0.9"))], "illisible"),
        ("zero", vec![None, Some(old.replace("0.9.0", "0.09.0"))], "illisible"),
        ("absent", vec![None, None], "illisible"),
        // Un seul commit connu (clone tronqué) : impossible de dire si le numéro est nouveau.
        ("tronque", vec![Some(old)], "commit précédent"),
    ] {
        let out = Repo::new(name, &contents)?.run("name")?;
        assert!(!out.status.success(), "{name} accepté : {}", said(&out));
        assert!(out.stdout.is_empty(), "{name} : aucun numéro donné");
        assert!(said(&out).contains(reason), "{name} : {}", said(&out));
    }
    Ok(())
}

/// La page de la version ne porte que ses propres lignes.
#[test]
fn ac_p2_t51_notes_hold_one_version() -> TestResult {
    let text = format!("{}{}", entry("0.10.0", "`$(id)` deux."), entry("0.9.0", "un."));
    let out = Repo::new("notes", &[None, Some(text)])?.run("notes")?;
    let notes = said(&out);
    assert!(out.status.success(), "{notes}");
    assert!(notes.starts_with("- **Ce qui change** : `$(id)` deux.\n- **À faire avant** : rien.\n"), "{notes}");
    assert!(notes.trim_end().ends_with("- **Sécurité** : non."), "{notes}");
    assert!(!notes.contains("un.") && !notes.contains("##"), "{notes}");
    Ok(())
}

/// Aucune version encore écrite : l'image le dit, et la première qui arrive ensuite est bien une version.
#[test]
fn ac_p2_t51_before_the_first_version() -> TestResult {
    let none = Repo::new("aucune", &[None, Some("Mode d'emploi.\n".to_owned())])?;
    let commit = none.git(&["rev-parse", "HEAD"])?;
    let out = none.run("name")?;
    assert_eq!(String::from_utf8(out.stdout)?, format!("0.0.0+{}\n", commit.get(..12).ok_or("commit")?));
    assert!(!none.run("notes")?.status.success(), "aucune page à écrire");
    let first = Repo::new("arrive", &[Some("Mode d'emploi.\n".to_owned()), Some(entry("0.9.0", "un."))])?;
    assert_eq!(String::from_utf8(first.run("name")?.stdout)?, "0.9.0\n");
    Ok(())
}

/// Le vrai fichier : la CI saura le lire après la fusion, et chaque version a ses quatre lignes, la plus récente d'abord.
#[test]
fn ac_p2_t51_versions_file_complete() -> TestResult {
    let text = fs::read_to_string(repo().join("docs/VERSIONS.md"))?;
    let mut newer: Option<Vec<u32>> = None;
    for block in text.split("\n## ").skip(1) {
        let title = block.lines().next().unwrap_or_default();
        let number = title.split(' ').next().unwrap_or_default();
        let parts = number.split('.').map(str::parse).collect::<Result<Vec<u32>, _>>()?;
        assert_eq!(parts.len(), 3, "numéro en trois parties : {title}");
        assert!(newer.is_none_or(|newer| newer > parts), "{title} : la plus récente d'abord");
        newer = Some(parts);
        let lines: Vec<&str> = block.lines().skip(1).filter(|line| !line.is_empty()).collect();
        let starts =
            ["- **Ce qui change** : ", "- **À faire avant** : ", "- **Retour arrière** : ", "- **Sécurité** : "];
        assert_eq!(lines.len(), starts.len(), "{title} : quatre lignes");
        for (line, start) in lines.iter().zip(starts) {
            assert!(line.starts_with(start), "{title} : {line}");
        }
    }
    if newer.is_some() {
        let out = Command::new("bash").arg(repo().join("deploy/version.sh")).arg("notes").output()?;
        assert!(out.status.success(), "la publication échouerait : {}", said(&out));
    }
    Ok(())
}
