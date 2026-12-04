//! Outils partagés des tests de schéma.

use sqlx::postgres::{PgConnection, PgQueryResult};

pub const INSUFFICIENT_PRIVILEGE: &str = "42501";
pub const CHECK_VIOLATION: &str = "23514";

/// Code SQLSTATE d'une requête refusée par la base, `None` si elle a réussi ; toute autre erreur remonte.
pub fn sqlstate(result: Result<PgQueryResult, sqlx::Error>) -> Result<Option<String>, sqlx::Error> {
    match result {
        Ok(_) => Ok(None),
        Err(sqlx::Error::Database(e)) => Ok(e.code().map(|c| c.into_owned())),
        Err(e) => Err(e),
    }
}

/// Exécute `sql` sous le rôle `role` et renvoie le SQLSTATE éventuel.
pub async fn as_role(conn: &mut PgConnection, role: &str, sql: &'static str) -> Result<Option<String>, sqlx::Error> {
    // Équivaut à `SET ROLE`, avec un paramètre lié plutôt qu'un nom interpolé.
    sqlx::query("SELECT set_config('role', $1, false)").bind(role).execute(&mut *conn).await?;
    let state = sqlstate(sqlx::query(sql).execute(&mut *conn).await)?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(state)
}
