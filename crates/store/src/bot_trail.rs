//! Parcours du bot joint à une demande du formulaire (P5-T4c2, F-BOT-4, BOT §9) : jugé à la création, relu pour l'agent. La base
//! garde la version et le dernier bloc, jamais un texte.

use domain::bot::graph::trail::{Trail, way};
use domain::bot::graph::walk::Origin;
use domain::bot::{Label, Texts};
use domain::{Timestamp, limits};
use kb::bot_format;
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Le numéro de la version suivie, si le bot est en marche, si c'est sa version ou une version remplacée depuis moins de
/// `BOT_TRAIL_KEPT`, et si un visiteur a pu y écrire depuis ce bloc. `None` : forgé ou périmé, la demande s'en passe.
pub(crate) async fn followed(pool: &PgPool, trail: &Trail, now: Timestamp) -> Result<Option<i64>, RepoError> {
    let since = now.checked_sub(limits::BOT_TRAIL_KEPT).map_err(|_| RepoError::Corrupt)?;
    // Une version est remplacée quand la suivante est créée : retour arrière compris, les numéros se suivent.
    let found: Option<(i64, String)> = sqlx::query_as(
        "SELECT v.number, v.texts FROM bot_versions v LEFT JOIN bot_versions n ON n.number = v.number + 1
         WHERE EXISTS (SELECT 1 FROM bot_live WHERE id = 1 AND state = 'running') AND v.redacted_at IS NULL AND substr(v.record_digest, 1, 8) = $1
           AND (n.number IS NULL OR n.created_at > 'epoch'::timestamptz + $2::bigint * interval '1 microsecond')
         ORDER BY v.number DESC LIMIT 1",
    )
    .bind(trail.version.as_bytes())
    .bind(since.as_unix_micros())
    .fetch_optional(pool)
    .await?;
    let Some((number, texts)) = found else { return Ok(None) };
    Ok(choices(texts, trail.origin).await.map(|_| number))
}

/// Boutons choisis par le visiteur, dans l'ordre et dans chaque langue servie, et d'où il est venu écrire. `None` : version
/// caviardée depuis, ou illisible.
pub async fn read(
    conn: &mut PgConnection,
    version: i64,
    from: &str,
) -> Result<Option<(Vec<Texts<Label>>, Origin)>, RepoError> {
    let texts: Option<String> =
        sqlx::query_scalar("SELECT texts FROM bot_versions WHERE number = $1 AND redacted_at IS NULL")
            .bind(version)
            .fetch_optional(conn)
            .await?;
    let Some((texts, origin)) = texts.zip(Origin::parse(from)) else { return Ok(None) };
    Ok(choices(texts, origin).await.map(|labels| (labels, origin)))
}

/// [`way`] dans le graphe d'une version (jusqu'à 4 Mio à lire), hors du fil des requêtes ; les liens des réponses ne servent pas.
async fn choices(texts: String, origin: Origin) -> Option<Vec<Texts<Label>>> {
    let read = move || {
        let (graph, ..) = bot_format::read_graph_for_compare(texts.as_bytes()).ok()?;
        way(&graph, origin).map(|labels| labels.into_iter().cloned().collect())
    };
    tokio::task::spawn_blocking(read).await.ok().flatten()
}
