//! Lecture du journal d'audit pour l'écran `/admin/audit` (P2-T24, droit D18), pool au rôle `app_ro`. Ni empreinte d'IP
//! ni empreinte de chaîne : elles ne sont pas lues. Les plus récentes d'abord, par curseur sur `seq` (sans OFFSET).

use domain::AgentId;
use domain::authz::CanReadAudit;
use domain::limits::{AUDIT_ACTORS_MAX, AUDIT_PAGE_MAX};
use sqlx::{PgPool, Row};

/// Une ligne du journal. `actor_name` et `target_name` : nom affiché quand il s'agit d'un agent connu.
#[derive(Debug)]
pub struct AuditRow {
    pub seq: i64,
    /// `AAAA-MM-JJ HH:MM`, en UTC.
    pub at: String,
    pub actor_kind: String,
    pub actor_id: Option<String>,
    pub actor_name: Option<String>,
    pub action: String,
    pub target: Option<String>,
    pub target_name: Option<String>,
    /// Objet JSON : identifiants, codes, nombres et empreintes de contenu (INV-11).
    pub details: String,
}

/// Ce qui est demandé. `areas` : premiers segments des actions voulues (vide : toutes).
#[derive(Debug, Default)]
pub struct AuditFilter<'a> {
    pub before: Option<i64>,
    pub actor: Option<AgentId>,
    pub areas: &'a [&'a str],
}

/// Au plus `AUDIT_PAGE_MAX` lignes, et le curseur de la page suivante s'il en reste.
pub async fn page(
    pool: &PgPool,
    _cap: &CanReadAudit,
    filter: &AuditFilter<'_>,
) -> Result<(Vec<AuditRow>, Option<i64>), sqlx::Error> {
    let found = sqlx::query(
        "SELECT l.seq, to_char(l.at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at, l.actor_kind,
                l.actor_id::text AS actor_id, a.display_name AS actor_name, l.action, l.target,
                t.display_name AS target_name, l.details::text AS details
         FROM audit.audit_log l
         LEFT JOIN agents a ON l.actor_kind = 'agent' AND a.id = l.actor_id
         LEFT JOIN agents t ON l.target = 'agent:' || t.id::text
         WHERE ($1::bigint IS NULL OR l.seq < $1) AND ($2::uuid IS NULL OR l.actor_id = $2::uuid)
           AND (cardinality($3::text[]) = 0 OR split_part(l.action, '.', 1) = ANY($3))
         ORDER BY l.seq DESC LIMIT $4",
    )
    .bind(filter.before)
    .bind(filter.actor.map(|id| id.to_string()))
    .bind(filter.areas)
    .bind(i64::from(AUDIT_PAGE_MAX) + 1)
    .fetch_all(pool)
    .await?;
    let mut rows = Vec::with_capacity(found.len());
    for row in found {
        rows.push(AuditRow {
            seq: row.try_get("seq")?,
            at: row.try_get("at")?,
            actor_kind: row.try_get("actor_kind")?,
            actor_id: row.try_get("actor_id")?,
            actor_name: row.try_get("actor_name")?,
            action: row.try_get("action")?,
            target: row.try_get("target")?,
            target_name: row.try_get("target_name")?,
            details: row.try_get("details")?,
        });
    }
    // Une ligne de trop lue : il y a une suite, à partir de la dernière montrée.
    let more = rows.len() > usize::from(AUDIT_PAGE_MAX);
    rows.truncate(usize::from(AUDIT_PAGE_MAX));
    let next = rows.last().filter(|_| more).map(|row| row.seq);
    Ok((rows, next))
}

/// Comptes proposés au filtre (identifiant, nom affiché), par nom.
pub async fn actors(pool: &PgPool, _cap: &CanReadAudit) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as("SELECT id::text, display_name FROM agents ORDER BY display_name, id LIMIT $1")
        .bind(i64::from(AUDIT_ACTORS_MAX))
        .fetch_all(pool)
        .await
}
