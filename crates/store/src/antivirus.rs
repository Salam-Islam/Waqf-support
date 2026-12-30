//! Avis de l'antivirus sur les pièces jointes (P1-T7c2, migration 0184) et original téléchargeable. Rôle `app_rw`.

use domain::ConversationNumber;
use domain::antivirus::Verdict;
use domain::authz::CanOpenAttachment;
use domain::limits;
use domain::ports::RawSha256;
use domain::timestamp::Timestamp;
use sqlx::{PgConnection, PgPool};

use crate::attachments::sha_of;
use crate::conversation::RepoError;

/// Un fichier reçu dont l'avis reste à demander.
#[derive(Debug, Clone)]
pub struct Unscanned {
    pub id: String,
    pub sha: RawSha256,
}

/// Les fichiers sans avis, encore gardés à `now` et d'un format admis, au plus `limit`. À tour de rôle entre les messages,
/// comme les images : un message chargé ne retarde pas les autres.
pub async fn unscanned(pool: &PgPool, now: Timestamp, limit: u16) -> Result<Vec<Unscanned>, RepoError> {
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT id::text, blob_sha256 FROM (
           SELECT id, blob_sha256, row_number() OVER (PARTITION BY message_id ORDER BY id) AS turn FROM attachments
           WHERE antivirus = 'pending' AND purged_at IS NULL AND scan <> 'rejected'
             AND expires_at > 'epoch'::timestamptz + $2 * interval '1 microsecond'
         ) AS waiting ORDER BY turn, id LIMIT $1",
    )
    .bind(i64::from(limit))
    .bind(now.as_unix_micros())
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(|(id, sha)| Ok(Unscanned { id, sha: sha_of(sha)? })).collect()
}

/// Range l'avis. Un avis déjà donné n'est jamais remplacé, sauf par « infecté », qui vaut pour toutes les pièces au même contenu :
/// un virus reconnu aujourd'hui ferme aussi l'exemplaire dit sain avant que sa signature existe.
pub async fn set_verdict(pool: &PgPool, id: &str, verdict: Verdict) -> Result<(), RepoError> {
    let verdict = match verdict {
        Verdict::Clean => "clean",
        Verdict::Infected => "infected",
    };
    sqlx::query(
        "UPDATE attachments SET antivirus = $2::antivirus_status
         WHERE (id = $1::uuid AND antivirus = 'pending')
            OR ($2 = 'infected' AND antivirus <> 'infected' AND blob_sha256 = (SELECT blob_sha256 FROM attachments WHERE id = $1::uuid))",
    )
    .bind(id)
    .bind(verdict)
    .execute(pool)
    .await?;
    Ok(())
}

/// Le fichier est peut-être en cause (analyse sans réponse, contenu absent ou abîmé) : un essai de plus, puis `error`.
pub async fn note_attempt(pool: &PgPool, id: &str) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE attachments SET antivirus_attempts = antivirus_attempts + 1,
                antivirus = CASE WHEN antivirus_attempts + 1 >= $2 THEN 'error'::antivirus_status ELSE antivirus END
         WHERE id = $1::uuid AND antivirus = 'pending'",
    )
    .bind(id)
    .bind(limits::ANTIVIRUS_MAX_ATTEMPTS)
    .execute(pool)
    .await?;
    Ok(())
}

/// Un original que l'antivirus a dit sain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginalFile {
    pub name: String,
    pub sha: RawSha256,
}

/// L'original de la pièce `id` de la demande `number`, s'il se télécharge : même règle que `domain::antivirus::original`.
/// Exige la capacité d'ouvrir une pièce jointe (D2).
pub async fn original_file(
    conn: &mut PgConnection,
    _cap: &CanOpenAttachment,
    number: ConversationNumber,
    id: &str,
    now: Timestamp,
) -> Result<Option<OriginalFile>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let row: Option<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT a.filename, a.blob_sha256 FROM attachments a
           JOIN messages m ON m.id = a.message_id JOIN conversations c ON c.id = m.conversation_id
         WHERE a.id = $1::uuid AND c.number = $2 AND a.antivirus = 'clean' AND a.scan NOT IN ('rejected', 'infected')
           AND a.purged_at IS NULL AND a.expires_at > 'epoch'::timestamptz + $3 * interval '1 microsecond'",
    )
    .bind(id)
    .bind(number)
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    row.map(|(name, sha)| Ok(OriginalFile { name, sha: sha_of(sha)? })).transpose()
}
