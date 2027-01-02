//! P2-T57 : une décision, un fichier dans `docs/decisions/`. Deux branches qui décident le même jour n'écrivent plus au
//! même endroit. L'ancien journal `docs/DECISIONS.md` est figé : on le lit, on n'y ajoute rien.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

/// Empreinte du journal figé. À changer seulement pour retirer un texte qui n'aurait jamais dû être publié.
const FROZEN: u64 = 0x8056_570e_a39d_336d;

const SECTIONS: [&str; 7] = [
    "Produit et périmètre",
    "IA et bot",
    "Données et vie privée",
    "Sécurité",
    "Conception et fiabilité",
    "Dépendances, méthode et livraison",
    "Hébergement",
];

/// Une décision tient en quelques lignes ; au-delà, c'est un ADR.
const MAX_BYTES: usize = 3 * 1024;

fn docs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

/// Empreinte FNV-1a : elle repère un changement par mégarde, pas une fraude (le dépôt et la relecture s'en chargent).
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3))
}

/// `2027-01-02-p2-t57-un-sujet.md` : une date, puis des mots en minuscules sans accent, séparés par un tiret.
fn well_named(name: &str) -> bool {
    let Some((date, subject)) = name.strip_suffix(".md").and_then(|n| n.split_at_checked(10)) else { return false };
    let number = |s: Option<&str>, len: usize, max: u32| {
        s.filter(|s| s.len() == len && s.chars().all(|c| c.is_ascii_digit()))
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(|n| (1..=max).contains(&n))
    };
    let mut parts = date.split('-');
    let dated = number(parts.next(), 4, 9999) && number(parts.next(), 2, 12) && number(parts.next(), 2, 31);
    let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    dated && subject.strip_prefix('-').is_some_and(|s| s.split('-').all(word))
}

/// Ce qui manque à une décision, en clair ; vide si elle est complète.
fn faults(name: &str, text: &str) -> Vec<String> {
    let mut faults = Vec::new();
    let value = |label: &str| text.lines().find_map(|l| l.strip_prefix(label)).map(str::trim).unwrap_or_default();
    if !well_named(name) {
        faults.push("nom attendu : AAAA-MM-JJ-sujet-en-minuscules.md, sans accent".to_owned());
    }
    if text.lines().next().and_then(|l| l.strip_prefix("# ")).is_none_or(|title| title.trim().is_empty()) {
        faults.push("la première ligne est la décision, en titre `# …`".to_owned());
    }
    for label in ["- Raison : ", "- Décidé par : ", "- Référence : "] {
        if value(label).is_empty() {
            faults.push(format!("ligne `{label}…` absente ou vide"));
        }
    }
    if !SECTIONS.contains(&value("- Sujet : ")) {
        faults.push(format!("ligne `- Sujet : …` : un de {SECTIONS:?}"));
    }
    if text.len() > MAX_BYTES {
        faults.push(format!("plus de {MAX_BYTES} octets : écrire un ADR et le citer ici"));
    }
    faults
}

#[test]
fn ac_p2_t57_old_journal_is_frozen() -> TestResult {
    let journal = fs::read(docs().join("DECISIONS.md"))?;
    assert_eq!(
        fingerprint(&journal),
        FROZEN,
        "docs/DECISIONS.md est figé : remettre celui de main et écrire la décision dans docs/decisions/ (voir son README)"
    );
    Ok(())
}

#[test]
fn ac_p2_t57_each_decision_has_its_complete_file() -> TestResult {
    let (mut seen, mut wrong) = (0, Vec::new());
    for entry in fs::read_dir(docs().join("decisions"))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "README.md" {
            continue;
        }
        seen += 1;
        wrong.extend(faults(&name, &fs::read_to_string(entry.path())?).iter().map(|fault| format!("{name} : {fault}")));
    }
    assert!(seen > 0, "aucune décision lue");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn ac_p2_t57_an_incomplete_decision_is_refused() {
    let name = "2027-01-02-p2-t57-un-sujet.md";
    let good =
        "# Faire ceci\n\n- Sujet : Sécurité\n- Raison : cela\n- Décidé par : propriétaire\n- Référence : P2-T57\n";
    assert_eq!(faults(name, good), Vec::<String>::new());
    for (from, to) in [
        ("# Faire ceci", "Faire ceci"),
        ("# Faire ceci", "# "),
        ("Sécurité", "Divers"),
        ("- Raison : cela", "- Raison : "),
        ("- Décidé par : propriétaire\n", ""),
        ("- Référence : P2-T57\n", ""),
    ] {
        assert_eq!(faults(name, &good.replace(from, to)).len(), 1, "{from} -> {to}");
    }
    assert_eq!(faults(name, &format!("{good}{}", "x".repeat(MAX_BYTES))).len(), 1);
    for bad in [
        "un-sujet.md",
        "2027-13-02-sujet.md",
        "2027-01-32-sujet.md",
        "2027-1-02-sujet.md",
        "2027-01-02.md",
        "2027-01-02-.md",
        "2027-01-02-Sujet.md",
        "2027-01-02-décision.md",
        "2027-01-02-un--sujet.md",
        "2027-01-02-sujet.txt",
    ] {
        assert_eq!(faults(bad, good).len(), 1, "{bad}");
    }
}
