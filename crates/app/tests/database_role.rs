//! Le vrai binaire devant un vrai PostgreSQL (audit du 22 déc. 2026, B1 et B7) : livraison des migrations et rôle refusé
//! au démarrage. Dossiers jetables, secrets de forme valide et sans valeur, aucune boîte.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use domain::authz::can_export_everything;
use domain::{AgentId, Role, Timestamp};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::{ConnectOptions, Connection, PgConnection};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Base jetable, nom fixe (pas de SQL construit) : seul un test l'utilise.
const BASE: &str = "ws_app_migrate";

/// Le programme lancé, tué à la fin du test quoi qu'il arrive.
struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Le PostgreSQL de test, en superutilisateur.
fn server() -> TestResult<PgConnectOptions> {
    let url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://postgres@127.0.0.1:5432/waqf".into());
    Ok(PgConnectOptions::from_str(&url)?.ssl_mode(PgSslMode::Disable))
}

/// Dossier jetable avec une configuration sur `database` et les secrets du démarrage ; rend la configuration.
fn prepare(root: &Path, database: &PgConnectOptions) -> TestResult<PathBuf> {
    let _ = fs::remove_dir_all(root);
    let credentials = root.join("credentials");
    fs::create_dir_all(&credentials)?;
    fs::set_permissions(&credentials, fs::Permissions::from_mode(0o700))?;
    for (name, digits) in [("csrf_key", "12"), ("ip_hash_key", "21")] {
        fs::write(credentials.join(name), digits.repeat(32))?;
        fs::set_permissions(credentials.join(name), fs::Permissions::from_mode(0o400))?;
    }
    let config = root.join("config.toml");
    let text = format!(
        "listen = \"127.0.0.1:0\"\npublic_origin = \"http://localhost\"\nclient_ip = \"peer\"\nlog_level = \"info\"\n\
         database_url = \"{}\"\nconversation_prefix = \"WS\"\n",
        database.to_url_lossy()
    );
    fs::write(&config, text)?;
    Ok(config)
}

/// Lance `app`, attend sa fin (60 s au plus) ; rend « réussi » et son journal.
fn finish(root: &Path, args: &[&str], config: &Path) -> TestResult<(bool, String)> {
    let journal = root.join("journal");
    let out = fs::File::create(&journal)?;
    let mut app = App(Command::new(env!("CARGO_BIN_EXE_app"))
        .args(args)
        .arg(config)
        .env("CREDENTIALS_DIRECTORY", root.join("credentials"))
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()?);
    let began = Instant::now();
    loop {
        let status = app.0.try_wait()?;
        let written = fs::read_to_string(&journal)?;
        if let Some(status) = status {
            return Ok((status.success(), written));
        }
        assert!(began.elapsed() < Duration::from_secs(60), "le programme tourne toujours : {written}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Un rôle de trop grand pouvoir (ici le superutilisateur) arrête le service au démarrage, avant toute page servie.
#[test]
fn ac_p0_t9b_service_refuses_to_start_as_superuser() -> TestResult {
    let root = std::env::temp_dir().join(format!("waqf-role-{}", std::process::id()));
    let config = prepare(&root, &server()?)?;
    let (success, written) = finish(&root, &[], &config)?;
    assert!(!success && written.contains("démarrage refusé"), "{written}");
    assert!(!written.contains("serveur démarré"), "{written}");
    fs::remove_dir_all(root)?;
    Ok(())
}

/// `app migrate` livre une base neuve sans avertir, puis nomme la migration jouée après une plus récente.
#[tokio::test]
async fn ac_p0_t9b_migrate_command_names_late_migration() -> TestResult {
    let root = std::env::temp_dir().join(format!("waqf-migrate-{}", std::process::id()));
    let config = prepare(&root, &server()?.database(BASE))?;
    let mut admin = PgConnection::connect_with(&server()?).await?;
    sqlx::raw_sql("DROP DATABASE IF EXISTS ws_app_migrate WITH (FORCE)").execute(&mut admin).await?;
    sqlx::raw_sql(
        "CREATE DATABASE ws_app_migrate OWNER migrator TEMPLATE template0 ENCODING 'UTF8' LOCALE 'C.UTF-8'
           LOCALE_PROVIDER builtin BUILTIN_LOCALE 'PG_UNICODE_FAST'",
    )
    .execute(&mut admin)
    .await?;
    let late = "migrations jouées après de plus récentes";

    let (success, written) = finish(&root, &["migrate", "--bootstrap", "postgres"], &config)?;
    assert!(success, "{written}");
    let (success, written) = finish(&root, &["migrate"], &config)?;
    assert!(success && !written.contains(late), "base neuve : {written}");

    let mut base = PgConnection::connect_with(&server()?.database(BASE)).await?;
    sqlx::raw_sql("DROP INDEX reply_files_message; DELETE FROM _sqlx_migrations WHERE version = 68")
        .execute(&mut base)
        .await?;
    let (success, written) = finish(&root, &["migrate"], &config)?;
    assert!(success && written.contains(late) && written.contains("[68]"), "{written}");
    let index: bool =
        sqlx::query_scalar("SELECT to_regclass('reply_files_message') IS NOT NULL").fetch_one(&mut base).await?;
    assert!(index, "la migration en retard est appliquée");

    base.close().await?;
    sqlx::raw_sql("DROP DATABASE ws_app_migrate WITH (FORCE)").execute(&mut admin).await?;
    fs::remove_dir_all(root)?;
    Ok(())
}

/// Un export complet entre dans la base neuve d'un autre serveur par la commande, puis le propriétaire retrouve son
/// accès par `agent-reset` : les clés d'accès ne voyagent pas (P2-T13c).
#[tokio::test]
async fn ac_p2_t13_import_command_fills_a_new_server() -> TestResult {
    let root = std::env::temp_dir().join(format!("waqf-app-import-{}", std::process::id()));
    let (from, _from_db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&from).await?;
    let (to, to_db) = testkit::db::fresh().await?;
    sqlx::query("ALTER TABLE _sqlx_migrations OWNER TO migrator").execute(&to).await?;
    let config = prepare(&root, &server()?.database(to_db.name().as_str()).username("app_rw"))?;
    let blobs = root.join("blobs");
    for dir in [&root, &blobs] {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(&config, format!("{}blob_dir = \"{}\"\n", fs::read_to_string(&config)?, blobs.display()))?;
    let owner = testkit::active_principal(AgentId::parse(testkit::erasure::ADMIN)?, Role::Owner)?;
    let (dir, now) = (root.join("export"), Timestamp::from_unix_micros(1_796_205_600_000_000)?);
    let stored = store::blobs::FsBlobStore::open(&blobs)?;
    store::full_export::export(
        &mut *from.acquire().await?,
        &stored,
        &can_export_everything(&owner)?,
        &dir,
        (None, store::full_export::Guard { stop: &std::sync::atomic::AtomicBool::new(false), free: |_| Ok(u64::MAX) }),
        now,
    )
    .await?;

    let source = dir.to_str().ok_or("chemin")?;
    let (done, journal) = finish(&root, &["import-all", "--from", source], &config)?;
    assert!(done && journal.contains("import terminé"), "{journal}");
    let contacts: i64 = sqlx::query_scalar("SELECT count(*) FROM contacts").fetch_one(&to).await?;
    assert_eq!(contacts, 2);
    let (again, journal) = finish(&root, &["import-all", "--from", source], &config)?;
    assert!(!again && journal.contains("la base n'est pas vide"), "{journal}");
    let (reset, journal) = finish(&root, &["agent-reset", "--email", "admin@example.org"], &config)?;
    assert!(reset && journal.contains("http://localhost/"), "{journal}");
    fs::remove_dir_all(&root)?;
    Ok(())
}

/// Les articles d'un ancien outil entrent par la commande, au nom d'un compte ; le rapport sort seul sur la sortie
/// standard, et la commande échoue s'il reste un refus (P4-T3a). Jeu inventé.
#[tokio::test]
async fn ac_p4_t3_articles_import_command() -> TestResult {
    let root = std::env::temp_dir().join(format!("waqf-app-articles-{}", std::process::id()));
    let (pool, db) = testkit::db::fresh().await?;
    let config = prepare(&root, &server()?.database(db.name().as_str()).username("app_rw"))?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'admin')")
        .execute(&pool)
        .await?;
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kb/tests/fixtures/articles-import");
    let from = |dir: &Path| dir.to_str().map(str::to_owned).ok_or("chemin");
    let run = |email: &str, dir: &str| finish(&root, &["articles-import", "--email", email, "--from", dir], &config);

    let (done, journal) = run("b@example.org", &from(&sample)?)?;
    assert!(!done && journal.contains("aucun compte actif avec cette adresse"), "{journal}");
    let (done, journal) = run("a@example.org", &from(&root)?)?;
    assert!(!done && journal.contains("articles.json absent ou illisible"), "{journal}");
    let (done, journal) = run("a@example.org", &from(&sample)?)?;
    assert!(done && journal.contains("\n8 repris, 0 déjà là, 0 refusé(s)\n"), "{journal}");
    let images: i64 = sqlx::query_scalar("SELECT count(*) FROM article_images").fetch_one(&pool).await?;
    assert_eq!(images, 2);

    // Un lien à la place d'une image n'est jamais suivi.
    let dir = root.join("lien");
    fs::create_dir_all(dir.join("images"))?;
    std::os::unix::fs::symlink(sample.join("images/reglages.png"), dir.join("images/a.png"))?;
    let text = r#"{"lang": "fr", "slug": "lien", "title": "T", "body": "![a](images/a.png)"}"#;
    let article = format!(r#"{{"id": "9", "collection": "ecrans", "origin": "fr", "texts": [{text}]}}"#);
    fs::write(dir.join("articles.json"), format!(r#"{{"format": 1, "collections": [], "articles": [{article}]}}"#))?;
    let (done, journal) = run("a@example.org", &from(&dir)?)?;
    assert!(!done && journal.contains("image « a.png » absente ou illisible"), "{journal}");
    fs::remove_dir_all(&root)?;
    Ok(())
}

/// Les réponses types d'un ancien outil entrent par la même méthode, à relire (P4-T3c). Jeu inventé.
#[tokio::test]
async fn ac_p4_t3_responses_import_command() -> TestResult {
    let root = std::env::temp_dir().join(format!("waqf-app-reponses-{}", std::process::id()));
    let (pool, db) = testkit::db::fresh().await?;
    let config = prepare(&root, &server()?.database(db.name().as_str()).username("app_rw"))?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'admin')")
        .execute(&pool)
        .await?;
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kb/tests/fixtures/articles-import");
    let from = |dir: &Path| dir.to_str().map(str::to_owned).ok_or("chemin");
    let run = |dir: &str| finish(&root, &["responses-import", "--email", "a@example.org", "--from", dir], &config);
    let (done, journal) = run(&from(&root)?)?;
    assert!(!done && journal.contains("responses.json absent ou illisible"), "{journal}");
    let (done, journal) = run(&from(&sample)?)?;
    assert!(done && journal.contains("2 repris, 0 déjà là, 0 refusé(s)\n"), "{journal}");
    let waiting: i64 = sqlx::query_scalar("SELECT count(*) FROM responses WHERE to_review").fetch_one(&pool).await?;
    assert_eq!(waiting, 2);
    fs::write(root.join("responses.json"), r#"{"format": 1, "responses": [{}]}"#)?;
    let (done, journal) = run(&from(&root)?)?;
    assert!(!done && journal.contains("0 repris, 0 déjà là, 1 refusé(s)"), "{journal}");
    // Arrêt sans aucun refus à montrer : un échec quand même.
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&pool).await?;
    let (done, journal) = run(&from(&sample)?)?;
    assert!(
        !done && journal.contains("import arrêté") && journal.contains("0 repris, 0 déjà là, 0 refusé"),
        "{journal}"
    );
    fs::remove_dir_all(&root)?;
    Ok(())
}
