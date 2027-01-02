//! Passages de l'IA (P6-T5b2, migration 0161) : un agent demande un brouillon (`ask`), la tâche de fond le prend (`claim`) et note
//! son issue (`finish`), la page d'une demande le lit (`latest`). Un passage à la fois par demande. Rien ici n'appelle un
//! modèle ni n'envoie quoi que ce soit : le texte est une proposition, montrée à qui peut répondre.
//!
//! La dépense d'un passage est notée au pire dès son départ : `spent` compte aussi un passage coupé par un arrêt.

use std::fmt;

use domain::ai_run::{Proposal, Reason, Usage, borrows};
use domain::article::ArticleVersion;
use domain::authz::CanReply;
use domain::inbox::utc_day;
use domain::source::SourceId;
use domain::{AiRunId, ArticleId, BulletinId, ConversationId, Locale, ResponseId, Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Issue d'une demande de brouillon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Queued,
    /// Un passage est déjà demandé ou en cours pour cette demande.
    Already,
    /// Trop de passages attendent (`AI_RUNS_OPEN_MAX`).
    Full,
    /// Aucun message reçu dans cette demande.
    NoMessage,
    /// Demande fermée ou classée en spam : personne n'y répond.
    Closed,
}

/// Demande un brouillon pour le dernier message reçu, dans la langue de la demande, sinon celle que l'équipe a réglée pour une
/// langue inconnue : la même règle qu'une réponse type et qu'un envoi (F-MACRO-3, AC-MAIL-OUT-4). La langue du seul message n'y
/// entre pas : `domain::language` ne la donne pas à la demande quand l'auteur n'est pas sûr. `NotFound` : demande inconnue ; `Erased` : contact effacé.
pub async fn ask(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    now: Timestamp,
) -> Result<Asked, RepoError> {
    let mut tx = pool.begin().await?;
    // La demande d'abord, comme un effacement : ce qui suit voit s'il vient de passer.
    let closed: Option<bool> =
        sqlx::query_scalar("SELECT status IN ('closed', 'spam') FROM conversations WHERE id = $1::uuid FOR KEY SHARE")
            .bind(conversation.to_string())
            .fetch_optional(&mut *tx)
            .await?;
    if closed.ok_or(RepoError::NotFound)? {
        return Ok(Asked::Closed);
    }
    let read: Option<(String, String)> = sqlx::query_as(
        "SELECT m.id::text, coalesce(c.language, t.responses_unknown_lang)
         FROM conversations c JOIN messages m ON m.conversation_id = c.id AND m.kind = 'inbound' CROSS JOIN team_settings t
         WHERE c.id = $1::uuid
           AND NOT EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id AND e.category = 'ack_bounce')
         ORDER BY m.created_at DESC, m.id DESC LIMIT 1",
    )
    .bind(conversation.to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((message, lang)) = read else { return Ok(Asked::NoMessage) };
    // Borne souple : deux demandes au même instant peuvent la dépasser d'une.
    let (open, mine): (i64, bool) = sqlx::query_as(
        "SELECT count(*), coalesce(bool_or(conversation_id = $1::uuid), false) FROM ai_runs WHERE finished_at IS NULL",
    )
    .bind(conversation.to_string())
    .fetch_one(&mut *tx)
    .await?;
    if !mine && open >= limits::AI_RUNS_OPEN_MAX {
        return Ok(Asked::Full);
    }
    let queued = sqlx::query(
        "INSERT INTO ai_runs (conversation_id, message_id, requested_by, requested_at, lang)
         VALUES ($1::uuid, $2::uuid, $3::uuid, 'epoch'::timestamptz + $4 * interval '1 microsecond', $5)
         ON CONFLICT (conversation_id) WHERE finished_at IS NULL DO NOTHING",
    )
    .bind(conversation.to_string())
    .bind(message)
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .bind(lang)
    .execute(&mut *tx)
    .await?;
    // Les collègues qui lisent la même demande voient qu'un brouillon se prépare.
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(conversation.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(if queued.rows_affected() == 1 { Asked::Queued } else { Asked::Already })
}

/// Un passage à faire. Pas de `Debug` dérivé : il porte le message et l'identité du contact, à masquer avant tout appel.
pub struct Job {
    pub id: AiRunId,
    pub lang: Locale,
    /// L'objet d'un email, si le message est celui qui a ouvert la demande : l'objet des suivants n'est pas gardé.
    pub subject: Option<String>,
    /// Le message reçu, sans la citation des précédents.
    pub message: String,
    /// Noms affichés de la personne qui écrit et de celle de la demande.
    pub names: Vec<String>,
    /// Leurs adresses.
    pub addresses: Vec<String>,
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Job({}, {} octets)", self.id.as_uuid(), self.message.len())
    }
}

/// Ce qu'un passage va utiliser, noté avec lui.
#[derive(Debug, Clone, Copy)]
pub struct Plan<'a> {
    pub model: &'a str,
    pub rules_version: u32,
    /// Dépense au pire, comptée jusqu'à l'issue.
    pub worst: Usage,
}

/// Prend le plus ancien passage en attente.
pub async fn claim(conn: &mut PgConnection, plan: Plan<'_>, now: Timestamp) -> Result<Option<Job>, RepoError> {
    let row: Option<(String, String, Option<String>, String, String)> = sqlx::query_as(
        "WITH taken AS (
           UPDATE ai_runs SET started_at = 'epoch'::timestamptz + $1 * interval '1 microsecond', model = $2, rules_version = $3,
                              calls = $4, input_used = $5, output_used = $6
           WHERE id = (SELECT id FROM ai_runs WHERE started_at IS NULL ORDER BY requested_at, id LIMIT 1 FOR UPDATE SKIP LOCKED)
           RETURNING id, lang, message_id)
         SELECT r.id::text, r.lang,
                CASE WHEN c.channel = 'email' AND NOT EXISTS (
                            SELECT 1 FROM messages b WHERE b.conversation_id = c.id AND b.kind = 'inbound'
                               AND (b.created_at, b.id) < (m.created_at, m.id))
                     THEN nullif(btrim(c.subject), '') END,
                coalesce(m.body_new_text, m.body_text), m.id::text
         FROM taken r JOIN messages m ON m.id = r.message_id JOIN conversations c ON c.id = m.conversation_id",
    )
    .bind(now.as_unix_micros())
    .bind(plan.model)
    .bind(i64::from(plan.rules_version))
    .bind(i64::from(plan.worst.calls))
    .bind(i64::from(plan.worst.input_tokens))
    .bind(i64::from(plan.worst.output_tokens))
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, lang, subject, message, place)) = row else { return Ok(None) };
    let (names, addresses) = known(conn, &place).await?;
    let id = AiRunId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let lang = Locale::parse(&lang).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(Job { id, lang, subject, message, names, addresses }))
}

/// Noms, puis adresses, de la personne qui écrit ce message et de celle de la demande : à masquer avant tout appel.
pub(crate) async fn known(conn: &mut PgConnection, message: &str) -> Result<(Vec<String>, Vec<String>), RepoError> {
    let known = sqlx::query_as(
        "SELECT -- Les noms des fiches rangées dans celle de la demande aussi (P1-T16b), et ceux d'avant une correction (P1-T16d) :
                -- ils peuvent signer le message.
                ARRAY(SELECT DISTINCT n.name FROM contacts p, unnest(p.former_names || p.display_name) AS n (name)
                       WHERE (p.id IN (m.author_contact_id, c.contact_id) OR p.merged_into = c.contact_id) AND n.name IS NOT NULL),
                ARRAY(SELECT e.email::text FROM contact_emails e WHERE e.contact_id IN (m.author_contact_id, c.contact_id)
                      UNION SELECT p.unverified_email::text FROM contacts p
                       WHERE p.id IN (m.author_contact_id, c.contact_id) AND p.unverified_email IS NOT NULL
                      UNION SELECT x.from_address::text FROM email_meta x WHERE x.message_id_pk = m.id AND x.from_address <> '')
         FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.id = $1::uuid",
    );
    Ok(known.bind(message).fetch_one(conn).await?)
}

/// Une fiche citée, avec son titre au moment du passage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cited {
    pub source: SourceId,
    pub title: String,
}

/// Un brouillon vérifié. Du texte à montrer échappé. `Debug` ne dit que sa taille.
#[derive(Clone, PartialEq, Eq)]
pub struct Written {
    pub proposal: Proposal,
    pub body: String,
    /// La fin du message n'a pas été lue par le modèle.
    pub question_cut: bool,
    pub sources: Vec<Cited>,
}

impl fmt::Debug for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Written({:?}, {} octets, {} fiches)", self.proposal, self.body.len(), self.sources.len())
    }
}

/// Note l'issue d'un passage et prévient les pages ouvertes. Faux : il n'est plus en cours (contact effacé, passage oublié).
pub async fn finish(
    conn: &mut PgConnection,
    id: AiRunId,
    outcome: Result<&Written, Reason>,
    used: Usage,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let mut tx = sqlx::Connection::begin(conn).await?;
    let (written, reason) = (outcome.ok(), outcome.err());
    let conversation: Option<String> = sqlx::query_scalar(
        "UPDATE ai_runs SET finished_at = greatest('epoch'::timestamptz + $2 * interval '1 microsecond', started_at),
                            proposal = $3, reason = $4, question_cut = $5,
                            calls = $6, input_used = $7, output_used = $8
         WHERE id = $1::uuid AND started_at IS NOT NULL AND finished_at IS NULL RETURNING conversation_id::text",
    )
    .bind(id.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(written.map(|w| w.proposal.as_str()))
    .bind(reason.map(Reason::as_str))
    .bind(written.is_some_and(|w| w.question_cut))
    .bind(i64::from(used.calls))
    .bind(i64::from(used.input_tokens))
    .bind(i64::from(used.output_tokens))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(conversation) = conversation else { return Ok(false) };
    if let Some(written) = written {
        sqlx::query("INSERT INTO ai_drafts (run_id, body) VALUES ($1::uuid, $2)")
            .bind(id.as_uuid().to_string())
            .bind(&written.body)
            .execute(&mut *tx)
            .await?;
    }
    for (place, cited) in (1_i32..).zip(written.map_or(&[][..], |w| &w.sources)) {
        let (kind, source, version, section) = parts(cited.source);
        sqlx::query(
            "INSERT INTO ai_run_sources (run_id, place, kind, source_id, version, section, title)
             VALUES ($1::uuid, $2, $3, $4::uuid, $5, $6, $7)",
        )
        .bind(id.as_uuid().to_string())
        .bind(place)
        .bind(kind)
        .bind(source)
        .bind(version)
        .bind(section)
        .bind(&cited.title)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(conversation).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

pub(crate) fn parts(source: SourceId) -> (&'static str, String, Option<i32>, Option<i32>) {
    match source {
        SourceId::Response(id) => ("response", id.as_uuid().to_string(), None, None),
        SourceId::Bulletin(id) => ("bulletin", id.as_uuid().to_string(), None, None),
        SourceId::Article { id, version, section } => {
            ("article", id.as_uuid().to_string(), Some(version.get()), section.map(i32::from))
        }
    }
}

pub(crate) fn source(kind: &str, id: &str, version: Option<i32>, section: Option<i32>) -> Option<SourceId> {
    Some(match kind {
        "response" => SourceId::Response(ResponseId::parse(id).ok()?),
        "bulletin" => SourceId::Bulletin(BulletinId::parse(id).ok()?),
        "article" => SourceId::Article {
            id: ArticleId::parse(id).ok()?,
            version: ArticleVersion::new(i64::from(version?)).ok()?,
            section: section.map(u16::try_from).transpose().ok()?,
        },
        _ => return None,
    })
}

/// Le passage est-il toujours voulu ? Non si l'IA vient d'être éteinte, ou la personne effacée.
pub async fn wanted(conn: &mut PgConnection, id: AiRunId) -> Result<bool, RepoError> {
    let wanted = sqlx::query_scalar(
        "SELECT ai_on AND NOT 'drafts:off' = ANY (ai_uses) AND EXISTS (SELECT 1 FROM ai_runs WHERE id = $1::uuid AND finished_at IS NULL) FROM service_settings",
    )
    .bind(id.as_uuid().to_string())
    .fetch_one(conn)
    .await?;
    Ok(wanted)
}

/// Le passage devait finir chez un service extérieur, et rien n'est parti : sa trace ne nomme plus que le modèle du serveur.
pub async fn stayed_here(
    conn: &mut PgConnection,
    id: AiRunId,
    model: &str,
    rules_version: u32,
) -> Result<(), RepoError> {
    sqlx::query("UPDATE ai_runs SET model = $2, rules_version = $3 WHERE id = $1::uuid AND finished_at IS NULL")
        .bind(id.as_uuid().to_string())
        .bind(model)
        .bind(i64::from(rules_version))
        .execute(conn)
        .await?;
    Ok(())
}

/// Un agent attend-il un brouillon, ou un autre texte (P6-T3), que personne ne prépare encore ?
pub async fn waiting(conn: &mut PgConnection) -> Result<bool, RepoError> {
    let waiting = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ai_runs WHERE started_at IS NULL)
             OR EXISTS (SELECT 1 FROM ai_texts WHERE started_at IS NULL)",
    );
    Ok(waiting.fetch_one(conn).await?)
}

/// Au démarrage de la tâche : un passage commencé et pas fini n'a plus personne pour le finir. Sa dépense au pire reste comptée.
pub async fn interrupt(conn: &mut PgConnection, now: Timestamp) -> Result<u64, RepoError> {
    let count: i64 = sqlx::query_scalar(
        "WITH cut AS (
           UPDATE ai_runs SET reason = 'interrupted',
                              finished_at = greatest('epoch'::timestamptz + $1 * interval '1 microsecond', started_at)
           WHERE started_at IS NOT NULL AND finished_at IS NULL RETURNING conversation_id)
         SELECT count(pg_notify('conv_changed', conversation_id::text)::text) FROM cut",
    )
    .bind(now.as_unix_micros())
    .fetch_one(conn)
    .await?;
    u64::try_from(count).map_err(|_| RepoError::Corrupt)
}

/// Dépense du jour UTC de `now`, d'après les passages, les autres textes (P6-T3), les étiquettes proposées (P6-T4), les essais (P6-T7) et les
/// phrases de « Demander » (P1-T25b) commencés ce jour-là : elle fait foi, l'application n'en garde pas
/// d'autre. Un contact effacé emporte la dépense de ses passages : le budget protège le serveur, l'effacement passe avant.
pub async fn spent(conn: &mut PgConnection, now: Timestamp) -> Result<Usage, RepoError> {
    let (calls, input, output): (i64, i64, i64) = sqlx::query_as(
        "SELECT coalesce(sum(calls), 0)::bigint, coalesce(sum(input_used), 0)::bigint, coalesce(sum(output_used), 0)::bigint
         FROM (SELECT started_at, calls, input_used, output_used FROM ai_runs
               UNION ALL SELECT started_at, calls, input_used, output_used FROM ai_texts
               UNION ALL SELECT started_at, calls, input_used, output_used FROM ai_tags
               UNION ALL SELECT started_at, calls, input_used, output_used FROM ai_sandbox
               UNION ALL SELECT started_at, calls, input_used, output_used FROM ai_orders) r
         WHERE started_at >= 'epoch'::timestamptz + $1 * interval '1 day'",
    )
    .bind(utc_day(now.as_unix_micros()))
    .fetch_one(conn)
    .await?;
    let whole = |sum: i64| u32::try_from(sum).unwrap_or(u32::MAX);
    Ok(Usage { calls: whole(calls), input_tokens: whole(input), output_tokens: whole(output) })
}

/// Où en est le dernier passage d'une demande.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Waiting,
    Running,
    Nothing(Reason),
    Written(Written),
}

/// Le dernier passage d'une demande, tel que la page le montre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    pub id: AiRunId,
    pub state: State,
    /// La personne a écrit de nouveau depuis : ce passage ne l'a pas lu.
    pub outdated: bool,
}

/// `None` : jamais demandé, texte oublié, ou l'équipe a répondu depuis.
pub async fn latest(
    conn: &mut PgConnection,
    _cap: &CanReply,
    conversation: ConversationId,
) -> Result<Option<Latest>, RepoError> {
    last(conn, conversation, false).await
}

/// Le dernier brouillon écrit, même si un autre est demandé depuis : la page le garde sous les yeux de qui le relit.
pub async fn last_written(
    conn: &mut PgConnection,
    _cap: &CanReply,
    conversation: ConversationId,
) -> Result<Option<Latest>, RepoError> {
    last(conn, conversation, true).await
}

async fn last(
    conn: &mut PgConnection,
    conversation: ConversationId,
    written: bool,
) -> Result<Option<Latest>, RepoError> {
    type Row = (String, bool, bool, Option<String>, Option<String>, Option<String>, bool, bool);
    let row: Option<Row> = sqlx::query_as(
        "SELECT r.id::text, r.started_at IS NOT NULL, r.finished_at IS NOT NULL, r.proposal, r.reason, d.body, r.question_cut,
                EXISTS (SELECT 1 FROM messages n WHERE n.conversation_id = r.conversation_id AND n.kind = 'inbound'
                          AND (n.created_at, n.id) > (m.created_at, m.id))
         FROM ai_runs r JOIN messages m ON m.id = r.message_id LEFT JOIN ai_drafts d ON d.run_id = r.id
         WHERE r.conversation_id = $1::uuid
           AND r.id = (SELECT id FROM ai_runs WHERE conversation_id = $1::uuid AND (NOT $2 OR proposal IS NOT NULL)
                       ORDER BY requested_at DESC, id DESC LIMIT 1)
           AND NOT EXISTS (SELECT 1 FROM messages p WHERE p.conversation_id = r.conversation_id AND p.kind = 'public_reply'
                             AND p.delivery IN ('queued', 'held', 'sent') AND (p.created_at, p.id) > (m.created_at, m.id))",
    )
    .bind(conversation.to_string())
    .bind(written)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, started, finished, proposal, reason, body, question_cut, outdated)) = row else { return Ok(None) };
    let state = match (started, finished, reason, body) {
        (false, ..) => State::Waiting,
        (true, false, ..) => State::Running,
        (true, true, Some(reason), _) => State::Nothing(Reason::parse(&reason).ok_or(RepoError::Corrupt)?),
        (true, true, None, None) => return Ok(None),
        (true, true, None, Some(body)) => {
            let proposal = if proposal.as_deref() == Some("answer") { Proposal::Answer } else { Proposal::Question };
            State::Written(Written { proposal, body, question_cut, sources: cited(conn, &id).await? })
        }
    };
    Ok(Some(Latest { id: AiRunId::parse(&id).map_err(|_| RepoError::Corrupt)?, state, outdated }))
}

/// Le brouillon dont vient ce texte (`domain::ai_run::borrows`), parmi les derniers de la demande : gardé avec la réponse envoyée.
pub(crate) async fn borrowed(
    conn: &mut PgConnection,
    conversation: &str,
    sent: &str,
) -> Result<Option<String>, RepoError> {
    let drafts: Vec<(String, String)> = sqlx::query_as(
        "SELECT r.id::text, d.body FROM ai_runs r JOIN ai_drafts d ON d.run_id = r.id
         WHERE r.conversation_id = $1::uuid ORDER BY r.requested_at DESC, r.id DESC LIMIT $2",
    )
    .bind(conversation)
    .bind(limits::AI_BORROWED_DRAFTS_MAX)
    .fetch_all(conn)
    .await?;
    Ok(drafts.into_iter().find(|(_, draft)| borrows(sent, draft)).map(|(id, _)| id))
}

async fn cited(conn: &mut PgConnection, run: &str) -> Result<Vec<Cited>, RepoError> {
    type Row = (String, String, Option<i32>, Option<i32>, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT kind, source_id::text, version, section, title FROM ai_run_sources WHERE run_id = $1::uuid ORDER BY place",
    )
    .bind(run)
    .fetch_all(conn)
    .await?;
    let one = |(kind, id, version, section, title): Row| {
        Ok(Cited { source: source(&kind, &id, version, section).ok_or(RepoError::Corrupt)?, title })
    };
    rows.into_iter().map(one).collect()
}

/// Oublie ce qui a fait son temps : le texte d'un brouillon après `DRAFT_KEEP`, un passage jamais fini après
/// `AI_RUN_OPEN_MAX_AGE`, la trace après `AI_RUN_KEEP`. Au plus `DRAFT_PURGE_BATCH_MAX` de chaque ; rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let secs = |age: std::time::Duration| i64::try_from(age.as_secs()).map_err(|_| RepoError::Corrupt);
    let forgotten = sqlx::query(
        "DELETE FROM ai_drafts WHERE run_id IN (
           SELECT d.run_id FROM ai_drafts d JOIN ai_runs r ON r.id = d.run_id
            WHERE r.finished_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second' LIMIT $3)",
    )
    .bind(now.as_unix_micros())
    .bind(secs(limits::DRAFT_KEEP)?)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    let deleted = sqlx::query(
        "DELETE FROM ai_runs WHERE id IN (
           SELECT id FROM ai_runs WHERE coalesce(started_at, requested_at) < 'epoch'::timestamptz + $1 * interval '1 microsecond'
                    - CASE WHEN finished_at IS NULL THEN $2 ELSE $3 END * interval '1 second' LIMIT $4)",
    )
    .bind(now.as_unix_micros())
    .bind(secs(limits::AI_RUN_OPEN_MAX_AGE)?)
    .bind(secs(limits::AI_RUN_KEEP)?)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(forgotten.rows_affected() + deleted.rows_affected())
}
