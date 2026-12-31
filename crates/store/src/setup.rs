//! Mise en place de la base en production (P0-T9b, ARCHITECTE §8, ADR 0013).
//!
//! - `bootstrap`, une seule fois, en superutilisateur : les migrations qui créent des rôles ou donnent des objets à
//!   `audit_owner`/`audit_writer` (`SUPERUSER_MIGRATIONS`) et celles qui les précèdent ; la table de suivi passe à `migrator`.
//! - `migrate`, à chaque livraison, en `migrator` : tout le reste ; refuse une migration qui exige le superutilisateur.
//! - `check_app_role` : l'application n'est ni superutilisateur, ni propriétaire d'un objet de la base, ni membre d'un
//!   autre rôle ;
//!   `app_pool_options` le vérifie à chaque nouvelle connexion du pool de l'application.
//!
//! Les deux premières vérifient d'abord la base : propriétaire `migrator`, collation intégrée `PG_UNICODE_FAST`.

use std::time::Duration;

use std::sync::LazyLock;

use domain::limits;
use sqlx::PgConnection;
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::PgPoolOptions;

/// Toutes les migrations, embarquées dans le binaire.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Les mêmes, quand la base est en avance sur ce binaire (retour à une version antérieure, P2-T22d) : les versions
/// appliquées qu'il ne connaît pas sont ignorées ; celles qu'il connaît restent vérifiées (somme de contrôle).
static MIGRATOR_BEHIND: LazyLock<Migrator> = LazyLock::new(|| {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.set_ignore_missing(true);
    migrator
});

/// Migrations qui exigent un superutilisateur : 0001 (rôles, extension), 0003 (rôle et objets `audit_owner`), 0041
/// (règle des détails d'audit, fonction d'`audit_owner`).
pub const SUPERUSER_MIGRATIONS: [i64; 3] = [1, 3, 41];

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("la base doit appartenir à migrator (CREATE DATABASE … OWNER migrator)")]
    DatabaseOwner,
    #[error("la base doit utiliser la collation intégrée PG_UNICODE_FAST (ADR 0013)")]
    Collation,
    #[error("l'amorçage se lance en superutilisateur (app migrate --bootstrap <rôle>)")]
    NotSuperuser,
    #[error("les migrations se lancent en tant que migrator")]
    NotMigrator,
    #[error("la migration {0} exige le superutilisateur : lancer d'abord app migrate --bootstrap <rôle>")]
    NeedsBootstrap(i64),
    #[error("table de suivi des migrations modifiée (déclencheur, règle, défaut…) : amorçage refusé")]
    LedgerTampered,
    #[error("rôle superutilisateur refusé pour l'application")]
    AppIsSuperuser,
    #[error("le rôle de l'application possède la base ou un de ses objets")]
    AppIsOwner,
    #[error(
        "le rôle de l'application est membre d'un autre rôle, ou peut créer des rôles, des bases, répliquer ou contourner RLS"
    )]
    AppIsPrivileged,
    /// Seul le SQLSTATE est gardé : le détail d'une erreur PostgreSQL peut contenir une donnée.
    #[error("erreur de base (SQLSTATE {0})")]
    Database(String),
    #[error("migration refusée : {0}")]
    Migration(String),
    #[error(
        "migration {0} appliquée mais inconnue de ce binaire, et plus ancienne que sa dernière : base d'une autre version, refusée"
    )]
    UnknownMigration(i64),
}

impl From<sqlx::Error> for SetupError {
    fn from(e: sqlx::Error) -> Self {
        crate::tally::note_error(&e);
        Self::Database(sqlstate(&e))
    }
}

impl From<MigrateError> for SetupError {
    fn from(e: MigrateError) -> Self {
        match e {
            MigrateError::Execute(err) => Self::Database(sqlstate(&err)),
            MigrateError::ExecuteMigration(err, version) => {
                Self::Migration(format!("{version} (SQLSTATE {})", sqlstate(&err)))
            }
            other => Self::Migration(other.to_string()),
        }
    }
}

fn sqlstate(e: &sqlx::Error) -> String {
    e.as_database_error().and_then(|d| d.code()).map_or_else(|| "inconnu".to_owned(), |c| c.into_owned())
}

/// Le rôle courant (après un éventuel `SET ROLE`) est-il superutilisateur ?
async fn is_superuser(conn: &mut PgConnection) -> Result<bool, SetupError> {
    let sql = "SELECT rolsuper FROM pg_roles WHERE rolname = current_user";
    Ok(sqlx::query_scalar(sql).fetch_one(&mut *conn).await?)
}

async fn check_database(conn: &mut PgConnection) -> Result<(), SetupError> {
    let (owner, provider, locale): (String, String, Option<String>) = sqlx::query_as(
        "SELECT pg_get_userbyid(datdba)::text, datlocprovider::text, datlocale
         FROM pg_database WHERE datname = current_database()",
    )
    .fetch_one(&mut *conn)
    .await?;
    if owner != "migrator" {
        return Err(SetupError::DatabaseOwner);
    }
    if provider != "b" || locale.as_deref() != Some("PG_UNICODE_FAST") {
        return Err(SetupError::Collation);
    }
    Ok(())
}

/// Versions déjà jouées (aucune si la table de suivi n'existe pas encore).
async fn applied(conn: &mut PgConnection) -> Result<Vec<i64>, SetupError> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL").fetch_one(&mut *conn).await?;
    if !exists {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_scalar("SELECT version FROM _sqlx_migrations").fetch_all(&mut *conn).await?)
}

/// Amorçage, en superutilisateur : chaque migration qui l'exige, et celles d'entre deux jouées en `migrator` comme à
/// une livraison (leurs objets lui appartiennent) ; `migrator` crée la table de suivi, qui est vérifiée avant chaque écriture du superutilisateur. Sur une base déjà livrée,
/// seule la migration en attente qui exige le superutilisateur est jouée ; aucune en attente : rien n'est fait, même si la base
/// est en avance sur ce binaire (retour arrière dans un cluster, où l'amorçage est relancé à chaque démarrage, P2-T53).
pub async fn bootstrap(conn: &mut PgConnection) -> Result<(), SetupError> {
    check_database(conn).await?;
    if !is_superuser(conn).await? {
        return Err(SetupError::NotSuperuser);
    }
    // Pas de schéma « $user » : `migrator`, propriétaire de la base, pourrait créer un schéma au nom du superutilisateur
    // et y placer une fausse table de suivi.
    sqlx::query("SET search_path = public").execute(&mut *conn).await?;
    let delivered: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL").fetch_one(&mut *conn).await?;
    if delivered {
        // Vérifiée avant d'être lue : une fausse table (vue) ferait exécuter son code par le superutilisateur.
        ledger_plain(conn).await?;
        let done = applied(conn).await?;
        if SUPERUSER_MIGRATIONS.iter().all(|v| done.contains(v)) {
            return Ok(());
        }
    }
    for version in SUPERUSER_MIGRATIONS {
        // Pour 0001, rien avant : `migrator` crée seulement la table de suivi.
        sqlx::query("SET ROLE migrator").execute(&mut *conn).await?;
        let ran = MIGRATOR.run_to(version - 1, &mut *conn).await;
        sqlx::query("RESET ROLE").execute(&mut *conn).await?;
        ran?;
        ledger_plain(conn).await?;
        MIGRATOR.run_to(version, &mut *conn).await?;
    }
    Ok(())
}

/// La table de suivi appartient à `migrator` : avant que le superutilisateur y écrive, elle ne doit porter aucun code
/// qu'il exécuterait (déclencheur, règle, politique, valeur par défaut, contrainte ou index à expression, type maison).
async fn ledger_plain(conn: &mut PgConnection) -> Result<(), SetupError> {
    let plain: bool = sqlx::query_scalar(
        "SELECT c.relkind = 'r' AND NOT c.relrowsecurity AND NOT c.relhasrules
            AND NOT EXISTS (SELECT 1 FROM pg_trigger t WHERE t.tgrelid = c.oid)
            AND NOT EXISTS (SELECT 1 FROM pg_policy p WHERE p.polrelid = c.oid)
            AND NOT EXISTS (SELECT 1 FROM pg_inherits h WHERE h.inhparent = c.oid OR h.inhrelid = c.oid)
            AND NOT EXISTS (SELECT 1 FROM pg_constraint k WHERE k.conrelid = c.oid AND k.contype NOT IN ('p', 'n'))
            AND NOT EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = c.oid
                              AND (i.indexprs IS NOT NULL OR i.indpred IS NOT NULL))
            AND NOT EXISTS (SELECT 1 FROM pg_attrdef d WHERE d.adrelid = c.oid
                              AND pg_get_expr(d.adbin, d.adrelid) <> 'now()')
            AND NOT EXISTS (SELECT 1 FROM pg_attribute a JOIN pg_type y ON y.oid = a.atttypid
                              WHERE a.attrelid = c.oid AND a.attnum > 0
                                AND (y.typnamespace <> 'pg_catalog'::regnamespace OR y.typtype <> 'b'))
         FROM pg_class c WHERE c.oid = 'public._sqlx_migrations'::regclass",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !plain {
        return Err(SetupError::LedgerTampered);
    }
    Ok(())
}

/// Versions appliquées inconnues de ce binaire (`known`) : aucune → `None` ; toutes plus récentes que sa dernière
/// migration → `Some(la plus récente)` (base livrée par une version plus récente, retour en arrière) ; une seule au
/// milieu → refus (trou, base d'une autre branche : ce n'est pas un retour en arrière).
pub fn ahead_of_binary(applied: &[i64], known: &[i64]) -> Result<Option<i64>, SetupError> {
    let last = known.iter().max().copied().unwrap_or(0);
    let unknown: Vec<i64> = applied.iter().copied().filter(|v| !known.contains(v)).collect();
    if let Some(v) = unknown.iter().copied().filter(|v| *v <= last).min() {
        return Err(SetupError::UnknownMigration(v));
    }
    Ok(unknown.iter().copied().max())
}

/// Migrations de `known` à jouer alors qu'une plus récente l'est déjà (deux branches fusionnées dans le désordre) : elles
/// s'appliquent à une base en service après la plus récente, à une base neuve avant elle.
pub fn late(applied: &[i64], known: &[i64]) -> Vec<i64> {
    let last = applied.iter().max().copied().unwrap_or(0);
    known.iter().copied().filter(|v| *v < last && !applied.contains(v)).collect()
}

/// Livraison, en `migrator` : toutes les migrations restantes. Sur une base en avance sur ce binaire (retour à une
/// version antérieure, P2-T22d), les migrations plus récentes sont acceptées et rien n'est joué de plus. Rend celles
/// jouées après une plus récente (`late`) : jamais un refus, qui bloquerait une base en service, mais à signaler.
pub async fn migrate(conn: &mut PgConnection) -> Result<Vec<i64>, SetupError> {
    let user: String = sqlx::query_scalar("SELECT current_user::text").fetch_one(&mut *conn).await?;
    if user != "migrator" || is_superuser(conn).await? {
        return Err(SetupError::NotMigrator);
    }
    check_database(conn).await?;
    let done = applied(conn).await?;
    if let Some(version) = SUPERUSER_MIGRATIONS.iter().find(|v| !done.contains(*v)) {
        return Err(SetupError::NeedsBootstrap(*version));
    }
    let known: Vec<i64> = MIGRATOR.iter().map(|m| m.version).collect();
    let migrator: &Migrator = match ahead_of_binary(&done, &known)? {
        None => &MIGRATOR,
        Some(_) => &MIGRATOR_BEHIND,
    };
    bound(conn, "lock_timeout", limits::DB_MIGRATE_LOCK_TIMEOUT).await?;
    migrator.run(&mut *conn).await?;
    Ok(late(&done, &known))
}

/// Au démarrage et à chaque `/readyz` : jamais superutilisateur, jamais propriétaire d'une base ni d'un objet de celle-ci
/// (table, fonction, type, schéma), jamais membre d'un autre rôle (il en aurait les droits), jamais porteur d'un attribut
/// qui dépasse la lecture et l'écriture des données.
pub async fn check_app_role(conn: &mut PgConnection) -> Result<(), SetupError> {
    if is_superuser(conn).await? {
        return Err(SetupError::AppIsSuperuser);
    }
    // `pg_shdepend` tient le propriétaire (`deptype` « o ») de tout objet ; `dbid` 0 : objets communs, dont les bases.
    let (owns, privileged): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM pg_shdepend d
                        WHERE d.refclassid = 'pg_authid'::regclass AND d.refobjid = r.oid AND d.deptype = 'o'
                          AND d.dbid IN (0, (SELECT oid FROM pg_database WHERE datname = current_database()))),
                r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls
                  OR EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.member = r.oid)
         FROM pg_roles r WHERE r.rolname = current_user",
    )
    .fetch_one(&mut *conn)
    .await?;
    if owns {
        return Err(SetupError::AppIsOwner);
    }
    if privileged {
        return Err(SetupError::AppIsPrivileged);
    }
    Ok(())
}

/// Bornes posées sur chaque connexion de l'application (audit du 9 déc. 2026, M9) : durée d'une requête, attente d'un
/// verrou, transaction laissée ouverte. Valeurs liées, jamais interpolées.
async fn bound_session(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    let bounds = [
        ("statement_timeout", limits::DB_STATEMENT_TIMEOUT),
        ("lock_timeout", limits::DB_LOCK_TIMEOUT),
        ("idle_in_transaction_session_timeout", limits::DB_IDLE_IN_TRANSACTION_TIMEOUT),
    ];
    for (setting, bound) in bounds {
        self::bound(conn, setting, bound).await?;
    }
    Ok(())
}

pub(crate) async fn bound(conn: &mut PgConnection, setting: &str, bound: Duration) -> Result<(), sqlx::Error> {
    let bound = format!("{}ms", bound.as_millis());
    sqlx::query("SELECT set_config($1, $2, false)").bind(setting).bind(bound).execute(conn).await?;
    Ok(())
}

fn pool_options(max_connections: u32) -> PgPoolOptions {
    PgPoolOptions::new().max_connections(max_connections).acquire_timeout(limits::DB_ACQUIRE_TIMEOUT).after_connect(
        |conn, _| {
            Box::pin(async move {
                check_app_role(conn).await.map_err(|e| sqlx::Error::Configuration(Box::new(e)))?;
                bound_session(conn).await
            })
        },
    )
}

/// Pool du web : toute nouvelle connexion passe `check_app_role`, sinon elle est fermée et jamais servie ; puis elle
/// reçoit ses bornes (`bound_session`). Aucune requête ne s'exécute donc avec un mauvais rôle ni sans délai, même si la
/// base n'était pas joignable au démarrage.
pub fn app_pool_options() -> PgPoolOptions {
    pool_options(limits::DB_MAX_CONNECTIONS)
}

/// Pool de lecture seule (rôle `app_ro`, seul à lire le journal d'audit ; aussi les chiffres de l'équipe) : mêmes contrôles, deux
/// connexions au plus par groupe.
pub fn read_only_pool_options() -> PgPoolOptions {
    pool_options(limits::DB_READ_ONLY_MAX_CONNECTIONS)
}

/// Pool des tâches de fond : mêmes contrôles, groupe de connexions à part.
pub fn jobs_pool_options() -> PgPoolOptions {
    pool_options(limits::DB_JOBS_MAX_CONNECTIONS)
}
