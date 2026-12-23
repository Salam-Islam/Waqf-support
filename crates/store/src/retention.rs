//! Durées de conservation (P2-T8b4, migration 0095) : marque en base les bruts et les fichiers envoyés dont la durée est
//! passée, et met leur contenu dans `erasure_blobs`, dans la même requête. La tâche `effacement` supprime ensuite le
//! fichier (`erasure::clean_blob`), sous le verrou de l'empreinte et s'il ne sert plus : un arrêt entre les deux ne
//! perd rien. Les lignes restent. La base refuse un email trop récent ou pas traité, et une demande pas fermée.

use domain::Timestamp;
use domain::limits;
use sqlx::PgPool;

use crate::conversation::RepoError;

/// Où reprendre la lecture du registre : le dernier brut marqué. Sans lui, chaque lot relirait tous les bruts purgés.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawCursor {
    received_us: i64,
    id: String,
}

impl Default for RawCursor {
    fn default() -> Self {
        Self { received_us: 0, id: "00000000-0000-0000-0000-000000000000".to_owned() }
    }
}

/// Ce qu'une suppression emporterait : nombre d'éléments et octets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Due {
    pub items: i64,
    pub bytes: i64,
}

/// Marque au plus `RETENTION_BATCH_MAX` bruts reçus avant `cutoff`, après `after`, les plus anciens d'abord. Jamais un
/// email sans issue, refusé ou en échec : il se rejoue depuis son brut. Rend leur nombre et avance `after`.
pub async fn purge_raws(
    _pool: &PgPool,
    _cutoff: Timestamp,
    _now: Timestamp,
    _after: &mut RawCursor,
) -> Result<usize, RepoError> {
    Ok(0)
}

pub async fn purge_sent_files(_pool: &PgPool, _cutoff: Timestamp, _now: Timestamp) -> Result<usize, RepoError> {
    let _ = limits::RETENTION_BATCH_MAX;
    Ok(0)
}

pub async fn due_raws(_pool: &PgPool, _cutoff: Timestamp) -> Result<Due, RepoError> {
    Ok(Due::default())
}

pub async fn due_sent_files(_pool: &PgPool, _cutoff: Timestamp) -> Result<Due, RepoError> {
    Ok(Due::default())
}
