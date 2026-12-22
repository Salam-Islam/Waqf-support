//! Journal d'audit chaîné (P0-T6a) : `audit.audit_append`, `audit.verify_chain`, droits et durcissement.
//! Chaque test reçoit une base jetable (`testkit::db::fresh`, copie de la base modèle) où les migrations de `crates/store/migrations` sont appliquées.
//! La connexion de test est superutilisateur : elle joue l'attaquant qui contourne tout, et `as_role` joue les autres rôles.

use std::fmt::Write as _;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::limits;
use sqlx::{PgPool, Postgres, Transaction};

mod common;

const LOCK_NOT_AVAILABLE: &str = "55P03";

/// Une ligne d'audit minimale écrite par l'application : un job système, sans cible ni IP.
const APPEND: &str =
    "SELECT audit.audit_append('system', NULL, 'test.append', NULL, NULL, jsonb_build_object('n', $1::int))";

/// Écrit en `app_rw` une ligne d'agent dont les détails sont `details` (texte JSON lié, jamais interpolé).
async fn append_details(pool: &PgPool, details: &str) -> Result<Option<String>, sqlx::Error> {
    let mut tx = app_transaction(pool).await?;
    let sql = "SELECT audit.audit_append('agent', '0190a8f0-0000-7000-8000-000000000001', 'agent.login',
               'agent:0190a8f0-0000-7000-8000-000000000001', decode(repeat('09', 32), 'hex'), $1::jsonb)";
    let state = sqlstate(sqlx::query(sql).bind(details).execute(&mut *tx).await)?;
    tx.commit().await?;
    Ok(state)
}

/// Ouvre une transaction qui agit en `app_rw` jusqu'à sa fin (`SET LOCAL ROLE`).
async fn app_transaction(pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', true)").execute(&mut *tx).await?;
    Ok(tx)
}

/// Écrit `count` lignes d'audit en `app_rw`, une transaction chacune, et renvoie leurs numéros.
async fn append_committed(pool: &PgPool, count: i32) -> Result<Vec<i64>, sqlx::Error> {
    let mut seqs = Vec::new();
    for n in 0..count {
        let mut tx = app_transaction(pool).await?;
        seqs.push(sqlx::query_scalar(APPEND).bind(n).fetch_one(&mut *tx).await?);
        tx.commit().await?;
    }
    Ok(seqs)
}

/// Première ligne dont la chaîne est rompue, `None` si la chaîne est intacte.
async fn verify(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(pool).await
}

async fn audit_rows(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(pool).await
}

#[tokio::test]
async fn ac_p0_t6_tamper_detected() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let seqs = append_committed(&pool, 5).await?;
    let [_, second, third, fourth, fifth] = seqs.as_slice() else { panic!("5 lignes attendues : {seqs:?}") };
    assert_eq!(verify(&pool).await?, None, "chaîne neuve intacte");

    // Un superutilisateur peut tout contourner, y compris les déclencheurs qui refusent UPDATE et DELETE.
    let mut conn = pool.acquire().await?;
    sqlx::query("ALTER TABLE audit.audit_log DISABLE TRIGGER USER").execute(&mut *conn).await?;

    // 1. Supprimer une ligne au milieu : la suivante ne se raccroche plus à rien.
    sqlx::query("DELETE FROM audit.audit_log WHERE seq = $1").bind(fourth).execute(&mut *conn).await?;
    assert_eq!(verify(&pool).await?, Some(*fifth), "ligne supprimée");

    // 2. Modifier le contenu d'une ligne plus ancienne : la chaîne casse d'abord à cette ligne.
    let update = "UPDATE audit.audit_log SET details = '{\"n\": 99}' WHERE seq = $1";
    sqlx::query(update).bind(second).execute(&mut *conn).await?;
    assert_eq!(verify(&pool).await?, Some(*second), "contenu modifié");

    // 3. Recalculer aussi l'empreinte de la ligne modifiée : la chaîne casse à la ligne suivante.
    sqlx::query(
        "UPDATE audit.audit_log
         SET hash = audit.audit_hash(prev_hash, at, actor_kind, actor_id, action, target, ip_hash, details)
         WHERE seq = $1",
    )
    .bind(second)
    .execute(&mut *conn)
    .await?;
    assert_eq!(verify(&pool).await?, Some(*third), "empreinte recalculée");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_audit_in_same_transaction() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // L'état et l'audit sont écrits par la même transaction de l'application : annulée, il ne reste rien.
    let mut tx = app_transaction(&pool).await?;
    sqlx::query("INSERT INTO teams (name) VALUES ('Mosquées')").execute(&mut *tx).await?;
    sqlx::query(APPEND).bind(1).execute(&mut *tx).await?;
    tx.rollback().await?;
    assert_eq!(audit_rows(&pool).await?, 0, "rollback : aucune ligne d'audit");
    let teams: i64 = sqlx::query_scalar("SELECT count(*) FROM teams").fetch_one(&pool).await?;
    assert_eq!(teams, 0);

    // Validée : l'état et l'audit sont là ensemble, et le numéro perdu par le rollback ne casse pas la chaîne.
    let mut tx = app_transaction(&pool).await?;
    sqlx::query("INSERT INTO teams (name) VALUES ('Mosquées')").execute(&mut *tx).await?;
    sqlx::query(APPEND).bind(2).execute(&mut *tx).await?;
    tx.commit().await?;
    assert_eq!(audit_rows(&pool).await?, 1);
    assert_eq!(verify(&pool).await?, None);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_concurrent_appends_keep_chain() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    const WRITERS: i32 = 8;
    const PER_WRITER: i32 = 25;
    let mut writers = Vec::new();
    for _ in 0..WRITERS {
        let pool = pool.clone();
        writers.push(tokio::spawn(async move { append_committed(&pool, PER_WRITER).await }));
    }
    for writer in writers {
        writer.await.map_err(|e| sqlx::Error::Protocol(e.to_string()))??;
    }
    assert_eq!(audit_rows(&pool).await?, i64::from(WRITERS * PER_WRITER));
    assert_eq!(verify(&pool).await?, None, "chaîne intacte après écritures parallèles");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_canonical_hash_vector() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // Vecteur figé : toute modification de la ligne canonique (ou du texte jsonb de PostgreSQL) le casse.
    // La même valeur, calculée hors de PostgreSQL, sert à vérifier l'export (P0-T6b).
    let hash: String = sqlx::query_scalar(
        "SELECT encode(audit.audit_hash(decode(repeat('00', 32), 'hex'), '2026-12-02 10:00:00+00', 'agent',
                '0190a8f0-0000-7000-8000-000000000001', 'agent.login', 'agent:0190a8f0-0000-7000-8000-000000000001',
                decode(repeat('09', 32), 'hex'),
                '{\"passkeys\": 2, \"first\": true, \"by\": \"0190a8f0-0000-7000-8000-000000000001\"}'), 'hex')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(hash, "e6209c5025229636703077fc88342bf8c00b461344ec4be2fbd56c396e9409e7");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_append_definer_fixed_search_path() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // SECURITY DEFINER, possédée par audit_writer, search_path figé sans schéma inscriptible, attente de verrou bornée.
    let (definer, owner, config): (bool, String, Vec<String>) = sqlx::query_as(
        "SELECT prosecdef, proowner::regrole::text, coalesce(proconfig, '{}') FROM pg_proc
         WHERE oid = 'audit.audit_append(text, uuid, text, text, bytea, jsonb)'::regprocedure",
    )
    .fetch_one(&pool)
    .await?;
    assert!(definer, "audit_append doit être SECURITY DEFINER");
    assert_eq!(owner, "audit_writer");
    assert_eq!(config, ["search_path=pg_catalog, pg_temp", "lock_timeout=2s"]);

    // Les autres fonctions de l'audit : droits de l'appelant, search_path figé, possédées par audit_owner.
    let others: Vec<(String, bool, String, Vec<String>)> = sqlx::query_as(
        "SELECT proname::text, prosecdef, proowner::regrole::text, coalesce(proconfig, '{}') FROM pg_proc
         WHERE pronamespace = 'audit'::regnamespace AND proname <> 'audit_append' ORDER BY proname",
    )
    .fetch_all(&pool)
    .await?;
    let names: Vec<&str> = others.iter().map(|o| o.0.as_str()).collect();
    assert_eq!(names, ["audit_hash", "details_ok", "refuse_change", "verify_chain"]);
    for (name, definer, owner, config) in others {
        assert!(!definer, "{name} ne doit pas être SECURITY DEFINER");
        assert_eq!(owner, "audit_owner", "{name}");
        assert_eq!(config, ["search_path=pg_catalog, pg_temp"], "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_append_executable_only_by_app_rw() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // PUBLIC n'a EXECUTE sur aucune fonction de l'audit ; seul app_rw écrit, seul app_ro vérifie.
    let public_grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc, aclexplode(coalesce(proacl, acldefault('f', proowner))) AS a
         WHERE pronamespace = 'audit'::regnamespace AND a.grantee = 0",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(public_grants, 0, "EXECUTE accordé à PUBLIC");

    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
    let append = "SELECT audit.audit_append('system', NULL, 'test.append', NULL, NULL, '{}')";
    assert_eq!(as_role(&mut conn, "app_rw", append).await?, None);
    for role in ["app_ro", "migrator"] {
        assert_eq!(as_role(&mut conn, role, append).await?, denied, "{role} : audit_append");
    }
    assert_eq!(as_role(&mut conn, "app_ro", "SELECT audit.verify_chain()").await?, None);
    for role in ["app_rw", "migrator"] {
        assert_eq!(as_role(&mut conn, role, "SELECT audit.verify_chain()").await?, denied, "{role} : verify_chain");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_no_temporary_for_public() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // Sans TEMPORARY, aucun rôle de l'application ne peut glisser un objet dans pg_temp.
    let public_temp: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_database, aclexplode(coalesce(datacl, acldefault('d', datdba))) AS a
         WHERE datname = current_database() AND a.grantee = 0 AND a.privilege_type = 'TEMPORARY'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(public_temp, 0, "TEMPORARY accordé à PUBLIC");

    let mut conn = pool.acquire().await?;
    for role in ["app_rw", "app_ro", "migrator"] {
        let created = as_role(&mut conn, role, "CREATE TEMP TABLE intrus (x int)").await?;
        assert_eq!(created, Some(INSUFFICIENT_PRIVILEGE.to_string()), "{role} : table temporaire");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_audit_log_append_only() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    append_committed(&pool, 1).await?;
    let mut conn = pool.acquire().await?;

    // audit_owner possède le journal, ne se connecte pas, n'a aucun pouvoir et personne n'en est membre.
    let owner: (bool, bool, i64) = sqlx::query_as(
        "SELECT rolcanlogin, rolsuper OR rolcreaterole OR rolcreatedb OR rolbypassrls,
                (SELECT count(*) FROM pg_auth_members WHERE roleid = r.oid)
         FROM pg_roles AS r WHERE rolname = 'audit_owner'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(owner, (false, false, 0));
    let owners: Vec<String> = sqlx::query_scalar(
        "SELECT nspowner::regrole::text FROM pg_namespace WHERE nspname = 'audit'
         UNION ALL SELECT relowner::regrole::text FROM pg_class
         WHERE relnamespace = 'audit'::regnamespace AND relkind = 'r'",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(owners, ["audit_owner"; 3], "schéma, audit_log et chain_lock");

    // Le pire cas : migrator possède aussi la base (note T9). Il ne touche pas davantage au journal.
    sqlx::query("DO $$ BEGIN EXECUTE format('ALTER DATABASE %I OWNER TO migrator', current_database()); END $$")
        .execute(&mut *conn)
        .await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
    let changes = [
        "INSERT INTO audit.audit_log (actor_kind, action, prev_hash, hash) VALUES ('bot', 'x', '\\x00', '\\x00')",
        "UPDATE audit.audit_log SET action = 'x'",
        "DELETE FROM audit.audit_log",
        "TRUNCATE audit.audit_log",
    ];
    let owner_only = [
        "ALTER TABLE audit.audit_log DISABLE TRIGGER USER",
        "DROP TABLE audit.audit_log",
        "DROP SCHEMA audit CASCADE",
        "ALTER FUNCTION audit.audit_hash(bytea, timestamptz, text, uuid, text, text, bytea, jsonb) RENAME TO x",
    ];
    // app_rw passe par audit_append, jamais par la table ; app_ro ne fait que lire.
    assert_eq!(as_role(&mut conn, "app_rw", "SELECT * FROM audit.audit_log").await?, denied);
    assert_eq!(as_role(&mut conn, "app_ro", "SELECT * FROM audit.audit_log").await?, None);
    for role in ["app_rw", "app_ro", "migrator"] {
        for sql in changes.iter().chain(&owner_only) {
            assert_eq!(as_role(&mut conn, role, sql).await?, denied, "{role} : {sql}");
        }
    }

    // Même un superutilisateur en mode réplication ne passe pas les déclencheurs (ENABLE ALWAYS) sans les désactiver.
    sqlx::query("SET session_replication_role = replica").execute(&mut *conn).await?;
    for sql in changes.iter().skip(1) {
        assert_eq!(sqlstate(sqlx::query(*sql).execute(&mut *conn).await)?, denied, "superutilisateur : {sql}");
    }
    assert_eq!(audit_rows(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_chain_lock_private_and_bounded() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // Aucun rôle ne peut prendre le verrou de la chaîne pour bloquer l'audit (et donc l'application).
    let mut conn = pool.acquire().await?;
    for role in ["app_rw", "app_ro", "migrator"] {
        let lock = as_role(&mut conn, role, "SELECT * FROM audit.chain_lock FOR UPDATE").await?;
        assert_eq!(lock, Some(INSUFFICIENT_PRIVILEGE.to_string()), "{role} : verrou");
    }
    // Si le verrou est tenu (ici par un superutilisateur), l'écriture échoue après lock_timeout au lieu d'attendre sans fin.
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT * FROM audit.chain_lock FOR UPDATE").execute(&mut *holder).await?;
    let mut tx = app_transaction(&pool).await?;
    let blocked = sqlstate(sqlx::query(APPEND).bind(1).execute(&mut *tx).await)?;
    assert_eq!(blocked, Some(LOCK_NOT_AVAILABLE.to_string()));
    tx.rollback().await?;
    holder.rollback().await?;
    assert_eq!(append_committed(&pool, 1).await?.len(), 1, "verrou libéré : l'écriture repasse");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_columns_reject_free_text() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // Aucune colonne ne laisse passer du texte libre (un nom, un email) : seuls des codes et des identifiants entrent.
    let refused = [
        "SELECT audit.audit_append('system', NULL, 'Connexion de ali@example.org', NULL, NULL, '{}')",
        "SELECT audit.audit_append('system', NULL, 'agent.login', 'email:ali@example.org', NULL, '{}')",
        "SELECT audit.audit_append('system', NULL, 'agent.login', NULL, '\\x0102', '{}')",
        "SELECT audit.audit_append('pirate', NULL, 'agent.login', NULL, NULL, '{}')",
        "SELECT audit.audit_append('agent', NULL, 'agent.login', NULL, NULL, '{}')",
        "SELECT audit.audit_append('system', '0190a8f0-0000-7000-8000-000000000001', 'agent.login', NULL, NULL, '{}')",
    ];
    // details : objet plat, clés et valeurs codées, borné en nombre de clés et en taille.
    let mut too_many = String::from("{");
    for n in 0..=limits::AUDIT_DETAILS_MAX_ENTRIES {
        let _ = write!(too_many, "{}\"k{n}\": 1", if n == 0 { "" } else { ", " });
    }
    too_many.push('}');
    let giant = format!("{{\"n\": 1{}}}", "0".repeat(limits::AUDIT_DETAILS_MAX_BYTES));
    let bad_details = [
        "[\"ali@example.org\"]".to_string(),
        "{\"email\": \"ali@example.org\"}".to_string(),
        "{\"texte\": \"Bonjour, je suis Ali\"}".to_string(),
        "{\"a\": {\"b\": 1}}".to_string(),
        "{\"a\": null}".to_string(),
        "{\"a.b\": 1}".to_string(),
        "{\"Email\": 1}".to_string(),
        too_many.clone(),
        giant,
    ];
    let mut conn = pool.acquire().await?;
    let invalid = Some(CHECK_VIOLATION.to_string());
    for sql in refused {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, invalid, "{sql}");
    }
    for details in bad_details {
        assert_eq!(append_details(&pool, &details).await?, invalid, "{}", details.get(..60).unwrap_or(&details));
    }

    // Le maximum permis passe : 16 clés, codes, uuid, nombres et booléens.
    let sixteen = too_many.replacen("\"k0\": 1, ", "", 1);
    let good = [
        sixteen,
        "{\"by\": \"0190a8f0-0000-7000-8000-000000000001\", \"method\": \"passkey.v2\", \"first\": true}".to_string(),
    ];
    for details in good {
        assert_eq!(append_details(&pool, &details).await?, None, "{details}");
    }
    assert_eq!(verify(&pool).await?, None);
    Ok(())
}
