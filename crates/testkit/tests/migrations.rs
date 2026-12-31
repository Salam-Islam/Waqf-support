//! Migrations livrées (P0-T5b, audit du 9 déc. 2026, G10) : le retour arrière de `deploy.sh` remet l'ancienne image,
//! jamais l'ancien schéma. Une migration qui perd des données (colonne, table, type, nom, lignes) ne doit donc jamais
//! partir avec le code qui cesse de s'en servir : elle se livre une version plus tard, après accord explicite ci-dessous.
//!
//! Le détecteur est une liste fermée : tout `DROP` est refusé sauf ceux qui ne perdent rien (index, déclencheur,
//! contrainte, `NOT NULL`, valeur par défaut, fonction, politique). Limites connues : il ne lit pas le corps des
//! fonctions (une fonction définie puis appelée par la migration lui échappe) et ne juge que la perte de données, pas
//! la compatibilité avec l'ancienne image (`SET NOT NULL`, `REVOKE`, nouveau `CHECK`) : cela reste du ressort de la relecture.

use std::error::Error;
use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

/// Instructions destructives ou dynamiques déjà livrées et acceptées : (fichier, instruction normalisée ENTIÈRE).
/// L'égalité est exacte : approuver une clause n'approuve pas sa voisine. Ajouter une entrée se fait dans une PR qui
/// montre que la version précédente n'utilise plus ce qui est retiré.
const APPROVED: &[(&str, &str)] = &[
    ("0016_outbox_reply.sql", "alter table public.outbox drop column last_error"),
    // Création des rôles s'ils manquent, et retrait de TEMPORARY à PUBLIC : SQL dynamique relu, sans perte de données.
    (
        "0001_agents_auth.sql",
        "begin for r in select * from ( values ( '' , '' ) , ( '' , '' ) , ( '' , '' ) , ( '' , '' ) ) as v ( name , login ) \
         loop if not exists ( select 1 from pg_roles where rolname = r.name ) then begin execute format ( '' , r.name , r.login )",
    ),
    ("0003_audit_log.sql", "begin execute format ( '' , current_database ( ) )"),
    // JIT coupé pour la base (P2-T5b) : `ALTER DATABASE <base courante> SET jit = off`, relu, sans perte de données.
    ("0065_search_trigrams.sql", "begin execute format ( '' , current_database ( ) )"),
    // Reprise du lien outbox -> message depuis le JSON (M10) : la colonne `message_id` est neuve (toute valeur écrite est
    // gagnée), le JSON n'est pas modifié ; l'ancien code, qui lit encore le JSON, continue de fonctionner.
    (
        "0025_outbox_message_link.sql",
        "update public.outbox o set message_id = m.id from public.messages m where o.kind = '' and m.id::text = o.payload->> ''",
    ),
    // Demandes sensibles retirées (décision du 9 déc. 2026, SPEC §9) : plus aucun code ne lit ni n'écrit la colonne depuis
    // la PR #106, fusionnée avant celle-ci (OPERATIONS §2).
    ("0028_drop_sensitive.sql", "alter table public.conversations drop column sensitive"),
    // Conversion de `kb_editor` (P5-T14d1b, ADR 0020) : sans perte, les quatre droits du rôle sont d'abord écrits en
    // droits en plus. La version précédente lit déjà ces droits avec la session (P5-T14c1, PR 222) : un compte converti y
    // garde exactement ses droits. Une invitation ouverte devient une invitation d'agent (droits à donner après).
    ("0050_kb_editor_conversion.sql", "update public.agents set role = '' where role = ''"),
    (
        "0050_kb_editor_conversion.sql",
        "update public.agent_invitations set role = '' where role = '' and used_at is null",
    ),
    // Guide de mise en route fermé sur un outil déjà en service (P2-T42a) : la colonne est créée par cette migration, aucune
    // valeur n'est donc perdue, et la version précédente ne la lit pas.
    (
        "0178_first_setup.sql",
        "update public.service_settings set setup_ended = true where exists ( select 1 from public.conversations )",
    ),
    // Aucune attente par défaut (P5-T17b, décision du propriétaire du 30 déc. 2026) : un assouplissement déjà demandé vaut
    // tout de suite. Seule sa date d'effet, encore à venir, est ramenée à maintenant ; la demande elle-même est gardée.
    (
        "0181_no_wait_by_default.sql",
        "update public.service_settings set bot_next_at = now ( ) where bot_next_at > now ( )",
    ),
    // Étape du bot des personnes déjà effacées ou anonymisées (P2-T8b9) : perte voulue, limitée à elles. La version précédente
    // lit déjà ces colonnes vides (une demande sans bot) : elle marche sans restaurer la sauvegarde.
    (
        "0215_bot_step_erasure.sql",
        "update public.conversations v set bot_path = '' , bot_version = null , bot_from = null , bot_answers_lost = false from public.contacts c where c.id = v.contact_id and c.erased_at is not null and ( v.bot_path <> '' or v.bot_version is not null or v.bot_answers_lost )",
    ),
];

/// Découpe un script en instructions normalisées : minuscules, espaces simples, parenthèses et virgules isolées,
/// commentaires (`--` et `/* */`) retirés, chaînes remplacées par `''`. Le corps `$balise$ … $balise$` d'un bloc `DO`
/// s'exécute tout de suite : il est découpé à son tour. Celui d'une fonction est rendu opaque.
fn statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut rest = sql;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.split_once('\n').map_or("", |(_, tail)| tail);
            current.push(' ');
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, tail)| tail);
            current.push(' ');
        } else if let Some(after) = rest.strip_prefix('\'') {
            // Fin de chaîne : une apostrophe qui n'est pas doublée.
            let mut tail = after;
            loop {
                match tail.split_once('\'') {
                    Some((_, next)) => match next.strip_prefix('\'') {
                        Some(doubled) => tail = doubled,
                        None => {
                            tail = next;
                            break;
                        }
                    },
                    None => {
                        tail = "";
                        break;
                    }
                }
            }
            rest = tail;
            current.push_str(" '' ");
        } else if let Some((tag, after)) = dollar_tag(rest) {
            let (body, tail) = after.split_once(tag).unwrap_or((after, ""));
            rest = tail;
            if current.split_whitespace().next().is_some_and(|first| first.eq_ignore_ascii_case("do")) {
                out.extend(statements(body));
            }
            current.push_str(" $$ ");
        } else if c == ';' {
            out.push(std::mem::take(&mut current));
            rest = rest.get(1..).unwrap_or("");
        } else {
            if matches!(c, '(' | ')' | ',') {
                current.push(' ');
                current.push(c);
                current.push(' ');
            } else {
                current.extend(c.to_lowercase());
            }
            rest = rest.get(c.len_utf8()..).unwrap_or("");
        }
    }
    out.push(current);
    out.iter().map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty()).collect()
}

/// `$$` ou `$nom$` en tête de `text` : la balise et ce qui la suit.
fn dollar_tag(text: &str) -> Option<(&str, &str)> {
    let inner = text.strip_prefix('$')?;
    let end = inner.find('$')?;
    let name = inner.get(..end)?;
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let tag = text.get(..end + 2)?;
    Some((tag, text.get(end + 2..)?))
}

/// Raison pour laquelle l'instruction normalisée perd des données (ou échappe à la lecture), s'il y en a une.
fn destructive(statement: &str) -> Option<&'static str> {
    let tokens: Vec<&str> = statement.split(' ').collect();
    let at = |i: usize| tokens.get(i).copied().unwrap_or("");
    for (i, token) in tokens.iter().enumerate() {
        let next = at(i + 1);
        match *token {
            "drop"
                if !matches!(next, "index" | "trigger" | "constraint" | "not" | "default" | "function" | "policy") =>
            {
                return Some("drop");
            }
            "truncate" if !matches!(next, "on" | "or" | ",") => return Some("truncate"),
            "delete" if next == "from" => return Some("delete"),
            // `UPDATE t SET`, `UPDATE ONLY t SET`, `UPDATE t AS x SET` ; pas `ON CONFLICT DO UPDATE SET`, ni un droit ou un déclencheur.
            "update" if next != "set" => {
                let after: Vec<&str> = (i + 2..=i + 4).map(at).collect();
                let stop = |t: &&str| matches!(*t, "on" | "of" | "," | "or" | "to" | "from" | "");
                if after.iter().take_while(|t| !stop(t)).any(|t| *t == "set") {
                    return Some("update");
                }
            }
            "rename" if next != "constraint" && !statement.starts_with("alter index ") => return Some("rename"),
            // `ALTER [COLUMN] c TYPE …` ou `SET DATA TYPE`.
            "alter" => {
                let name = if next == "column" { i + 2 } else { i + 1 };
                if at(name + 1) == "type" || (at(name + 1), at(name + 2), at(name + 3)) == ("set", "data", "type") {
                    return Some("changement de type");
                }
            }
            // SQL fabriqué à l'exécution : illisible ici, donc soumis à accord. `EXECUTE FUNCTION` (déclencheur) et le droit EXECUTE ne le sont pas.
            "execute" if !matches!(next, "function" | "procedure" | "on" | ",") => return Some("sql dynamique"),
            _ => {}
        }
    }
    None
}

fn is_approved(file: &str, statement: &str) -> bool {
    APPROVED.iter().any(|(name, approved)| *name == file && *approved == statement)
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
         d'utiliser ce qu'elle retire, et s'ajoute à la liste approuvée (APPROVED) dans une PR qui le montre \
         (OPERATIONS §2) :\n{}",
        offenders.join("\n")
    );
    // Chaque entrée approuvée existe encore : une entrée périmée ne doit pas rester comme passe-droit.
    for (name, approved) in APPROVED {
        let sql = fs::read_to_string(dir.join(name))?;
        assert!(statements(&sql).iter().any(|s| s == approved), "entrée approuvée périmée : {name} {approved}");
    }
    Ok(())
}

#[test]
fn ac_p0_t5b_destructive_detector_examples() {
    for bad in [
        "alter table t drop column c",
        "ALTER TABLE t DROP c",
        "ALTER TABLE t DROP IF EXISTS c CASCADE",
        "ALTER TABLE t ALTER COLUMN c TYPE bigint",
        "ALTER TABLE t ALTER c TYPE int USING 0",
        "ALTER TABLE t ALTER COLUMN a SET NOT NULL, ALTER COLUMN c SET DATA TYPE text",
        "ALTER TABLE t RENAME COLUMN a TO b",
        "ALTER TABLE t RENAME TO u",
        "DROP TABLE t",
        "drop schema s cascade",
        "DROP TYPE x CASCADE",
        "DROP EXTENSION citext CASCADE",
        "DROP VIEW v CASCADE",
        "DROP OWNED BY app_rw",
        "TRUNCATE t",
        "DELETE FROM t WHERE x = 1",
        "UPDATE t SET c = NULL",
        "UPDATE ONLY t SET c = NULL",
        "UPDATE t AS x SET c = NULL",
        "WITH d AS (DELETE FROM t RETURNING 1) SELECT count(*) FROM d",
        "/* note */ DROP TABLE t",
        "DO $$ BEGIN DROP TABLE t; END $$",
        "DO $x$ BEGIN DROP TABLE t; END $x$",
        "DO $$ BEGIN EXECUTE 'TRUNCATE t'; END $$",
        "SELECT 'a--b'; DROP TABLE t;",
        "SELECT '$$'; DROP TABLE t; SELECT '$$'",
        "SELECT 'it''s'; TRUNCATE t",
    ] {
        assert!(statements(bad).iter().any(|s| destructive(s).is_some()), "non détectée : {bad}");
    }
    for fine in [
        "ALTER TABLE t DROP CONSTRAINT x",
        "ALTER TABLE t ALTER COLUMN c DROP NOT NULL",
        "ALTER TABLE t ALTER COLUMN c SET DEFAULT 'type'",
        "ALTER TABLE t ALTER COLUMN type SET DEFAULT 'a type b'",
        "ALTER TABLE t RENAME CONSTRAINT a TO b",
        "ALTER INDEX i RENAME TO j",
        "ALTER TYPE agent_role OWNER TO migrator",
        "DROP INDEX IF EXISTS i",
        "DROP TRIGGER IF EXISTS n ON t",
        "CREATE TRIGGER n BEFORE TRUNCATE ON t FOR EACH STATEMENT EXECUTE FUNCTION f()",
        "CREATE TRIGGER n BEFORE UPDATE OR DELETE ON t FOR EACH ROW EXECUTE FUNCTION f()",
        "CREATE TRIGGER n AFTER UPDATE OF disabled_at ON t FOR EACH ROW EXECUTE FUNCTION f()",
        "GRANT SELECT, INSERT, UPDATE, DELETE ON t TO app_rw",
        "REVOKE TRUNCATE, REFERENCES ON t FROM app_rw",
        "GRANT EXECUTE ON FUNCTION f() TO app_rw",
        "CREATE TABLE u (id uuid REFERENCES t ON DELETE CASCADE ON UPDATE RESTRICT)",
        "INSERT INTO t VALUES (1) ON CONFLICT (id) DO UPDATE SET c = 1",
        "COMMENT ON TABLE t IS 'x; delete from y'",
        "CREATE FUNCTION f() RETURNS void AS $$ BEGIN DELETE FROM t; END $$ LANGUAGE plpgsql",
        "CREATE FUNCTION f() RETURNS void AS $f$ BEGIN DELETE FROM t; END $f$ LANGUAGE plpgsql",
        "-- DROP TABLE t\nSELECT 1",
    ] {
        let found = statements(fine).iter().find_map(|s| destructive(s));
        assert!(found.is_none(), "faux positif ({found:?}) : {fine}");
    }
}

#[test]
fn ac_p0_t5b_approval_is_exact_statement() {
    let wider = "ALTER TABLE public.outbox DROP COLUMN last_error, DROP COLUMN payload";
    let statement = statements(wider).pop().unwrap_or_default();
    assert!(destructive(&statement).is_some() && !is_approved("0016_outbox_reply.sql", &statement));
    assert!(is_approved("0016_outbox_reply.sql", "alter table public.outbox drop column last_error"));
}
