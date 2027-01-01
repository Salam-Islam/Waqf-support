//! Essais de l'IA (P6-T7, F-AI-SANDBOX, migration 0201) : un administrateur tape une question inventée (`ask`), la tâche des
//! brouillons y répond (`claim`, `finish`), sa page lit le dernier (`latest`). Rien ne touche une demande, un message, l'outbox
//! ni un compteur du bot ; le journal d'audit dit qu'un essai a eu lieu, sans la question (AC-AI-1).

use std::fmt;

use domain::ai_run::{Proposal, Reason, SandboxQuestion, Usage};
use domain::audit::AuditActor;
use domain::authz::CanChangeSettings;
use domain::{AiSandboxId, Locale, Timestamp, limits};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool};

use crate::ai_runs::{Cited, Plan, parts, source};
use crate::bot::BotStoreError;
use crate::bot_live::record;
use crate::conversation::RepoError;

/// Demande un essai. Faux : le précédent de cette personne n'est pas fini.
pub async fn ask(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    question: &SandboxQuestion,
    lang: &Locale,
    now: Timestamp,
) -> Result<bool, BotStoreError> {
    let mut tx = conn.begin().await?;
    let queued = sqlx::query(
        "INSERT INTO ai_sandbox (requested_by, requested_at, lang, question)
         VALUES ($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond', $3, $4)
         ON CONFLICT (requested_by) WHERE finished_at IS NULL DO NOTHING",
    )
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .bind(lang.as_str())
    .bind(question.as_str())
    .execute(&mut *tx)
    .await?;
    if queued.rows_affected() == 0 {
        return Ok(false);
    }
    record(&mut tx, AuditActor::Agent(cap.agent()), "settings.ai_tried", Vec::new()).await?;
    tx.commit().await?;
    Ok(true)
}

/// Un essai à faire.
#[derive(Debug)]
pub struct Job {
    pub id: AiSandboxId,
    pub lang: Locale,
    pub question: SandboxQuestion,
}

/// Prend le plus ancien essai en attente.
pub async fn claim(conn: &mut PgConnection, plan: Plan<'_>, now: Timestamp) -> Result<Option<Job>, RepoError> {
    let row: Option<(String, String, String)> = sqlx::query_as(
        "UPDATE ai_sandbox SET started_at = 'epoch'::timestamptz + $1 * interval '1 microsecond', model = $2, rules_version = $3,
                               calls = $4, input_used = $5, output_used = $6
         WHERE id = (SELECT id FROM ai_sandbox WHERE started_at IS NULL ORDER BY requested_at, id LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING id::text, lang, question",
    )
    .bind(now.as_unix_micros())
    .bind(plan.model)
    .bind(i64::from(plan.rules_version))
    .bind(i64::from(plan.worst.calls))
    .bind(i64::from(plan.worst.input_tokens))
    .bind(i64::from(plan.worst.output_tokens))
    .fetch_optional(conn)
    .await?;
    let Some((id, lang, question)) = row else { return Ok(None) };
    Ok(Some(Job {
        id: AiSandboxId::parse(&id).map_err(|_| RepoError::Corrupt)?,
        lang: Locale::parse(&lang).map_err(|_| RepoError::Corrupt)?,
        question: SandboxQuestion::parse(&question).map_err(|_| RepoError::Corrupt)?,
    }))
}

/// Une fiche que le modèle a lue, et si la réponse la cite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub card: Cited,
    pub cited: bool,
}

/// Ce qu'un essai a donné, et par où il est passé. `Debug` ne montre aucun texte.
#[derive(Clone, PartialEq, Eq)]
pub struct Tried {
    pub outcome: Result<(Proposal, String), Reason>,
    /// Numéro de la vérification qui a refusé la réponse (V1 à V14, AI §4).
    pub failed_check: Option<u8>,
    /// La question telle que le modèle la lit, une fois préparée : il peut ne pas avoir été appelé (aucune fiche).
    pub masked: Option<String>,
    pub question_cut: bool,
    /// Le texte exact parti vers le service extérieur (P6-T12b) ; absent : rien n'est parti.
    pub sent: Option<String>,
    /// La réponse du modèle, quand elle est refusée.
    pub raw: Option<String>,
    pub cards: Vec<Card>,
}

impl Tried {
    /// Un essai qui n'a rien laissé, sauf sa raison.
    #[must_use]
    pub fn without(reason: Reason) -> Self {
        Self {
            outcome: Err(reason),
            failed_check: None,
            masked: None,
            question_cut: false,
            sent: None,
            raw: None,
            cards: Vec::new(),
        }
    }
}

impl fmt::Debug for Tried {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let outcome = self.outcome.as_ref().map(|(proposal, _)| proposal);
        write!(f, "Tried({outcome:?}, vérification {:?}, {} fiches)", self.failed_check, self.cards.len())
    }
}

/// Note l'issue d'un essai. Faux : il n'est plus en cours.
pub async fn finish(
    conn: &mut PgConnection,
    id: AiSandboxId,
    tried: &Tried,
    used: Usage,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let written = tried.outcome.as_ref().ok();
    let done = sqlx::query(
        "UPDATE ai_sandbox SET finished_at = greatest('epoch'::timestamptz + $2 * interval '1 microsecond', started_at),
           proposal = $3, body = $4, reason = $5, failed_check = $6, masked = $7, question_cut = $8, raw = $9, cards = $10,
           calls = $11, input_used = $12, output_used = $13, sent = $14
         WHERE id = $1::uuid AND started_at IS NOT NULL AND finished_at IS NULL",
    )
    .bind(id.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(written.map(|(proposal, _)| proposal.as_str()))
    .bind(written.map(|(_, body)| body))
    .bind(tried.outcome.as_ref().err().map(|reason| reason.as_str()))
    .bind(tried.failed_check.map(i16::from))
    .bind(&tried.masked)
    .bind(tried.question_cut)
    .bind(&tried.raw)
    .bind(Value::Array(tried.cards.iter().map(written_card).collect()))
    .bind(i64::from(used.calls))
    .bind(i64::from(used.input_tokens))
    .bind(i64::from(used.output_tokens))
    .bind(&tried.sent)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

fn written_card(card: &Card) -> Value {
    let (kind, id, version, section) = parts(card.card.source);
    json!({ "kind": kind, "id": id, "version": version, "section": section, "title": card.card.title, "cited": card.cited })
}

fn read_card(value: &Value) -> Option<Card> {
    let text = |name| value.get(name).and_then(Value::as_str);
    let number = |name| value.get(name).and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
    let source = source(text("kind")?, text("id")?, number("version"), number("section"))?;
    let card = Cited { source, title: text("title")?.to_owned() };
    Some(Card { card, cited: value.get("cited")?.as_bool()? })
}

/// Au démarrage de la tâche : un essai commencé et pas fini n'a plus personne pour le finir. Sa dépense au pire reste comptée.
pub async fn interrupt(conn: &mut PgConnection, now: Timestamp) -> Result<u64, RepoError> {
    let cut = sqlx::query(
        "UPDATE ai_sandbox SET reason = 'interrupted',
                               finished_at = greatest('epoch'::timestamptz + $1 * interval '1 microsecond', started_at)
         WHERE started_at IS NOT NULL AND finished_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(cut.rows_affected())
}

/// Où en est un essai.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Waiting,
    Running,
    Done(Tried),
}

/// Le dernier essai d'une personne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    pub lang: Locale,
    pub question: SandboxQuestion,
    pub state: State,
    pub used: Usage,
}

/// Le dernier essai de cette personne ; ceux des autres ne se voient pas.
pub async fn latest(conn: &mut PgConnection, cap: &CanChangeSettings) -> Result<Option<Latest>, RepoError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        lang: String,
        question: String,
        started: bool,
        finished: bool,
        proposal: Option<String>,
        reason: Option<String>,
        failed_check: Option<i16>,
        masked: Option<String>,
        question_cut: bool,
        body: Option<String>,
        sent: Option<String>,
        raw: Option<String>,
        cards: Value,
        calls: i32,
        input_used: i64,
        output_used: i64,
    }
    let row: Option<Row> = sqlx::query_as(
        "SELECT lang, question, started_at IS NOT NULL AS started, finished_at IS NOT NULL AS finished, proposal, reason, failed_check,
                masked, question_cut, body, sent, raw, cards, calls, input_used, output_used
         FROM ai_sandbox WHERE requested_by = $1::uuid ORDER BY requested_at DESC, id DESC LIMIT 1",
    )
    .bind(cap.agent().to_string())
    .fetch_optional(conn)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let whole = |sum: i64| u32::try_from(sum).map_err(|_| RepoError::Corrupt);
    let used = Usage {
        calls: whole(i64::from(row.calls))?,
        input_tokens: whole(row.input_used)?,
        output_tokens: whole(row.output_used)?,
    };
    let state = match (row.started, row.finished) {
        (false, _) => State::Waiting,
        (true, false) => State::Running,
        (true, true) => {
            let outcome = match (row.proposal.as_deref(), row.body, row.reason) {
                (Some("answer"), Some(body), None) => Ok((Proposal::Answer, body)),
                (Some("question"), Some(body), None) => Ok((Proposal::Question, body)),
                (None, None, Some(reason)) => Err(Reason::parse(&reason).ok_or(RepoError::Corrupt)?),
                _ => return Err(RepoError::Corrupt),
            };
            let cards = row.cards.as_array().ok_or(RepoError::Corrupt)?;
            State::Done(Tried {
                outcome,
                failed_check: row.failed_check.map(u8::try_from).transpose().map_err(|_| RepoError::Corrupt)?,
                masked: row.masked,
                question_cut: row.question_cut,
                sent: row.sent,
                raw: row.raw,
                cards: cards.iter().map(read_card).collect::<Option<_>>().ok_or(RepoError::Corrupt)?,
            })
        }
    };
    Ok(Some(Latest {
        lang: Locale::parse(&row.lang).map_err(|_| RepoError::Corrupt)?,
        question: SandboxQuestion::parse(&row.question).map_err(|_| RepoError::Corrupt)?,
        state,
        used,
    }))
}

/// Oublie les essais commencés, ou jamais commencés, depuis plus de `AI_SANDBOX_KEEP`, rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let keep = i64::try_from(limits::AI_SANDBOX_KEEP.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let deleted = sqlx::query(
        "DELETE FROM ai_sandbox WHERE id IN (
           SELECT id FROM ai_sandbox WHERE coalesce(started_at, requested_at) < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'
           LIMIT $3)",
    )
    .bind(now.as_unix_micros())
    .bind(keep)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
