//! Réponse groupée d'un bulletin clos (P4-T4c, SPEC F-BULLETIN-3) : les demandes liées qui l'attendent encore, et ce que
//! `reply::queue_bulletin_reply` revérifie sous le verrou de chaque demande. Une demande, une réponse, un email : jamais
//! deux personnes dans un même message.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::CanBulkReply;
use domain::rights::Right;
use domain::{BulletinId, Timestamp, limits};
use sqlx::PgConnection;

use crate::articles::{ArticlesError, still_allowed};
use crate::conversation::RepoError;

/// Une demande liée à qui la réponse du bulletin peut partir.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Linked {
    pub number: i64,
    pub version: i64,
    pub language: Option<String>,
    pub subject: String,
    pub contact: String,
    /// L'adresse à laquelle la réponse partirait (`recipient::primary`).
    pub email: String,
    /// La même personne a une autre demande plus haut dans la liste, ou a déjà reçu la réponse de ce bulletin.
    pub twin: bool,
    /// Une réponse à cette demande est déjà en file.
    pub busy: bool,
}

#[derive(Debug, Clone)]
pub struct Waiting {
    /// Au plus `BULLETIN_REPLY_BATCH_MAX`, les plus anciennes d'abord.
    pub rows: Vec<Linked>,
    /// Toutes celles qui attendent, montrées ou non.
    pub total: i64,
    /// Liées, sans réponse, et qui ne peuvent rien recevoir : fermées, indésirables, sans adresse, boîte qui n'envoie pas.
    pub left_out: i64,
}

pub async fn waiting(conn: &mut PgConnection, bulletin: BulletinId) -> Result<Waiting, RepoError> {
    let id = bulletin.as_uuid().to_string();
    let rows = sqlx::query_as(
        "SELECT c.number, c.version, c.language, c.subject, coalesce(btrim(k.display_name), '') AS contact, w.email,
                row_number() OVER (PARTITION BY w.contact_id ORDER BY c.number) > 1
                  OR EXISTS (SELECT 1 FROM bulletin_answered a
                             WHERE a.bulletin_id = $1::uuid AND a.contact_id = w.contact_id) AS twin,
                EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = c.id AND m.kind = 'public_reply'
                          AND m.delivery = 'queued') AS busy
         FROM bulletin_waiting w JOIN conversations c ON c.id = w.id JOIN contacts k ON k.id = w.contact_id
         WHERE w.bulletin_id = $1::uuid AND w.ready ORDER BY c.number LIMIT $2",
    )
    .bind(&id)
    .bind(i64::try_from(limits::BULLETIN_REPLY_BATCH_MAX).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(&mut *conn)
    .await?;
    let (total, left_out) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE ready), count(*) FILTER (WHERE NOT ready) FROM bulletin_waiting
         WHERE bulletin_id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(conn)
    .await?;
    Ok(Waiting { rows, total, left_out })
}

/// Bulletins clos dont des demandes attendent la réponse, le dernier clos d'abord.
pub async fn to_answer(conn: &mut PgConnection) -> Result<Vec<BulletinId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT b.id::text FROM bulletins b
         WHERE b.status = 'resolved' AND EXISTS (SELECT 1 FROM bulletin_waiting w WHERE w.bulletin_id = b.id AND w.ready)
         ORDER BY b.resolved_at DESC, b.id DESC LIMIT $1",
    )
    .bind(limits::BULLETINS_LISTED_MAX)
    .fetch_all(conn)
    .await?;
    ids.iter().map(|id| BulletinId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// Sous le verrou de la demande et de sa boîte : l'auteur a encore le droit D24, le bulletin est clos (un état final), la
/// demande lui est liée, peut recevoir sa réponse et ne l'a pas déjà.
pub(crate) async fn check(
    tx: &mut PgConnection,
    cap: &CanBulkReply,
    bulletin: BulletinId,
    conversation: &str,
    now: Timestamp,
) -> Result<(), RepoError> {
    still_allowed(tx, cap.agent(), Right::BulkReply, now).await.map_err(|error| match error {
        ArticlesError::Denied => RepoError::BulkReplyDenied,
        ArticlesError::Busy => RepoError::Database { sqlstate: Some("55P03".to_owned()) },
        ArticlesError::Database { code } => RepoError::Database { sqlstate: code },
        _ => RepoError::Corrupt,
    })?;
    let ready: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM bulletin_waiting w JOIN bulletins b ON b.id = w.bulletin_id
                        WHERE w.id = $1::uuid AND b.id = $2::uuid AND b.status = 'resolved' AND w.ready)",
    )
    .bind(conversation)
    .bind(bulletin.as_uuid().to_string())
    .fetch_one(tx)
    .await?;
    if ready { Ok(()) } else { Err(RepoError::NotAwaitingBulletin) }
}

/// Une ligne d'audit par réponse, dans sa transaction : qui, et quel bulletin ; jamais le texte ni l'adresse.
pub(crate) fn audit_entry(cap: &CanBulkReply, bulletin: BulletinId) -> Result<AuditEntry, RepoError> {
    Ok(AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("bulletin.replied").map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("bulletin", bulletin.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::default(),
    })
}
