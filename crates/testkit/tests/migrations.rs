//! Migrations livrées (P0-T5b, audit du 9 déc. 2026, G10) : le retour arrière de `deploy.sh` remet l'ancienne image,
//! jamais l'ancien schéma. Une migration qui perd des données (colonne, table, type, nom) ne doit donc jamais partir
//! avec le code qui cesse de s'en servir : elle se livre une version plus tard, après accord explicite ci-dessous.

use std::error::Error;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// Migrations destructives déjà livrées et acceptées : (fichier, fragment exact de l'instruction, en minuscules).
/// Ajouter une entrée se fait dans une PR qui montre que la version précédente n'utilise plus la colonne.
const APPROVED: &[(&str, &str)] = &[("0016_outbox_reply.sql", "drop column last_error")];

/// Retire les commentaires `-- …`, rend opaques les blocs `$$ … $$` (corps de fonctions et blocs `DO`), découpe en
/// instructions, normalise les espaces et passe en minuscules.
fn statements(sql: &str) -> Vec<String> {
    let without_comments: String =
        sql.lines().map(|l| l.split("--").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let mut flat = String::new();
    for (i, part) in without_comments.split("$$").enumerate() {
        if i % 2 == 0 {
            flat.push_str(part);
        } else {
            flat.push_str("$$ $$");
        }
    }
    flat.split(';')
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Raison pour laquelle l'instruction (déjà normalisée) perd des données, s'il y en a une.
fn destructive(statement: &str) -> Option<&'static str> {
    for start in ["drop table", "drop schema", "truncate", "delete from"] {
        if statement.starts_with(start) {
            return Some(start);
        }
    }
    if statement.contains("drop column") {
        return Some("drop column");
    }
    if statement.contains(" rename ") {
        return Some("rename");
    }
    // `ALTER COLUMN c TYPE …` ou `SET DATA TYPE` ; `DROP NOT NULL` et `SET DEFAULT` n'en font pas partie.
    for (at, _) in statement.match_indices("alter column ") {
        let clause = statement.get(at..).unwrap_or("").split(',').next().unwrap_or("");
        if clause.contains(" type ") || clause.contains(" set data type ") {
            return Some("alter column type");
        }
    }
    None
}

fn is_approved(file: &str, statement: &str) -> bool {
    APPROVED.iter().any(|(name, fragment)| *name == file && statement.contains(fragment))
}

#[test]
fn ac_p0_t5b_migrations_never_destroy_data() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../store/migrations");
    let mut files = 0;
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "sql") {
            continue;
        }
        files += 1;
        let name = path.file_name().and_then(|n| n.to_str()).ok_or("nom non UTF-8")?.to_owned();
        for statement in statements(&fs::read_to_string(&path)?) {
            if let Some(reason) = destructive(&statement)
                && !is_approved(&name, &statement)
            {
                offenders.push(format!("{name} ({reason}) : {statement}"));
            }
        }
    }
    assert!(files >= 20, "migrations introuvables : {files} fichiers lus");
    assert!(
        offenders.is_empty(),
        "migration destructive refusée : une migration destructive se livre une version après que le code a cessé \
         d'utiliser la colonne, et s'ajoute à la liste approuvée (APPROVED) dans une PR qui le montre \
         (ARCHITECTE §8, OPERATIONS §2) :\n{}",
        offenders.join("\n")
    );
    // Chaque entrée approuvée existe encore : une entrée périmée ne doit pas rester comme passe-droit.
    for (name, fragment) in APPROVED {
        let sql = fs::read_to_string(dir.join(name))?;
        assert!(statements(&sql).iter().any(|s| s.contains(fragment)), "entrée approuvée périmée : {name} {fragment}");
    }
    Ok(())
}

#[test]
fn ac_p0_t5b_destructive_detector_examples() {
    for bad in [
        "alter table t drop column c",
        "ALTER TABLE t ALTER COLUMN c TYPE bigint",
        "ALTER TABLE t ALTER COLUMN a SET NOT NULL, ALTER COLUMN c SET DATA TYPE text",
        "ALTER TABLE t RENAME COLUMN a TO b",
        "ALTER TABLE t RENAME TO u",
        "DROP TABLE t",
        "drop schema s cascade",
        "TRUNCATE t",
        "DELETE FROM t WHERE x = 1",
    ] {
        let statement = statements(bad).pop().unwrap_or_default();
        assert!(destructive(&statement).is_some(), "non détectée : {bad}");
    }
    for fine in [
        "ALTER TABLE t DROP CONSTRAINT x",
        "ALTER TABLE t ALTER COLUMN c DROP NOT NULL",
        "ALTER TABLE t ALTER COLUMN c SET DEFAULT 'type'",
        "DROP INDEX IF EXISTS i",
        "DROP TRIGGER IF EXISTS n ON t",
        "CREATE TRIGGER n BEFORE TRUNCATE ON t FOR EACH STATEMENT EXECUTE FUNCTION f()",
        "CREATE FUNCTION f() RETURNS void AS $$ BEGIN DELETE FROM t; END $$ LANGUAGE plpgsql",
        "-- DROP TABLE t\nSELECT 1",
    ] {
        let found = statements(fine).iter().find_map(|s| destructive(s));
        assert!(found.is_none(), "faux positif ({found:?}) : {fine}");
    }
}
