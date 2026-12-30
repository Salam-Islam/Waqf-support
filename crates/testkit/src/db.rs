//! Base de test modèle (P2-T2c) : les migrations de `crates/store/migrations` sont jouées une seule fois dans une base
//! modèle, puis chaque test reçoit une copie neuve (`CREATE DATABASE … TEMPLATE`), à lui seul, supprimée à la fin.
//! Avant, `#[sqlx::test]` créait chaque base vide et rejouait toutes les migrations (environ 0,3 s par test).
//!
//! Le nom du modèle porte l'empreinte des migrations (versions et sommes de contrôle de sqlx) : changer, ajouter ou retirer
//! une migration donne un nouveau modèle. Plusieurs processus de test (nextest lance un processus par test) le créent au
//! plus une fois : verrou consultatif PostgreSQL, construction sous un nom provisoire, renommage à la fin.
//!
//! Une copie ne reprend ni les réglages de base (`ALTER DATABASE … SET`, migration 0065) ni les droits sur la base
//! (`REVOKE TEMPORARY … FROM PUBLIC`, migration 0003) : ils sont relus dans le catalogue du modèle et rejoués sur chaque
//! copie. `ac_p2_t2c_copy_matches_database_migrated_from_scratch` vérifie que la copie égale une base migrée de zéro.
//!
//! Les noms de base, que `CREATE DATABASE` ne peut pas recevoir en paramètre, ne viennent jamais de l'extérieur : préfixe
//! fixe et chiffres hexadécimaux calculés par PostgreSQL, vérifiés par `DbName` avant d'être écrits entre guillemets.
//! Les autres instructions sont écrites par PostgreSQL lui-même (`format` avec `%I` et `%L`).

use std::str::FromStr;

use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool};

/// Les migrations de production, embarquées à la compilation (même dossier que les tests de `store`).
pub static MIGRATOR: Migrator = sqlx::migrate!("../store/migrations");

/// Clé du verrou consultatif qui sérialise la création du modèle et le nettoyage entre processus (« waqftpl » en ASCII).
pub const TEMPLATE_LOCK: i64 = 0x0077_6171_6674_706c;

/// Version du procédé de construction du modèle, comprise dans l'empreinte : à changer quand la construction change
/// (réglages, droits) pour que les modèles déjà construits ne servent plus.
const TEMPLATE_RECIPE_VERSION: &str = "1";

/// Âge (en secondes, depuis sa création) au-delà duquel une base de test sans session est réputée abandonnée par un
/// processus tué (Ctrl-C, délai de nextest, mémoire épuisée) : aucun test ne dure une heure.
pub const STALE_AFTER_SECS: i64 = 3600;

/// Code PostgreSQL `invalid_catalog_name` : « template database … does not exist » de `CREATE DATABASE … TEMPLATE`.
const TEMPLATE_MISSING: &str = "3D000";

/// Connexions au plus par base de test, comme `#[sqlx::test]`.
const TEST_POOL_MAX_CONNECTIONS: u32 = 5;

/// Nom de base sûr à écrire entre guillemets : minuscules ASCII, chiffres et `_`, 63 octets au plus (limite PostgreSQL).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbName(String);

impl DbName {
    /// Refuse tout autre caractère que `[a-z0-9_]`, un nom vide ou plus long que 63 octets.
    pub fn parse(raw: &str) -> Result<Self, sqlx::Error> {
        let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if raw.is_empty() || raw.len() > 63 || !raw.chars().all(allowed) {
            return Err(sqlx::Error::Configuration(format!("nom de base de test refusé : {raw:?}").into()));
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Base de test copiée du modèle. Supprimée (`DROP DATABASE … WITH (FORCE)`) quand cette valeur est libérée, même si
/// le test échoue : à garder en vie jusqu'à la fin du test (`let (pool, _db) = …`, jamais `let (pool, _) = …`).
#[must_use = "la base est supprimée dès que cette valeur est libérée"]
#[derive(Debug)]
pub struct TestDb {
    admin: PgConnectOptions,
    name: DbName,
}

impl TestDb {
    pub fn name(&self) -> &DbName {
        &self.name
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let admin = self.admin.clone();
        let name = self.name.clone();
        // `Drop` ne peut pas attendre une tâche asynchrone : la suppression tourne dans un fil et un runtime à elle, qui
        // ne dépendent pas du runtime du test (déjà en train de se terminer).
        let outcome = std::thread::spawn(move || -> Result<(), sqlx::Error> {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            runtime.block_on(async move {
                let mut conn = PgConnection::connect_with(&admin).await?;
                drop_database(&mut conn, &name).await?;
                conn.close().await
            })
        })
        .join()
        .unwrap_or(Err(sqlx::Error::WorkerCrashed));
        // Un échec de suppression ne fait pas échouer le test : la base reste, signalée, jusqu'à `just db-reset`.
        let _ = outcome.inspect_err(|e| {
            eprintln!("base de test {} non supprimée ({e}) : `just db-reset` la retire", self.name.as_str())
        });
    }
}

/// Comme [`shipped`], sous le tableau des droits le plus strict pour l'agent (P2-T39 : aucun droit réglable, l'administrateur
/// les a tous), comme `testkit::active_principal` : un test qui suppose un droit de plus à l'agent le dit en clair.
pub async fn fresh() -> Result<(PgPool, TestDb), sqlx::Error> {
    let (pool, db) = shipped().await?;
    sqlx::query("UPDATE role_rights SET agent_rights = '{}'").execute(&pool).await?;
    Ok((pool, db))
}

/// Nouvelle base de test migrée, à elle seule : son pool (5 connexions au plus) et sa garde de suppression.
pub async fn shipped() -> Result<(PgPool, TestDb), sqlx::Error> {
    let admin = admin_options()?;
    let mut conn = PgConnection::connect_with(&admin).await?;
    let current = template_name(&mut conn, &MIGRATOR).await?;
    clean_stale(&mut conn, &current).await?;
    let template = ensure_template(&mut conn, &MIGRATOR).await?;
    let name = copy_template_or_rebuild(&mut conn, &MIGRATOR, &template).await?;
    conn.close().await?;
    let db = TestDb { admin: admin.clone(), name };
    let pool = PgPoolOptions::new()
        .max_connections(TEST_POOL_MAX_CONNECTIONS)
        .connect_with(admin.database(db.name.as_str()))
        .await?;
    Ok((pool, db))
}

/// Connexion d'administration : `DATABASE_URL`, comme `#[sqlx::test]`.
pub fn admin_options() -> Result<PgConnectOptions, sqlx::Error> {
    let url = std::env::var("DATABASE_URL")
        .map_err(|_| sqlx::Error::Configuration("DATABASE_URL absent : base de test introuvable".into()))?;
    PgConnectOptions::from_str(&url)
}

/// Nom du modèle pour ces migrations : `waqf_tpl_` suivi de 32 chiffres hexadécimaux (empreinte MD5, calculée par
/// PostgreSQL, de la version du procédé, des versions et sommes de contrôle). Une migration changée, ajoutée ou retirée
/// change le nom.
pub async fn template_name(conn: &mut PgConnection, migrator: &Migrator) -> Result<DbName, sqlx::Error> {
    let mut fingerprint = format!("recette {TEMPLATE_RECIPE_VERSION};");
    for migration in migrator.iter() {
        fingerprint.push_str(&format!("{}:{}:", migration.version, migration.migration_type.label()));
        for byte in migration.checksum.iter() {
            fingerprint.push_str(&format!("{byte:02x}"));
        }
        fingerprint.push(';');
    }
    let raw: String =
        sqlx::query_scalar("SELECT 'waqf_tpl_' || md5($1)").bind(fingerprint).fetch_one(&mut *conn).await?;
    DbName::parse(&raw)
}

/// Crée le modèle s'il n'existe pas encore, sous verrou : construit sous `<modèle>_build` puis renommé, il n'existe sous
/// son nom final que complet. Une construction interrompue (processus tué) est reprise de zéro au prochain appel.
pub async fn ensure_template(conn: &mut PgConnection, migrator: &Migrator) -> Result<DbName, sqlx::Error> {
    let template = template_name(conn, migrator).await?;
    sqlx::query("SELECT pg_advisory_lock($1)").bind(TEMPLATE_LOCK).execute(&mut *conn).await?;
    let built = build_template_if_missing(conn, migrator, &template).await;
    // Libéré aussi en cas d'échec ; la fermeture de la connexion le libérerait de toute façon. L'erreur de construction,
    // la plus utile, passe avant celle de la libération.
    let unlocked = sqlx::query("SELECT pg_advisory_unlock($1)").bind(TEMPLATE_LOCK).execute(&mut *conn).await;
    built?;
    unlocked?;
    Ok(template)
}

/// Retire les bases abandonnées (`stale_databases`) sous le verrou exclusif, pris sans attendre : s'il est tenu (une
/// construction, un autre nettoyage ou une copie en cours), le nettoyage est sauté et le test n'attend pas ; un prochain
/// test le fera. Rend `true` si le nettoyage a eu lieu.
pub async fn clean_stale(conn: &mut PgConnection, current: &DbName) -> Result<bool, sqlx::Error> {
    let locked: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_lock($1)").bind(TEMPLATE_LOCK).fetch_one(&mut *conn).await?;
    if !locked {
        return Ok(false);
    }
    let cleaned = drop_stale(conn, current).await;
    let unlocked = sqlx::query("SELECT pg_advisory_unlock($1)").bind(TEMPLATE_LOCK).execute(&mut *conn).await;
    cleaned?;
    unlocked?;
    Ok(true)
}

async fn drop_stale(conn: &mut PgConnection, current: &DbName) -> Result<(), sqlx::Error> {
    for stale in stale_databases(conn, current, STALE_AFTER_SECS).await? {
        // Une base retrouvée en usage entre-temps reste : son échec ne fait pas échouer le test.
        let _ = drop_unused_database(conn, &stale)
            .await
            .inspect_err(|e| eprintln!("base abandonnée {} non supprimée : {e}", stale.as_str()));
    }
    Ok(())
}

/// Bases laissées par un processus de test tué, sans session connectée : copies `waqf_test_*` et modèles `waqf_tpl_*`
/// d'une autre empreinte que `current`, créés depuis plus de `older_than_secs` secondes (date du fichier `PG_VERSION`
/// écrit à la création de la base, lue par `pg_stat_file` : `DATABASE_URL` doit donc être un superutilisateur) ;
/// constructions `*_build` quel que soit leur âge (une construction ne se fait que sous le verrou). Aucune autre base,
/// `waqf` comprise. Le verrou consultatif ne vaut que dans une même base : tous les processus de test se connectent à
/// celle de `DATABASE_URL`.
pub async fn stale_databases(
    conn: &mut PgConnection,
    current: &DbName,
    older_than_secs: i64,
) -> Result<Vec<DbName>, sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT d.datname::text FROM pg_database d
          WHERE d.datname <> $1
            AND NOT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.datid = d.oid)
            AND (d.datname ~ '^waqf_tpl_[0-9a-f]{32}_build$'
                 OR ((d.datname ~ '^waqf_test_[0-9a-f]{32}$' OR d.datname ~ '^waqf_tpl_[0-9a-f]{32}$')
                     AND (pg_stat_file(format('base/%s/PG_VERSION', d.oid), true)).modification
                         < now() - make_interval(secs => $2)))
          ORDER BY d.datname",
    )
    .bind(current.as_str())
    .bind(older_than_secs as f64)
    .fetch_all(&mut *conn)
    .await?;
    names.iter().map(|name| DbName::parse(name)).collect()
}

/// Supprime une base sans fermer de session : échoue si quelqu'un y est connecté (contrairement à la garde `TestDb`).
pub async fn drop_unused_database(conn: &mut PgConnection, name: &DbName) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(format!("DROP DATABASE IF EXISTS \"{}\"", name.as_str()))).execute(&mut *conn).await?;
    Ok(())
}

async fn build_template_if_missing(
    conn: &mut PgConnection,
    migrator: &Migrator,
    template: &DbName,
) -> Result<(), sqlx::Error> {
    if database_exists(conn, template).await? {
        return Ok(());
    }
    let build = DbName::parse(&format!("{}_build", template.as_str()))?;
    drop_database(conn, &build).await?;
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE \"{}\"", build.as_str()))).execute(&mut *conn).await?;
    let mut build_conn = PgConnection::connect_with(&admin_options()?.database(build.as_str())).await?;
    migrator.run(&mut build_conn).await?;
    build_conn.close().await?;
    // Plus aucune connexion n'est admise sur le modèle : une connexion oubliée ferait échouer chaque copie.
    sqlx::raw_sql(AssertSqlSafe(format!("ALTER DATABASE \"{}\" WITH ALLOW_CONNECTIONS false", build.as_str())))
        .execute(&mut *conn)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(format!("ALTER DATABASE \"{}\" RENAME TO \"{}\"", build.as_str(), template.as_str())))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Copie du modèle ; s'il n'existe plus (`3D000`, retiré par le nettoyage d'un processus d'une autre empreinte entre
/// sa construction et sa copie), le reconstruit sous le verrou et réessaie une seule fois.
pub async fn copy_template_or_rebuild(
    conn: &mut PgConnection,
    migrator: &Migrator,
    template: &DbName,
) -> Result<DbName, sqlx::Error> {
    match copy_template(conn, template).await {
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some(TEMPLATE_MISSING) => {
            let rebuilt = ensure_template(conn, migrator).await?;
            copy_template(conn, &rebuilt).await
        }
        copied => copied,
    }
}

/// Copie neuve du modèle, au nom unique (`waqf_test_` et 32 chiffres hexadécimaux aléatoires), avec les réglages et les
/// droits de base du modèle rejoués. Sous le verrou partagé : ni nettoyage ni construction (verrou exclusif) ne peut
/// retirer le modèle entre la copie et la lecture de ses réglages.
pub async fn copy_template(conn: &mut PgConnection, template: &DbName) -> Result<DbName, sqlx::Error> {
    let raw: String = sqlx::query_scalar("SELECT 'waqf_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&mut *conn)
        .await?;
    let name = DbName::parse(&raw)?;
    sqlx::query("SELECT pg_advisory_lock_shared($1)").bind(TEMPLATE_LOCK).execute(&mut *conn).await?;
    let copied = create_copy(conn, template, &name).await;
    let unlocked = sqlx::query("SELECT pg_advisory_unlock_shared($1)").bind(TEMPLATE_LOCK).execute(&mut *conn).await;
    copied?;
    unlocked?;
    Ok(name)
}

async fn create_copy(conn: &mut PgConnection, template: &DbName, name: &DbName) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE \"{}\" TEMPLATE \"{}\"", name.as_str(), template.as_str())))
        .execute(&mut *conn)
        .await?;
    if let Err(e) = replay_database_level(conn, template, name).await {
        // Une copie sans les réglages ni les droits du modèle ne doit jamais servir.
        drop_database(conn, name).await?;
        return Err(e);
    }
    Ok(())
}

/// Rejoue sur `copy` les réglages et les droits de base de `template` ; erreur si le modèle n'existe plus (sa lecture
/// ne rendrait alors aucune ligne, sans erreur).
pub async fn replay_database_level(
    conn: &mut PgConnection,
    template: &DbName,
    copy: &DbName,
) -> Result<(), sqlx::Error> {
    if !database_exists(conn, template).await? {
        return Err(sqlx::Error::Configuration(
            format!("modèle {} disparu avant la lecture de ses réglages", template.as_str()).into(),
        ));
    }
    for statement in database_level_statements(conn, template, copy).await? {
        sqlx::raw_sql(AssertSqlSafe(statement)).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Instructions qui donnent à `copy` les réglages (`pg_db_role_setting`) et les droits (`datacl`) de `template`,
/// écrites par PostgreSQL (`%I`, `%L`). Droits : tout est retiré à PUBLIC et au propriétaire, puis chaque droit du
/// modèle est redonné ; rien n'est fait si le modèle a les droits par défaut (`datacl` nul).
async fn database_level_statements(
    conn: &mut PgConnection,
    template: &DbName,
    copy: &DbName,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH t AS (SELECT oid, datdba, datacl FROM pg_database WHERE datname = $1),
         settings AS (
           SELECT s.setrole, split_part(c, '=', 1) AS name, substr(c, strpos(c, '=') + 1) AS value
           FROM pg_db_role_setting s, t, unnest(s.setconfig) AS c WHERE s.setdatabase = t.oid
         ),
         grants AS (SELECT a.* FROM t, aclexplode(t.datacl) AS a)
         SELECT stmt FROM (
           SELECT 1 AS step, CASE WHEN setrole = 0
               THEN format('ALTER DATABASE %I SET %I TO %L', $2, name, value)
               ELSE format('ALTER ROLE %I IN DATABASE %I SET %I TO %L', pg_get_userbyid(setrole), $2, name, value)
             END AS stmt FROM settings
           UNION ALL
           SELECT 2, format('REVOKE ALL ON DATABASE %I FROM PUBLIC, %I', $2, pg_get_userbyid(datdba))
             FROM t WHERE datacl IS NOT NULL
           UNION ALL
           SELECT 3, format('GRANT %s ON DATABASE %I TO %s%s', privilege_type, $2,
               CASE WHEN grantee = 0 THEN 'PUBLIC' ELSE quote_ident(pg_get_userbyid(grantee)) END,
               CASE WHEN is_grantable THEN ' WITH GRANT OPTION' ELSE '' END)
             FROM grants
         ) AS s ORDER BY step, stmt",
    )
    .bind(template.as_str())
    .bind(copy.as_str())
    .fetch_all(&mut *conn)
    .await
}

async fn database_exists(conn: &mut PgConnection, name: &DbName) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
        .bind(name.as_str())
        .fetch_one(&mut *conn)
        .await
}

async fn drop_database(conn: &mut PgConnection, name: &DbName) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", name.as_str())))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Attend que `count` connexions de la base de `pool` attendent un verrou (5 s au plus, sinon une erreur). Un test qui
/// annonce « B attend A » le montre ainsi par la base ; une simple pause serait aussi vraie sur une machine lente, sans
/// aucun verrou (audit du 22 déc. 2026, T8). Chaque test a sa base : les verrous des voisins ne comptent pas.
pub async fn wait_for_locks(pool: &PgPool, count: i64) -> Result<(), sqlx::Error> {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting >= count {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(sqlx::Error::Protocol(format!("{count} connexions devaient attendre un verrou")))
}
