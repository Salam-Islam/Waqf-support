use domain::Timestamp;
use sqlx::PgPool;

use crate::conversation::RepoError;

pub async fn purge(_pool: &PgPool, _now: Timestamp) -> Result<u64, RepoError> {
    Ok(0)
}
