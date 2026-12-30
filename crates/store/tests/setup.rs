//! P0-T9b1 : migrations en production et rôle de l'application (ARCHITECTE §8, ADR 0013).
//! Amorçage en superutilisateur pour les seules migrations qui créent des rôles, tout le reste en `migrator` ;
//! base propriété de `migrator` avec la collation intégrée ; application jamais superutilisateur ni propriétaire.

use domain::limits;
use sqlx::{Connection, PgConnection, PgPool, Row};
use store::setup::{self, SetupError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Base jetable en collation glibc, nom fixe (pas de SQL construit) : seul ce test l'utilise.
const LIBC_DB: &str = "ws_t9b_libc";

/// Crée `migrator` s'il manque (rôles partagés par tout le serveur) puis lui donne la base de ce test.
async fn give_database_to_migrator(conn: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "DO $$ BEGIN
           IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'migrator') THEN
             BEGIN CREATE ROLE migrator LOGIN; EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END;
           END IF;
           EXECUTE format('ALTER DATABASE %I OWNER TO migrator', current_database());
         END $$",
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn set_role(conn: &mut PgConnection, role: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT set_config('role', $1, false)").bind(role).execute(&mut *conn).await?;
    Ok(())
}

async fn applied(conn: &mut PgConnection) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version").fetch_all(&mut *conn).await
}

#[sqlx::test(migrations = false)]
async fn ac_p0_t9b_migrate_requires_bootstrap_for_role_migrations(pool: PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    give_database_to_migrator(&mut conn).await?;

    // Base neuve : `migrator` ne peut pas créer les rôles ; il renvoie vers l'amorçage.
    set_role(&mut conn, "migrator").await?;
    assert!(matches!(setup::migrate(&mut conn).await, Err(SetupError::NeedsBootstrap(1))));
    assert!(matches!(setup::bootstrap(&mut conn).await, Err(SetupError::NotSuperuser)));

    // Amorçage en superutilisateur : seulement jusqu'à la dernière migration qui l'exige ; table de suivi à `migrator`.
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    assert!(matches!(setup::migrate(&mut conn).await, Err(SetupError::NotMigrator)));
    setup::bootstrap(&mut conn).await?;
    let last_superuser = setup::SUPERUSER_MIGRATIONS.iter().max().copied().unwrap_or(0);
    let upto: Vec<i64> = store::setup::MIGRATOR.iter().map(|m| m.version).filter(|v| *v <= last_superuser).collect();
    assert_eq!(applied(&mut conn).await?, upto);
    let owner: String = sqlx::query_scalar(
        "SELECT pg_get_userbyid(relowner)::text FROM pg_class WHERE oid = '_sqlx_migrations'::regclass",
    )
    .fetch_one(&mut *conn)
    .await?;
    assert_eq!(owner, "migrator");

    // Le reste en `migrator`, sans erreur, puis une seconde fois sans effet.
    set_role(&mut conn, "migrator").await?;
    setup::migrate(&mut conn).await?;
    setup::migrate(&mut conn).await?;
    let all: Vec<i64> = store::setup::MIGRATOR.iter().map(|m| m.version).collect();
    assert_eq!(applied(&mut conn).await?, all);
    let foreign: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relkind IN ('r', 'S', 'v') AND pg_get_userbyid(c.relowner) <> 'migrator'",
    )
    .fetch_one(&mut *conn)
    .await?;
    assert_eq!(foreign, 0, "tout objet de public appartient à migrator");
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn ac_p0_t9b_migrate_checks_collation_and_owner(pool: PgPool) -> TestResult {
    // Base de test propriété du superutilisateur : refus, avant toute migration.
    let mut conn = pool.acquire().await?;
    assert!(matches!(setup::bootstrap(&mut conn).await, Err(SetupError::DatabaseOwner)));
    let tracked: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations')::text").fetch_one(&mut *conn).await?;
    assert_eq!(tracked, None, "aucune migration jouée");

    // Base propriété de migrator mais en collation glibc : refus aussi.
    give_database_to_migrator(&mut conn).await?;
    sqlx::raw_sql("DROP DATABASE IF EXISTS ws_t9b_libc").execute(&mut *conn).await?;
    sqlx::raw_sql("CREATE DATABASE ws_t9b_libc OWNER migrator TEMPLATE template0 LOCALE_PROVIDER libc LOCALE 'C'")
        .execute(&mut *conn)
        .await?;
    let options = pool.connect_options().as_ref().clone().database(LIBC_DB);
    let mut libc = PgConnection::connect_with(&options).await?;
    let refused = setup::bootstrap(&mut libc).await;
    libc.close().await?;
    sqlx::raw_sql("DROP DATABASE ws_t9b_libc").execute(&mut *conn).await?;
    assert!(matches!(refused, Err(SetupError::Collation)), "{refused:?}");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t9b_app_refuses_superuser_or_owner() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    assert!(matches!(setup::check_app_role(&mut conn).await, Err(SetupError::AppIsSuperuser)));
    set_role(&mut conn, "migrator").await?;
    assert!(matches!(setup::check_app_role(&mut conn).await, Err(SetupError::AppIsOwner)));
    set_role(&mut conn, "app_rw").await?;
    setup::check_app_role(&mut conn).await?;
    let role = sqlx::query("SELECT current_user::text AS r").fetch_one(&mut *conn).await?;
    assert_eq!(role.get::<String, _>("r"), "app_rw");
    set_role(&mut conn, "app_ro").await?;
    setup::check_app_role(&mut conn).await?;
    Ok(())
}

/// Chaque nouvelle connexion du pool de l'application vérifie le rôle : superutilisateur ou propriétaire n'en obtient aucune.
#[tokio::test]
async fn ac_p0_t9b_app_pool_refuses_wrong_role() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let options = pool.connect_options().as_ref().clone();
    for refused in [None, Some("migrator")] {
        let options = refused.map_or_else(|| options.clone(), |role| options.clone().options([("role", role)]));
        let app = setup::app_pool_options().connect_lazy_with(options);
        assert!(app.acquire().await.is_err(), "connexion servie au rôle {refused:?}");
    }
    let app = setup::app_pool_options().connect_lazy_with(options.options([("role", "app_rw")]));
    let role: String = sqlx::query_scalar("SELECT current_user::text").fetch_one(&app).await?;
    assert_eq!(role, "app_rw");
    Ok(())
}

/// Audit du 9 déc. 2026 (M9) : toute connexion de l'application borne ses requêtes, ses attentes de verrou et ses
/// transactions laissées ouvertes ; le web et les tâches de fond ont chacun leur groupe de connexions.
#[tokio::test]
async fn ac_p0_t9b_app_pools_bound_statements_locks_and_idle_transactions() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let options = |role| pool.connect_options().as_ref().clone().options([("role", role)]);
    // Le rôle de lecture seule (journal d'audit, P2-T18) passe les mêmes contrôles et reçoit les mêmes bornes.
    let pools = [
        (setup::app_pool_options(), "app_rw"),
        (setup::jobs_pool_options(), "app_rw"),
        (setup::read_only_pool_options(), "app_ro"),
    ];
    for (pool_options, role) in pools {
        let app = pool_options.connect_lazy_with(options(role));
        let mut conn = app.acquire().await?;
        for (setting, wanted) in
            [("statement_timeout", "30s"), ("lock_timeout", "5s"), ("idle_in_transaction_session_timeout", "1min")]
        {
            let shown: String =
                sqlx::query_scalar("SELECT current_setting($1)").bind(setting).fetch_one(&mut *conn).await?;
            assert_eq!(shown, wanted, "{setting}");
        }
    }
    Ok(())
}

/// L'effet réel : une attente de verrou ne dure pas au-delà de `DB_LOCK_TIMEOUT`, elle échoue (SQLSTATE 55P03).
#[tokio::test]
async fn ac_p0_t9b_lock_wait_is_bounded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    let app = setup::app_pool_options().connect_lazy_with(options);
    let mut holder = app.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(4242)").execute(&mut *holder).await?;
    let started = std::time::Instant::now();
    let waited = sqlx::query("SELECT pg_advisory_lock(4242)").execute(&app).await;
    let code = waited.err().and_then(|e| e.as_database_error().and_then(|d| d.code().map(|c| c.into_owned())));
    assert_eq!(code.as_deref(), Some("55P03"));
    assert!(started.elapsed() < domain::limits::DB_LOCK_TIMEOUT * 2, "attente bornée");
    Ok(())
}

async fn details_ok(conn: &mut PgConnection, details: String) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT audit.details_ok($1::jsonb)").bind(details).fetch_one(conn).await
}

/// Base déjà livrée jusqu'à 0040 par `migrator` (cas du staging) : la livraison s'arrête sur 0041, qui exige
/// l'amorçage ; l'amorçage ne joue qu'elle ; ensuite l'audit admet une empreinte, et la livraison reprend.
#[sqlx::test(migrations = false)]
async fn ac_p5_t3_bootstrap_adds_digest_to_audit_rule(pool: PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    give_database_to_migrator(&mut conn).await?;
    setup::MIGRATOR.run_to(3, &mut *conn).await?;
    sqlx::query("ALTER TABLE _sqlx_migrations OWNER TO migrator").execute(&mut *conn).await?;
    set_role(&mut conn, "migrator").await?;
    setup::MIGRATOR.run_to(40, &mut *conn).await?;
    assert!(matches!(setup::migrate(&mut conn).await, Err(SetupError::NeedsBootstrap(41))));
    let digest = format!(r#"{{"content": "{}"}}"#, "ab".repeat(32));
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    assert!(!details_ok(&mut conn, digest.clone()).await?);
    setup::bootstrap(&mut conn).await?;
    let last: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(&mut *conn).await?;
    assert_eq!(last, 41);
    assert!(details_ok(&mut conn, digest).await?);
    // Toujours ni majuscules, ni longueur voisine, ni phrase.
    for bad in ["AB".repeat(32), "ab".repeat(31), "ab".repeat(33), "une phrase libre".to_owned()] {
        assert!(!details_ok(&mut conn, format!(r#"{{"content": "{bad}"}}"#)).await?, "{bad}");
    }
    set_role(&mut conn, "migrator").await?;
    setup::migrate(&mut conn).await?;
    Ok(())
}

/// Avant de jouer une migration en superutilisateur sur une base livrée, l'amorçage refuse une table de suivi à laquelle
/// `migrator` a ajouté du code (ici une valeur par défaut, puis un déclencheur) : le superutilisateur l'exécuterait.
#[sqlx::test(migrations = false)]
async fn ac_p5_t3_bootstrap_refuses_tampered_ledger(pool: PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    give_database_to_migrator(&mut conn).await?;
    setup::MIGRATOR.run_to(3, &mut *conn).await?;
    sqlx::query("ALTER TABLE _sqlx_migrations OWNER TO migrator").execute(&mut *conn).await?;
    set_role(&mut conn, "migrator").await?;
    setup::MIGRATOR.run_to(40, &mut *conn).await?;
    sqlx::query("ALTER TABLE _sqlx_migrations ALTER COLUMN installed_on SET DEFAULT clock_timestamp()")
        .execute(&mut *conn)
        .await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    assert!(matches!(setup::bootstrap(&mut conn).await, Err(SetupError::LedgerTampered)));
    set_role(&mut conn, "migrator").await?;
    sqlx::query("ALTER TABLE _sqlx_migrations ALTER COLUMN installed_on SET DEFAULT now()").execute(&mut *conn).await?;
    sqlx::query("CREATE FUNCTION public.noop() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$;")
        .execute(&mut *conn)
        .await?;
    sqlx::query("CREATE TRIGGER t BEFORE INSERT ON _sqlx_migrations FOR EACH ROW EXECUTE FUNCTION public.noop()")
        .execute(&mut *conn)
        .await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    assert!(matches!(setup::bootstrap(&mut conn).await, Err(SetupError::LedgerTampered)));
    let last: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(&mut *conn).await?;
    assert_eq!(last, 40);
    // Sans code ajouté, l'amorçage passe.
    sqlx::query("DROP TRIGGER t ON _sqlx_migrations").execute(&mut *conn).await?;
    setup::bootstrap(&mut conn).await?;
    Ok(())
}

/// Revenir à une version antérieure (P2-T22d, audit du 22 déc. L1) : `deploy.sh <ancien digest>` relance `migrate` avec
/// l'ancien binaire, qui ne connaît pas les migrations ajoutées depuis. Elles sont acceptées (« base en avance ») : les
/// migrations ne font qu'ajouter, l'ancienne version les supporte. Une migration connue reste vérifiée (somme de contrôle).
#[sqlx::test(migrations = false)]
async fn ac_p2_t22d_migrate_accepts_newer_schema(pool: PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    give_database_to_migrator(&mut conn).await?;
    setup::bootstrap(&mut conn).await?;
    set_role(&mut conn, "migrator").await?;
    setup::migrate(&mut conn).await?;
    // Une migration plus récente que toutes celles du binaire, jouée par une version future.
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (99999, 'version future', true, '\\x00'::bytea, 0)",
    )
    .execute(&mut *conn)
    .await?;
    // Avant P2-T22d : « VersionMissing(99999) », et l'ancienne version ne pouvait plus être livrée.
    setup::migrate(&mut conn).await?;
    setup::migrate(&mut conn).await?;
    Ok(())
}

/// Dans un cluster, l'amorçage est relancé à chaque démarrage (P2-T53) : sur une base déjà livrée il ne fait rien, même si elle
/// est en avance sur ce binaire (retour arrière). La table de suivi reste contrôlée avant que le superutilisateur la lise.
#[sqlx::test(migrations = false)]
async fn ac_p2_t53_bootstrap_does_nothing_on_a_delivered_database(pool: PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    give_database_to_migrator(&mut conn).await?;
    setup::bootstrap(&mut conn).await?;
    set_role(&mut conn, "migrator").await?;
    setup::migrate(&mut conn).await?;
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (99999, 'version future', true, '\\x00'::bytea, 0)",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    let before = applied(&mut conn).await?;
    setup::bootstrap(&mut conn).await?;
    assert_eq!(applied(&mut conn).await?, before);
    // Une vue au nom de la table ferait exécuter son code par qui la lit.
    set_role(&mut conn, "migrator").await?;
    sqlx::query("ALTER TABLE _sqlx_migrations RENAME TO vraie").execute(&mut *conn).await?;
    sqlx::query("CREATE VIEW _sqlx_migrations AS SELECT * FROM vraie").execute(&mut *conn).await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    assert!(matches!(setup::bootstrap(&mut conn).await, Err(SetupError::LedgerTampered)));
    Ok(())
}

/// Une migration appliquée inconnue du binaire mais plus ancienne que sa dernière (trou, base d'une autre branche) reste
/// refusée : ce n'est pas un retour en arrière (P2-T22d).
#[test]
fn ac_p2_t22d_unknown_migration_in_the_middle_refused() {
    let known = [1, 2, 3, 5];
    assert!(matches!(setup::ahead_of_binary(&[1, 2, 3, 5], &known), Ok(None)));
    assert!(matches!(setup::ahead_of_binary(&[1, 2], &known), Ok(None)), "migrations en attente : rien d'inconnu");
    assert!(matches!(setup::ahead_of_binary(&[1, 2, 3, 5, 6, 9], &known), Ok(Some(9))));
    assert!(matches!(setup::ahead_of_binary(&[1, 2, 3, 4, 5], &known), Err(SetupError::UnknownMigration(4))));
    assert!(matches!(setup::ahead_of_binary(&[0, 1, 2, 3, 5, 6], &known), Err(SetupError::UnknownMigration(0))));
}

/// Audit du 22 déc. 2026 (B7) : un rôle membre d'un autre (`GRANT migrator TO app_rw` oublié après un dépannage), un rôle
/// qui porte un attribut de trop, ou qui possède autre chose qu'une table (fonction, type, schéma), est refusé. Rôle
/// d'essai créé dans une transaction annulée : les rôles sont communs à toutes les bases du serveur.
#[tokio::test]
async fn ac_p0_t9b_app_refuses_member_or_privileged_role() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    for (setup_sql, owner) in [
        ("GRANT migrator TO ws_probe", false),
        ("GRANT pg_write_all_data TO ws_probe", false),
        ("ALTER ROLE ws_probe BYPASSRLS", false),
        ("ALTER ROLE ws_probe CREATEROLE", false),
        ("ALTER ROLE ws_probe CREATEDB", false),
        ("ALTER ROLE ws_probe REPLICATION", false),
        ("CREATE SCHEMA ws_probe_schema AUTHORIZATION ws_probe", true),
        ("ALTER TYPE conv_status OWNER TO ws_probe", true),
        ("ALTER FUNCTION session_usable(sessions, timestamptz) OWNER TO ws_probe", true),
        ("ALTER TABLE tags OWNER TO ws_probe", true),
    ] {
        let mut tx = pool.begin().await?;
        sqlx::raw_sql("CREATE ROLE ws_probe").execute(&mut *tx).await?;
        sqlx::raw_sql("SET LOCAL ROLE ws_probe").execute(&mut *tx).await?;
        setup::check_app_role(&mut tx).await?;
        sqlx::raw_sql("RESET ROLE").execute(&mut *tx).await?;
        sqlx::raw_sql(setup_sql).execute(&mut *tx).await?;
        sqlx::raw_sql("SET LOCAL ROLE ws_probe").execute(&mut *tx).await?;
        let checked = setup::check_app_role(&mut tx).await;
        tx.rollback().await?;
        let refused = if owner {
            matches!(checked, Err(SetupError::AppIsOwner))
        } else {
            matches!(checked, Err(SetupError::AppIsPrivileged))
        };
        assert!(refused, "{setup_sql} : {checked:?}");
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (B1) : une migration plus ancienne que la dernière jouée est appliquée (une base en service ne
/// reste jamais bloquée) mais nommée, pour qu'on vérifie qu'elle ne défait pas une plus récente. Une base neuve ou à
/// jour, ou des migrations qui suivent la dernière, n'annoncent rien.
#[sqlx::test(migrations = false)]
async fn ac_p0_t9b_late_migration_applied_and_named(pool: PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    give_database_to_migrator(&mut conn).await?;
    setup::bootstrap(&mut conn).await?;
    set_role(&mut conn, "migrator").await?;
    let last = setup::MIGRATOR.iter().map(|m| m.version).max().unwrap_or_default();
    assert_eq!(setup::migrate(&mut conn).await?, Vec::<i64>::new(), "base neuve");
    assert_eq!(setup::migrate(&mut conn).await?, Vec::<i64>::new(), "base à jour");
    // Comme si 0068 (un index) et la dernière n'avaient pas encore été livrées, puis comme si seule 0068 manquait.
    let forget = "DELETE FROM _sqlx_migrations WHERE version = 68";
    sqlx::raw_sql("DROP INDEX reply_files_message").execute(&mut *conn).await?;
    sqlx::raw_sql(forget).execute(&mut *conn).await?;
    assert!(last > 68);
    assert_eq!(setup::migrate(&mut conn).await?, [68], "jouée après {last}, et nommée");
    // Attente d'un verrou bornée (04-B15) : une transaction oubliée ne bloque pas l'application derrière la migration.
    let bound: String = sqlx::query_scalar("SHOW lock_timeout").fetch_one(&mut *conn).await?;
    assert_eq!(bound, format!("{}s", limits::DB_MIGRATE_LOCK_TIMEOUT.as_secs()));
    let played = applied(&mut conn).await?;
    assert!(played.contains(&68), "appliquée malgré l'avertissement : {played:?}");
    assert_eq!(setup::late(&[1, 2, 3], &[1, 2, 3, 5, 6]), Vec::<i64>::new(), "en attente, dans l'ordre");
    assert_eq!(setup::late(&[], &[0, 1, 2]), Vec::<i64>::new(), "base vide : rien n'est en retard");
    assert_eq!(setup::late(&[1, 3, 6], &[1, 2, 3, 5, 6, 7]), [2, 5]);
    Ok(())
}
