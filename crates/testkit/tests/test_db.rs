//! P2-T2c : base de test modèle (`testkit::db`). Une copie du modèle égale une base migrée de zéro ; chaque test a sa
//! base ; une migration changée donne un nouveau modèle ; la base est supprimée à la fin.

use std::time::Duration;

use sqlx::migrate::{Migration, Migrator};
use sqlx::{Connection, PgConnection, PgPool, SqlSafeStr};
use testkit::db::{self, DbName};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Description d'une base, ligne par ligne, triée : objets du schéma (définitions, propriétaires, droits), extensions,
/// réglages et droits de la base, contenu de chaque table (sans les colonnes d'horodatage de `_sqlx_migrations`) et
/// valeur des séquences. Lue par une connexion à la base décrite.
async fn describe(pool: &PgPool) -> R<Vec<String>> {
    let mut lines: Vec<String> = sqlx::query_scalar(
        "SELECT 'db ' || pg_get_userbyid(datdba) || ' ' || pg_encoding_to_char(encoding) || ' ' || datcollate || ' '
                || datctype || ' ' || datlocprovider::text || ' ' || coalesce(datlocale, '') || ' ' || datallowconn || ' '
                || datconnlimit || ' ' || datistemplate || ' ' || (SELECT spcname FROM pg_tablespace WHERE oid = dattablespace)
                || ' ' || coalesce(shobj_description(oid, 'pg_database'), '')
           FROM pg_database WHERE datname = current_database()
         UNION ALL
         SELECT 'db acl ' || CASE WHEN a.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END || ' ' || a.privilege_type || ' '
                || a.is_grantable || ' ' || pg_get_userbyid(a.grantor)
           FROM pg_database d, aclexplode(d.datacl) a WHERE d.datname = current_database()
         UNION ALL
         SELECT 'db acl null' FROM pg_database WHERE datname = current_database() AND datacl IS NULL
         UNION ALL
         SELECT 'db setting ' || CASE WHEN s.setrole = 0 THEN '' ELSE pg_get_userbyid(s.setrole) END || ' ' || array_to_string(s.setconfig, ',')
           FROM pg_db_role_setting s WHERE s.setdatabase = (SELECT oid FROM pg_database WHERE datname = current_database())
         UNION ALL
         SELECT 'extension ' || extname || ' ' || extversion || ' ' || extnamespace::regnamespace FROM pg_extension
         UNION ALL
         SELECT 'schema ' || nspname || ' ' || pg_get_userbyid(nspowner) || ' ' || coalesce(nspacl::text, '')
           FROM pg_namespace WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema'
         UNION ALL
         SELECT 'relation ' || c.oid::regclass || ' ' || c.relkind::text || ' ' || pg_get_userbyid(c.relowner) || ' '
                || coalesce(c.relacl::text, '') || ' ' || c.relrowsecurity || ' ' || coalesce(c.reloptions::text, '')
           FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'
         UNION ALL
         SELECT 'column ' || a.attrelid::regclass || '.' || a.attname || ' ' || format_type(a.atttypid, a.atttypmod)
                || ' ' || a.attnotnull || ' ' || coalesce(pg_get_expr(d.adbin, d.adrelid), '') || ' '
                || coalesce(a.attacl::text, '')
           FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
           LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
          WHERE a.attnum > 0 AND NOT a.attisdropped AND n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'
         UNION ALL
         SELECT 'constraint ' || conrelid::regclass || ' ' || conname || ' ' || pg_get_constraintdef(oid)
           FROM pg_constraint WHERE connamespace::regnamespace::text NOT LIKE 'pg\\_%'
                AND connamespace::regnamespace::text <> 'information_schema'
         UNION ALL
         SELECT 'index ' || indexdef FROM pg_indexes WHERE schemaname NOT LIKE 'pg\\_%' AND schemaname <> 'information_schema'
         UNION ALL
         SELECT 'trigger ' || pg_get_triggerdef(oid) FROM pg_trigger WHERE NOT tgisinternal
         UNION ALL
         SELECT 'function ' || p.oid::regprocedure || ' ' || pg_get_userbyid(p.proowner) || ' ' || coalesce(p.proacl::text, '')
                || ' ' || CASE WHEN p.prokind IN ('f', 'p') THEN pg_get_functiondef(p.oid) ELSE '' END
           FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
          WHERE n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'
            AND NOT EXISTS (SELECT 1 FROM pg_depend e WHERE e.objid = p.oid AND e.deptype = 'e')
         UNION ALL
         SELECT 'policy ' || schemaname || '.' || tablename || ' ' || policyname || ' ' || cmd || ' '
                || roles::text || ' ' || coalesce(qual, '') || ' ' || coalesce(with_check, '')
           FROM pg_policies
         UNION ALL
         SELECT 'type ' || t.oid::regtype || ' ' || pg_get_userbyid(t.typowner) || ' ' || t.typtype::text || ' '
                || coalesce((SELECT string_agg(enumlabel, ',' ORDER BY enumsortorder) FROM pg_enum WHERE enumtypid = t.oid), '')
           FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
          WHERE n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema' AND t.typtype IN ('e', 'd', 'c')
            AND NOT EXISTS (SELECT 1 FROM pg_class c WHERE c.oid = t.typrelid AND c.relkind <> 'c')
         UNION ALL
         SELECT 'default acl ' || pg_get_userbyid(defaclrole) || ' ' || coalesce(defaclnamespace::regnamespace::text, '')
                || ' ' || defaclobjtype::text || ' ' || defaclacl::text FROM pg_default_acl
         UNION ALL
         SELECT 'sequence ' || schemaname || '.' || sequencename || ' ' || coalesce(last_value::text, 'null')
           FROM pg_sequences",
    )
    .fetch_all(pool)
    .await?;
    // Contenu de chaque table, requêtes écrites par PostgreSQL (`%I`, `%L`).
    let content_queries: Vec<String> = sqlx::query_scalar(
        "SELECT CASE WHEN c.oid = 'public._sqlx_migrations'::regclass
             THEN 'SELECT ''rows _sqlx_migrations '' || string_agg(concat_ws('' '', version, description, success,
                   encode(checksum, ''hex'')), '','' ORDER BY version) FROM public._sqlx_migrations'
             ELSE format('SELECT %L || coalesce(md5(string_agg(t::text, '','' ORDER BY t::text)), '''') FROM %I.%I t',
                   'rows ' || c.oid::regclass::text || ' ', n.nspname, c.relname)
           END
           FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE c.relkind IN ('r', 'p') AND n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'",
    )
    .fetch_all(pool)
    .await?;
    for query in content_queries {
        let line: String = sqlx::query_scalar(sqlx::AssertSqlSafe(query)).fetch_one(pool).await?;
        lines.push(line);
    }
    lines.sort();
    Ok(lines)
}

/// `pool` : base créée vide et migrée de zéro par `#[sqlx::test]`, comme avant P2-T2c.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t2c_copy_matches_database_migrated_from_scratch(pool: PgPool) -> R {
    let (copy, _db) = db::shipped().await?;
    let expected = describe(&pool).await?;
    let actual = describe(&copy).await?;
    assert!(
        expected.iter().any(|l| l == "db setting  jit=off"),
        "réglage de 0065 absent de la base migrée : {expected:#?}"
    );
    assert!(
        expected.iter().any(|l| l.starts_with("db acl PUBLIC CONNECT"))
            && !expected.iter().any(|l| l.starts_with("db acl PUBLIC TEMPORARY")),
        "droits de base de 0003 inattendus : {expected:#?}"
    );
    let missing: Vec<&String> = expected.iter().filter(|l| !actual.contains(l)).collect();
    let extra: Vec<&String> = actual.iter().filter(|l| !expected.contains(l)).collect();
    assert!(missing.is_empty() && extra.is_empty(), "copie différente : absent {missing:#?}, en trop {extra:#?}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t2c_parallel_tests_get_distinct_databases() -> R {
    let ((first, first_db), (second, second_db)) = tokio::try_join!(db::fresh(), db::fresh())?;
    assert_ne!(first_db.name(), second_db.name(), "deux tests partagent une base");
    sqlx::query("CREATE TABLE only_in_first (id int)").execute(&first).await?;
    let seen: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('only_in_first')::text").fetch_one(&second).await?;
    assert_eq!(seen, None, "une table créée dans une base est visible dans l'autre");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t2c_database_dropped_when_guard_released() -> R {
    let (pool, test_db) = db::fresh().await?;
    let name = test_db.name().clone();
    let mut admin = PgConnection::connect_with(&db::admin_options()?).await?;
    let exists = "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)";
    let before: bool = sqlx::query_scalar(exists).bind(name.as_str()).fetch_one(&mut admin).await?;
    assert!(before, "base de test absente : {}", name.as_str());
    // Le pool du test est encore ouvert : la suppression ferme ses connexions.
    sqlx::query("SELECT 1").execute(&pool).await?;
    drop(test_db);
    let after: bool = sqlx::query_scalar(exists).bind(name.as_str()).fetch_one(&mut admin).await?;
    assert!(!after, "base de test non supprimée : {}", name.as_str());
    Ok(())
}

fn migration(version: i64, sql: &str) -> Migration {
    Migration::new(
        version,
        "essai".into(),
        sqlx::migrate::MigrationType::Simple,
        sqlx::AssertSqlSafe(sql.to_owned()).into_sql_str(),
        false,
    )
}

#[tokio::test]
async fn ac_p2_t2c_changed_migration_gives_new_template() -> R {
    let mut conn = PgConnection::connect_with(&db::admin_options()?).await?;
    let base = db::template_name(
        &mut conn,
        &Migrator::with_migrations(vec![migration(1, "SELECT 1"), migration(2, "SELECT 2")]),
    )
    .await?;
    let same = db::template_name(
        &mut conn,
        &Migrator::with_migrations(vec![migration(1, "SELECT 1"), migration(2, "SELECT 2")]),
    )
    .await?;
    let changed = db::template_name(
        &mut conn,
        &Migrator::with_migrations(vec![migration(1, "SELECT 1"), migration(2, "SELECT 3")]),
    )
    .await?;
    let removed = db::template_name(&mut conn, &Migrator::with_migrations(vec![migration(1, "SELECT 1")])).await?;
    let renumbered = db::template_name(
        &mut conn,
        &Migrator::with_migrations(vec![migration(1, "SELECT 1"), migration(3, "SELECT 2")]),
    )
    .await?;
    assert_eq!(base, same, "mêmes migrations, modèle différent");
    for other in [&changed, &removed, &renumbered] {
        assert_ne!(&base, other, "migrations différentes, même modèle");
    }
    assert!(base.as_str().starts_with("waqf_tpl_") && base.as_str().len() == 41, "nom de modèle inattendu : {base:?}");
    Ok(())
}

/// Un modèle à moitié construit (processus tué) est repris de zéro ; le modèle fini refuse les connexions.
#[tokio::test]
async fn ac_p2_t2c_interrupted_build_is_restarted() -> R {
    let mut conn = PgConnection::connect_with(&db::admin_options()?).await?;
    let unique: String = sqlx::query_scalar("SELECT gen_random_uuid()::text").fetch_one(&mut conn).await?;
    let migrator = Migrator::with_migrations(vec![migration(1, &format!("CREATE TABLE built (id int); -- {unique}"))]);
    let template = db::template_name(&mut conn, &migrator).await?;
    let build = format!("{}_build", template.as_str());
    // Sous le verrou : le nettoyage d'un autre test retirerait sinon cette construction pendant qu'on la prépare.
    sqlx::query("SELECT pg_advisory_lock($1)").bind(db::TEMPLATE_LOCK).execute(&mut conn).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{build}\""))).execute(&mut conn).await?;
    let mut half_built = PgConnection::connect_with(&db::admin_options()?.database(&build)).await?;
    sqlx::query("CREATE TABLE built (id int)").execute(&mut half_built).await?;
    half_built.close().await?;
    sqlx::query("SELECT pg_advisory_unlock($1)").bind(db::TEMPLATE_LOCK).execute(&mut conn).await?;

    let ensured = db::ensure_template(&mut conn, &migrator).await?;
    let copy = db::copy_template(&mut conn, &ensured).await?;
    let mut copied = PgConnection::connect_with(&db::admin_options()?.database(copy.as_str())).await?;
    let versions: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations").fetch_all(&mut copied).await?;
    copied.close().await?;
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT datname::text, datallowconn FROM pg_database WHERE datname IN ($1, $2) ORDER BY datname",
    )
    .bind(template.as_str())
    .bind(&build)
    .fetch_all(&mut conn)
    .await?;
    for name in [copy.as_str(), template.as_str()] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP DATABASE \"{name}\" WITH (FORCE)"))).execute(&mut conn).await?;
    }
    assert_eq!(ensured, template);
    assert_eq!(versions, vec![1], "le modèle repris n'a pas ses migrations");
    assert_eq!(
        rows,
        vec![(template.as_str().to_owned(), false)],
        "construction non reprise ou modèle ouvert aux connexions"
    );
    Ok(())
}

#[test]
fn ac_p2_t2c_db_name_refuses_unsafe_characters() {
    for bad in ["", "Majuscule", "a\"b", "a b", "a-b", "é", &"a".repeat(64)] {
        assert!(DbName::parse(bad).is_err(), "nom accepté : {bad:?}");
    }
    for good in ["waqf_tpl_0123456789abcdef", &"a".repeat(63)] {
        assert_eq!(
            DbName::parse(good).map(|n| n.as_str().to_owned()).ok().as_deref(),
            Some(good),
            "nom refusé : {good:?}"
        );
    }
}

async fn create_database(conn: &mut PgConnection, name: &DbName) -> R {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{}\"", name.as_str()))).execute(&mut *conn).await?;
    Ok(())
}

async fn random_hex(conn: &mut PgConnection) -> R<String> {
    Ok(sqlx::query_scalar("SELECT md5(gen_random_uuid()::text)").fetch_one(&mut *conn).await?)
}

/// Nettoyage des bases laissées par un processus tué : seules les copies et modèles abandonnés (sans session, plus
/// vieux que le seuil) et les constructions interrompues sont proposés ; jamais une base en usage, le modèle courant
/// ni une base d'un autre nom.
#[tokio::test]
async fn ac_p2_t2c_stale_databases_only_abandoned_ones() -> R {
    let mut conn = PgConnection::connect_with(&db::admin_options()?).await?;
    // Sous le verrou : le nettoyage des autres tests retirerait sinon les constructions créées ici.
    sqlx::query("SELECT pg_advisory_lock($1)").bind(db::TEMPLATE_LOCK).execute(&mut conn).await?;
    let copy = DbName::parse(&format!("waqf_test_{}", random_hex(&mut conn).await?))?;
    let other_template = DbName::parse(&format!("waqf_tpl_{}", random_hex(&mut conn).await?))?;
    let build = DbName::parse(&format!("waqf_tpl_{}_build", random_hex(&mut conn).await?))?;
    let in_use = DbName::parse(&format!("waqf_test_{}", random_hex(&mut conn).await?))?;
    let current = DbName::parse(&format!("waqf_tpl_{}", random_hex(&mut conn).await?))?;
    // Seule base de ces tests hors des motifs du nettoyage (c'est ce qu'elle vérifie) : supprimée par le test, elle ne
    // resterait que si le test était tué pendant ses quelques millisecondes d'existence.
    let unrelated = DbName::parse(&format!("waqf_test_{}_x", random_hex(&mut conn).await?))?;
    let all = [&copy, &other_template, &build, &in_use, &current, &unrelated];
    for name in all {
        create_database(&mut conn, name).await?;
    }
    let session = PgConnection::connect_with(&db::admin_options()?.database(in_use.as_str())).await?;

    let any_age = db::stale_databases(&mut conn, &current, 0).await?;
    let old_only = db::stale_databases(&mut conn, &current, db::STALE_AFTER_SECS).await?;

    session.close().await?;
    for name in all {
        db::drop_unused_database(&mut conn, name).await?;
    }
    sqlx::query("SELECT pg_advisory_unlock($1)").bind(db::TEMPLATE_LOCK).execute(&mut conn).await?;
    let mine = |list: &[DbName]| -> Vec<String> {
        list.iter().filter(|n| all.contains(n)).map(|n| n.as_str().to_owned()).collect()
    };
    let mut expected = vec![copy.as_str().to_owned(), other_template.as_str().to_owned(), build.as_str().to_owned()];
    expected.sort();
    assert_eq!(mine(&any_age), expected, "bases proposées sans seuil d'âge");
    assert_eq!(mine(&old_only), vec![build.as_str().to_owned()], "bases récentes proposées avec le seuil d'une heure");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t2c_unused_database_dropped_never_a_connected_one() -> R {
    let mut conn = PgConnection::connect_with(&db::admin_options()?).await?;
    let free = DbName::parse(&format!("waqf_test_{}", random_hex(&mut conn).await?))?;
    let busy = DbName::parse(&format!("waqf_test_{}", random_hex(&mut conn).await?))?;
    create_database(&mut conn, &free).await?;
    create_database(&mut conn, &busy).await?;
    let session = PgConnection::connect_with(&db::admin_options()?.database(busy.as_str())).await?;
    let dropped_free = db::drop_unused_database(&mut conn, &free).await;
    let dropped_busy = db::drop_unused_database(&mut conn, &busy).await;
    let exists = "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)";
    let free_left: bool = sqlx::query_scalar(exists).bind(free.as_str()).fetch_one(&mut conn).await?;
    let busy_left: bool = sqlx::query_scalar(exists).bind(busy.as_str()).fetch_one(&mut conn).await?;
    session.close().await?;
    db::drop_unused_database(&mut conn, &busy).await?;
    assert!(dropped_free.is_ok() && !free_left, "base libre non supprimée : {dropped_free:?}");
    assert!(dropped_busy.is_err() && busy_left, "base en usage supprimée : {dropped_busy:?}");
    Ok(())
}

/// Le modèle d'une autre empreinte peut être retiré par le nettoyage d'un autre processus entre sa construction et sa
/// copie (plusieurs branches sur le même PostgreSQL) : la copie reconstruit le modèle et réessaie une fois.
#[tokio::test]
async fn ac_p2_t2c_template_removed_before_copy_is_rebuilt() -> R {
    let mut conn = PgConnection::connect_with(&db::admin_options()?).await?;
    let unique: String = sqlx::query_scalar("SELECT gen_random_uuid()::text").fetch_one(&mut conn).await?;
    let migrator =
        Migrator::with_migrations(vec![migration(1, &format!("CREATE TABLE rebuilt (id int); -- {unique}"))]);
    let template = db::ensure_template(&mut conn, &migrator).await?;
    db::drop_unused_database(&mut conn, &template).await?;

    let copied = db::copy_template_or_rebuild(&mut conn, &migrator, &template).await;

    let copy = copied?;
    let mut session = PgConnection::connect_with(&db::admin_options()?.database(copy.as_str())).await?;
    let table: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('rebuilt')::text").fetch_one(&mut session).await?;
    session.close().await?;
    for name in [&copy, &template] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP DATABASE \"{}\" WITH (FORCE)", name.as_str())))
            .execute(&mut conn)
            .await?;
    }
    assert_eq!(table.as_deref(), Some("rebuilt"), "copie sans les migrations du modèle reconstruit");
    Ok(())
}

/// Seul « modèle absent » (`3D000`) est réessayé : une autre erreur de copie (ici, modèle en usage, `55006`) remonte
/// telle quelle, sans reconstruire de modèle ni réessayer.
#[tokio::test]
async fn ac_p2_t2c_other_copy_error_not_retried() -> R {
    let mut conn = PgConnection::connect_with(&db::admin_options()?).await?;
    let unique: String = sqlx::query_scalar("SELECT gen_random_uuid()::text").fetch_one(&mut conn).await?;
    let migrator = Migrator::with_migrations(vec![migration(1, &format!("SELECT 1; -- {unique}"))]);
    let would_be_rebuilt = db::template_name(&mut conn, &migrator).await?;
    let busy = DbName::parse(&format!("waqf_test_{}", random_hex(&mut conn).await?))?;
    create_database(&mut conn, &busy).await?;
    let session = PgConnection::connect_with(&db::admin_options()?.database(busy.as_str())).await?;

    let copied = db::copy_template_or_rebuild(&mut conn, &migrator, &busy).await;

    session.close().await?;
    let exists = "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)";
    let rebuilt: bool = sqlx::query_scalar(exists).bind(would_be_rebuilt.as_str()).fetch_one(&mut conn).await?;
    if let Ok(copy) = &copied {
        db::drop_unused_database(&mut conn, copy).await?;
    }
    if rebuilt {
        db::drop_unused_database(&mut conn, &would_be_rebuilt).await?;
    }
    db::drop_unused_database(&mut conn, &busy).await?;
    let code = match &copied {
        Err(sqlx::Error::Database(e)) => e.code().map(|c| c.into_owned()),
        _ => None,
    };
    assert_eq!(code.as_deref(), Some("55006"), "erreur de copie inattendue : {copied:?}");
    assert!(!rebuilt, "modèle reconstruit pour une erreur qui n'est pas « modèle absent »");
    Ok(())
}

/// Une copie se fait sous le verrou partagé : tant qu'un nettoyage ou une construction tient le verrou exclusif, elle
/// attend ; le modèle ne peut donc pas disparaître entre sa copie et la lecture de ses réglages.
#[tokio::test]
async fn ac_p2_t2c_copy_waits_for_cleanup_and_build() -> R {
    let mut holder = PgConnection::connect_with(&db::admin_options()?).await?;
    let template = db::ensure_template(&mut holder, &db::MIGRATOR).await?;
    sqlx::query("SELECT pg_advisory_lock($1)").bind(db::TEMPLATE_LOCK).execute(&mut holder).await?;
    let mut copier = PgConnection::connect_with(&db::admin_options()?).await?;
    let blocked = tokio::time::timeout(Duration::from_millis(500), db::copy_template(&mut copier, &template)).await;
    sqlx::query("SELECT pg_advisory_unlock($1)").bind(db::TEMPLATE_LOCK).execute(&mut holder).await?;
    copier.close().await?;
    if let Ok(Ok(copy)) = &blocked {
        db::drop_unused_database(&mut holder, copy).await?;
    }
    assert!(blocked.is_err(), "copie faite pendant que le verrou exclusif était tenu : {blocked:?}");
    Ok(())
}

/// Un modèle introuvable au moment de lire ses réglages est une erreur, jamais une copie sans réglages ni droits.
#[tokio::test]
async fn ac_p2_t2c_settings_of_missing_template_refused() -> R {
    let mut conn = PgConnection::connect_with(&db::admin_options()?).await?;
    let copy = DbName::parse(&format!("waqf_test_{}", random_hex(&mut conn).await?))?;
    let missing = DbName::parse(&format!("waqf_tpl_{}", random_hex(&mut conn).await?))?;
    create_database(&mut conn, &copy).await?;
    let replayed = db::replay_database_level(&mut conn, &missing, &copy).await;
    db::drop_unused_database(&mut conn, &copy).await?;
    assert!(replayed.is_err(), "réglages d'un modèle absent rejoués sans erreur");
    Ok(())
}

/// Le nettoyage prend le verrou sans attendre : tenu par une copie, il est sauté (rien n'est supprimé) ; libre, il a lieu.
#[tokio::test]
async fn ac_p2_t2c_cleanup_skipped_while_lock_held() -> R {
    let mut holder = PgConnection::connect_with(&db::admin_options()?).await?;
    let mut cleaner = PgConnection::connect_with(&db::admin_options()?).await?;
    let current = DbName::parse(&format!("waqf_tpl_{}", random_hex(&mut holder).await?))?;
    let build = DbName::parse(&format!("waqf_tpl_{}_build", random_hex(&mut holder).await?))?;
    // Verrou partagé tenu comme pendant une copie : aucun nettoyage (le nôtre ni celui d'un autre test) ne peut passer.
    sqlx::query("SELECT pg_advisory_lock_shared($1)").bind(db::TEMPLATE_LOCK).execute(&mut holder).await?;
    create_database(&mut holder, &build).await?;
    let while_held = db::clean_stale(&mut cleaner, &current).await?;
    let exists = "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)";
    let kept: bool = sqlx::query_scalar(exists).bind(build.as_str()).fetch_one(&mut holder).await?;
    sqlx::query("SELECT pg_advisory_unlock_shared($1)").bind(db::TEMPLATE_LOCK).execute(&mut holder).await?;
    // Libre : les copies des autres tests se relaient sous le verrou partagé, et un essai sans attente peut ne jamais tomber entre deux.
    // La session attend donc son tour dans la file, puis le nettoyage reprend le verrou qu'elle a déjà.
    sqlx::query("SELECT pg_advisory_lock($1)").bind(db::TEMPLATE_LOCK).execute(&mut cleaner).await?;
    let ran = db::clean_stale(&mut cleaner, &current).await?;
    sqlx::query("SELECT pg_advisory_unlock($1)").bind(db::TEMPLATE_LOCK).execute(&mut cleaner).await?;
    let left: bool = sqlx::query_scalar(exists).bind(build.as_str()).fetch_one(&mut holder).await?;
    db::drop_unused_database(&mut holder, &build).await?;
    assert!(!while_held && kept, "nettoyage fait malgré le verrou tenu (fait : {while_held}, base gardée : {kept})");
    assert!(ran && !left, "nettoyage jamais fait une fois le verrou libre (fait : {ran}, base restante : {left})");
    Ok(())
}

/// Audit du 22 déc. 2026 (T8) : `wait_for_locks` rend la main quand la base montre l'attente, et échoue sinon.
#[tokio::test]
async fn ac_p2_t2c_wait_for_locks_sees_the_blocked_session() -> R {
    let (pool, _db) = db::fresh().await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(1)").execute(&mut *held).await?;
    let waiting = tokio::spawn({
        let pool = pool.clone();
        async move { sqlx::query("SELECT pg_advisory_lock(1)").execute(&pool).await.map(|_| ()) }
    });
    db::wait_for_locks(&pool, 1).await?;
    assert!(!waiting.is_finished());
    assert!(db::wait_for_locks(&pool, 2).await.is_err(), "une seule session attend");
    held.commit().await?;
    waiting.await??;
    Ok(())
}
