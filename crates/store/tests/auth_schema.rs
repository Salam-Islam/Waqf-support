//! Schéma des agents et de l'authentification (P0-T5a) : rôles SQL et jetons hachés.
//! Chaque test reçoit une base jetable (`testkit::db::fresh`, copie de la base modèle) où les migrations de `crates/store/migrations` sont appliquées.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use sqlx::{PgPool, Row};

/// Tables créées par P0-T5a.
const TABLES: [&str; 8] = [
    "agents",
    "sessions",
    "agent_invitations",
    "agent_passkeys",
    "agent_recovery_codes",
    "teams",
    "team_members",
    "settings",
];

async fn insert_agent(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('agent@example.org', 'Agent', 'agent')")
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn ac_p0_t5a_roles_least_privilege() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // Les quatre rôles existent, sans aucun pouvoir d'administration du serveur.
    let roles = sqlx::query(
        "SELECT rolname, rolcanlogin FROM pg_roles
         WHERE rolname IN ('app_rw', 'app_ro', 'audit_writer', 'migrator')
           AND NOT (rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication OR rolbypassrls)
         ORDER BY rolname",
    )
    .fetch_all(&pool)
    .await?;
    let names: Vec<String> = roles.iter().map(|r| r.get("rolname")).collect();
    assert_eq!(names, ["app_ro", "app_rw", "audit_writer", "migrator"]);
    // audit_writer ne sert qu'à posséder audit_append (P0-T6) : personne ne se connecte sous ce nom.
    assert!(roles.iter().any(|r| r.get::<String, _>("rolname") == "audit_writer" && !r.get::<bool, _>("rolcanlogin")));

    // Les tables appartiennent à migrator, pas au rôle de l'application.
    for table in TABLES {
        let owner: String =
            sqlx::query_scalar("SELECT tableowner::text FROM pg_tables WHERE schemaname = 'public' AND tablename = $1")
                .bind(table)
                .fetch_one(&pool)
                .await?;
        assert_eq!(owner, "migrator", "propriétaire de {table}");
    }

    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());

    // app_rw : lit et écrit les données…
    let insert = "INSERT INTO teams (name) VALUES ('Mosquées')";
    assert_eq!(as_role(&mut conn, "app_rw", insert).await?, None);
    assert_eq!(as_role(&mut conn, "app_rw", "SELECT * FROM sessions").await?, None);
    // … mais ne crée, ne modifie, ne vide ni ne supprime aucune table.
    for ddl in [
        "CREATE TABLE intrus (x int)",
        "DROP TABLE agents",
        "ALTER TABLE agents ADD COLUMN intrus int",
        "TRUNCATE sessions",
        "DELETE FROM agents",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", ddl).await?, denied, "app_rw : {ddl}");
    }

    // app_ro : lecture seule, et jamais les tables qui contiennent des empreintes de secrets.
    assert_eq!(as_role(&mut conn, "app_ro", "SELECT * FROM agents").await?, None);
    assert_eq!(as_role(&mut conn, "app_ro", insert).await?, denied);
    for select in [
        "SELECT * FROM sessions",
        "SELECT * FROM agent_invitations",
        "SELECT * FROM agent_passkeys",
        "SELECT * FROM agent_recovery_codes",
    ] {
        assert_eq!(as_role(&mut conn, "app_ro", select).await?, denied, "app_ro : {select}");
    }

    // audit_writer : aucun droit sur ces tables.
    assert_eq!(as_role(&mut conn, "audit_writer", "SELECT * FROM agents").await?, denied);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t5a_tokens_stored_hashed() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // INV-9 : les colonnes qui identifient un secret sont des empreintes SHA-256 (bytea de 32 octets).
    let hashed = [
        ("sessions", "id_hash"),
        ("agent_invitations", "token_hash"),
        ("agent_recovery_codes", "code_hash"),
        ("canary_probes", "token_hash"),
    ];
    for (table, column) in hashed {
        let data_type: String = sqlx::query_scalar(
            "SELECT data_type::text FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&pool)
        .await?;
        assert_eq!(data_type, "bytea", "{table}.{column}");
    }

    // Aucune autre colonne ne peut contenir un jeton, un code ou un secret en clair.
    // Exceptions nommées et justifiées (ARCHITECTE §8 : on n'affaiblit jamais l'expression régulière).
    let exceptions = [
        // Nom du secret IMAP/SMTP dans la configuration (DATA_MODEL : « nom du secret, jamais le secret »).
        "mailboxes.secret_ref",
        // Même chose pour le secret d'un fournisseur d'envoi séparé (P2-T38a).
        "mailboxes.smtp_secret_ref",
    ];
    let suspicious: Vec<String> = sqlx::query_scalar(
        "SELECT table_name || '.' || column_name FROM information_schema.columns
         WHERE table_schema = 'public'
           AND column_name ~ '(token|secret|password|code|session)'
           AND NOT (data_type = 'bytea' AND column_name LIKE '%\\_hash')",
    )
    .fetch_all(&pool)
    .await?;
    let suspicious: Vec<&String> = suspicious.iter().filter(|c| !exceptions.contains(&c.as_str())).collect();
    assert!(suspicious.is_empty(), "colonnes suspectes : {suspicious:?}");

    // Le schéma refuse tout ce qui n'a pas la taille d'une empreinte SHA-256, dont un jeton brut de 128 bits.
    insert_agent(&pool).await?;
    let inserts = [
        "INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT $1, id, now() + interval '1 day' FROM agents",
        "INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
         SELECT $1, 'nouveau@example.org', 'agent', id, now() + interval '2 days' FROM agents",
        "INSERT INTO agent_recovery_codes (agent_id, code_hash) SELECT id, $1 FROM agents",
    ];
    for sql in inserts {
        for len in [0_usize, 16, 31, 33, 64] {
            let result = sqlx::query(sql).bind(vec![0xab_u8; len]).execute(&pool).await;
            assert_eq!(sqlstate(result)?, Some(CHECK_VIOLATION.to_string()), "{len} octets : {sql}");
        }
        assert_eq!(sqlstate(sqlx::query(sql).bind(vec![0xab_u8; 32]).execute(&pool).await)?, None, "{sql}");
    }
    Ok(())
}
