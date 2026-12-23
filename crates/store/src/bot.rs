//! Stockage du bot (P5-T3a, BOT §5) : changements en attente (une ligne, plan au format du fichier d'échange sans
//! réponses), gestes depuis la version en ligne, pointeur. Chaque geste est décidé par `domain::bot::Draft::decide`,
//! puis écrit avec son code et sa cible dans la même transaction ; un geste rejoué (même identifiant) n'a pas de second
//! effet ; une révision périmée est refusée sans rien écraser. Chaque geste exige `CanEditBot` (D10) ; la clé d'accès
//! s'ajoute aux gestes qui en demandent une en P5-T3c. Le plan relu passe toujours par le domaine.

use domain::authz::CanEditBot;
use domain::bot::{BotError, Draft, Edit, Outline};
use domain::{AgentId, BotOpId, Timestamp, limits};
use kb::bot_format::{self, FORMAT, FormatError};
use sqlx::{Connection, PgConnection};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum BotStoreError {
    #[error("aucun changement en attente")]
    NoDraft,
    #[error("des changements en attente ou une version existent déjà")]
    Started,
    /// La révision lue n'est plus la dernière : rien n'est écrasé.
    #[error("révision périmée")]
    Conflict,
    #[error("geste refusé : {0}")]
    Edit(BotError),
    /// Plan, ou fichier des textes d'une version, au-delà de `BOT_FILE_MAX_BYTES` ; ou trop de langues servies.
    #[error("bot trop gros")]
    TooLarge,
    /// `BOT_DRAFT_OPS_MAX` gestes depuis la version en ligne : il faut mettre en ligne ou repartir de la version.
    #[error("trop de gestes en attente")]
    TooManyGestures,
    /// Le contenu relu n'est plus prêt à la mise en ligne.
    #[error("bot pas prêt")]
    NotReady,
    /// Le contenu a changé depuis la relecture (empreinte différente) : il faut relire.
    #[error("contenu changé depuis la relecture")]
    Changed,
    /// `BOT_PUBLISH_PER_DAY_MAX` mises en ligne, ou `BOT_ROLLBACK_PER_DAY_MAX` retours, par ce compte sur les
    /// dernières 24 heures écoulées.
    #[error("quota de mises en ligne ou de retours atteint")]
    Quota,
    /// Aucune version : rien à relancer, et la première version vient d'une commande du serveur.
    #[error("aucune version du bot")]
    NoVersion,
    #[error("la première version existe déjà")]
    HasVersion,
    #[error("il faut au moins deux administrateurs actifs pour relancer le bot")]
    TooFewAdmins,
    /// Arrêt pour « compte peut-être volé » : le droit D12 donné à un agent ne suffit pas (G11).
    #[error("après un arrêt pour compte à risque, seul un administrateur relance le bot")]
    AdminOnly,
    /// Retour à une autre version que la précédente : accord d'une deuxième personne (V1), pas encore possible (P5-T3c).
    #[error("seule la version précédente se remet sans accord")]
    NeedsApproval,
    /// La version à remettre cite un lien sorti de la liste du jour.
    #[error("un lien n'est plus autorisé")]
    LinkRefused,
    /// Des écarts marqués par un retour arrière attendent d'être confirmés ou annulés un par un.
    #[error("changements écartés par un retour arrière à confirmer ou annuler")]
    Discarded,
    /// La chaîne d'audit, le pointeur ou le brouillon ont été changés par d'autres à chaque essai
    /// (`BOT_VERSION_WRITE_TRIES_MAX`) : à refaire.
    #[error("journal d'audit occupé")]
    Busy,
    /// Une valeur lue en base ne passe pas le domaine.
    #[error("bot illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for BotStoreError {
    fn from(error: sqlx::Error) -> Self {
        if matches!(error, sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) {
            return Self::Corrupt;
        }
        // Lecture répétable : une ligne changée par une autre transaction depuis l'instantané (40001). Ce n'est pas forcément
        // le brouillon (un arrêt du bot suffit) : l'appelant rejoue tout, et c'est la révision relue qui dit un conflit.
        if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("40001") {
            return Self::Busy;
        }
        Self::Database { code: error.as_database_error().and_then(|e| e.code()).map(|code| code.into_owned()) }
    }
}

/// Le pointeur : version désignée et indicateur d'arrêt. État initial : arrêté, sans version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Live {
    Stopped { version: Option<u64> },
    Running { version: u64 },
}

pub async fn live(conn: &mut PgConnection) -> Result<Live, BotStoreError> {
    let (version, state): (Option<i64>, String) =
        sqlx::query_as("SELECT version, state FROM bot_live WHERE id = 1").fetch_one(&mut *conn).await?;
    let version = version.map(u64::try_from).transpose().map_err(|_| BotStoreError::Corrupt)?;
    match (state.as_str(), version) {
        ("stopped", version) => Ok(Live::Stopped { version }),
        ("running", Some(version)) => Ok(Live::Running { version }),
        _ => Err(BotStoreError::Corrupt),
    }
}

/// Les changements en attente, relus par le domaine ; `None` avant le premier import ou le départ du modèle.
pub async fn draft(conn: &mut PgConnection) -> Result<Option<Draft>, BotStoreError> {
    let row: Option<(i32, i64, i64, String)> =
        sqlx::query_as("SELECT format, revision, next_id, plan FROM bot_draft WHERE id = 1")
            .fetch_optional(&mut *conn)
            .await?;
    row.map(read).transpose()
}

/// Les changements en attente, verrouillés jusqu'à la fin de la transaction (mise en ligne).
pub(crate) async fn draft_locked(conn: &mut PgConnection) -> Result<Draft, BotStoreError> {
    let row: Option<(i32, i64, i64, String)> =
        sqlx::query_as("SELECT format, revision, next_id, plan FROM bot_draft WHERE id = 1 FOR UPDATE")
            .fetch_optional(&mut *conn)
            .await?;
    row.map(read).transpose()?.ok_or(BotStoreError::NoDraft)
}

fn read((format, revision, next_id, plan): (i32, i64, i64, String)) -> Result<Draft, BotStoreError> {
    if u32::try_from(format).ok() != Some(FORMAT) {
        return Err(BotStoreError::Corrupt);
    }
    let outline = bot_format::read_plan(plan.as_bytes()).map_err(|_| BotStoreError::Corrupt)?;
    let next_id = u32::try_from(next_id).map_err(|_| BotStoreError::Corrupt)?;
    let outline = Outline::from_lines(outline.lines(), next_id).map_err(|_| BotStoreError::Corrupt)?;
    Ok(Draft::new(outline, u64::try_from(revision).map_err(|_| BotStoreError::Corrupt)?))
}

/// Le plan au format du stockage, refusé au-delà de `BOT_FILE_MAX_BYTES`.
fn plan_json(outline: &Outline) -> Result<String, BotStoreError> {
    let bytes = bot_format::write_plan(outline).map_err(|e| match e {
        FormatError::TooLarge => BotStoreError::TooLarge,
        _ => BotStoreError::Corrupt,
    })?;
    String::from_utf8(bytes).map_err(|_| BotStoreError::Corrupt)
}

/// Le geste `op` déjà écrit à l'identique (sorte, cible, auteur) : l'état actuel est rendu, sans second effet. Le même
/// identifiant pour un autre geste est un conflit. Un départ rejoué après la mise en ligne (gestes vidés, P5-T3b) rend
/// `Started`.
async fn replayed(
    conn: &mut PgConnection,
    op: BotOpId,
    step: (&str, Option<i64>, AgentId),
) -> Result<bool, BotStoreError> {
    let found: Option<(String, Option<i64>, String)> =
        sqlx::query_as("SELECT gesture, target, author_id::text FROM bot_draft_ops WHERE op_id = $1::uuid")
            .bind(op.as_uuid().to_string())
            .fetch_optional(&mut *conn)
            .await?;
    let Some((gesture, target, author)) = found else { return Ok(false) };
    let author = AgentId::parse(&author).map_err(|_| BotStoreError::Corrupt)?;
    if (gesture.as_str(), target, author) == step { Ok(true) } else { Err(BotStoreError::Conflict) }
}

/// Premiers changements en attente (départ du modèle, ou import en P5-T3d) : refusé s'il en existe déjà, ou une version.
pub async fn start(
    conn: &mut PgConnection,
    editor: &CanEditBot,
    op: BotOpId,
    outline: &Outline,
    now: Timestamp,
) -> Result<Draft, BotStoreError> {
    let plan = plan_json(outline)?;
    let mut tx = conn.begin().await?;
    // Le pointeur sert de verrou : deux départs simultanés passent l'un après l'autre.
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *tx).await?;
    if replayed(&mut tx, op, ("start", None, editor.agent())).await? {
        return draft(&mut tx).await?.ok_or(BotStoreError::NoDraft);
    }
    let taken: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_draft) OR EXISTS (SELECT 1 FROM bot_versions)")
            .fetch_one(&mut *tx)
            .await?;
    if taken {
        return Err(BotStoreError::Started);
    }
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, plan, updated_by, updated_at)
         VALUES (1, $1, 0, $2, $3, $4::uuid,
                 to_timestamp(0) + ($5 / 1000000) * interval '1 second' + ($5 % 1000000) * interval '1 microsecond')",
    )
    .bind(i32::try_from(FORMAT).map_err(|_| BotStoreError::Corrupt)?)
    .bind(i64::from(outline.next_id()))
    .bind(&plan)
    .bind(editor.agent().as_uuid().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let step = Step { author: editor.agent(), op, revision: 0, code: "start", target: None, previous: None, now };
    record(&mut tx, step).await?;
    tx.commit().await?;
    Ok(Draft::new(outline.clone(), 0))
}

/// Applique un geste aux changements en attente lus à la révision `expected`.
pub async fn apply(
    conn: &mut PgConnection,
    editor: &CanEditBot,
    op: BotOpId,
    expected: u64,
    edit: Edit,
    now: Timestamp,
) -> Result<Draft, BotStoreError> {
    let mut tx = conn.begin().await?;
    let row: Option<(i32, i64, i64, String)> =
        sqlx::query_as("SELECT format, revision, next_id, plan FROM bot_draft WHERE id = 1 FOR UPDATE")
            .fetch_optional(&mut *tx)
            .await?;
    let before = row.map(read).transpose()?.ok_or(BotStoreError::NoDraft)?;
    let (code, target) = (edit.code(), edit.target().map(|t| i64::from(t.get())));
    if replayed(&mut tx, op, (code, target, editor.agent())).await? {
        return Ok(before);
    }
    if before.revision() != expected {
        return Err(BotStoreError::Conflict);
    }
    let after = before.decide(edit).map_err(BotStoreError::Edit)?;
    let previous = plan_json(before.outline())?;
    let revision = i64::try_from(after.revision()).map_err(|_| BotStoreError::Edit(BotError::Exhausted))?;
    sqlx::query(
        "UPDATE bot_draft SET revision = $1, next_id = $2, plan = $3, updated_by = $4::uuid,
                updated_at = to_timestamp(0) + ($5 / 1000000) * interval '1 second' + ($5 % 1000000) * interval '1 microsecond'
         WHERE id = 1",
    )
    .bind(revision)
    .bind(i64::from(after.outline().next_id()))
    .bind(plan_json(after.outline())?)
    .bind(editor.agent().as_uuid().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let step = Step { author: editor.agent(), op, revision, code, target, previous: Some(previous), now };
    record(&mut tx, step).await?;
    tx.commit().await?;
    Ok(after)
}

/// Une ligne de `bot_draft_ops` : code et cible, jamais de texte.
struct Step {
    author: AgentId,
    op: BotOpId,
    revision: i64,
    code: &'static str,
    target: Option<i64>,
    previous: Option<String>,
    now: Timestamp,
}

/// Écrit un geste, puis n'y garde le plan d'avant que pour les `BOT_UNDO_MAX` derniers.
async fn record(conn: &mut PgConnection, step: Step) -> Result<(), BotStoreError> {
    let Step { author, op, revision, code, target, previous, now } = step;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft_ops").fetch_one(&mut *conn).await?;
    if usize::try_from(count).map_err(|_| BotStoreError::Corrupt)? >= limits::BOT_DRAFT_OPS_MAX {
        return Err(BotStoreError::TooManyGestures);
    }
    sqlx::query(
        "INSERT INTO bot_draft_ops (op_id, revision, gesture, target, author_id, created_at, previous)
         VALUES ($1::uuid, $2, $3, $4, $5::uuid,
                 to_timestamp(0) + ($6 / 1000000) * interval '1 second' + ($6 % 1000000) * interval '1 microsecond', $7)",
    )
    .bind(op.as_uuid().to_string())
    .bind(revision)
    .bind(code)
    .bind(target)
    .bind(author.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(previous)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE bot_draft_ops SET previous = NULL
         WHERE previous IS NOT NULL AND id <= (SELECT id FROM bot_draft_ops ORDER BY id DESC OFFSET $1 LIMIT 1)",
    )
    .bind(i64::try_from(limits::BOT_UNDO_MAX).map_err(|_| BotStoreError::Corrupt)?)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Tous les auteurs d'un geste depuis la version en ligne, dans l'ordre de leur premier geste.
pub async fn authors(conn: &mut PgConnection) -> Result<Vec<AgentId>, BotStoreError> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT author_id::text FROM bot_draft_ops GROUP BY author_id ORDER BY min(id)")
            .fetch_all(&mut *conn)
            .await?;
    ids.iter().map(|id| AgentId::parse(id).map_err(|_| BotStoreError::Corrupt)).collect()
}
