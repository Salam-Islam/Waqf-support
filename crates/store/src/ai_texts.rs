//! Textes que l'IA écrit pour un agent (P6-T3, migration 0205), sans jamais les envoyer ni toucher à l'original : la traduction d'un
//! message reçu, celle de sa réponse avant l'envoi, le résumé d'un échange. Demandés d'un clic (`ask_message`, `ask_reply`,
//! `ask_summary`), pris par la tâche des brouillons (`claim`) quand aucun brouillon n'attend,
//! notés (`finish`) puis lus par la page (`of_messages`, `reply`, `summary`). La dépense compte dans le budget du jour de `ai_runs::spent`.

use std::fmt;

use domain::ai_run::{Reason, TextKind, Turn, Usage, Voice};
use domain::authz::CanReply;
use domain::reply::ReplyBody;
use domain::{AiTextId, ConversationId, Locale, MessageId, Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::ai_runs::{self, Asked, Plan};
use crate::conversation::RepoError;

/// Demande la traduction vers `lang` d'un message reçu de cette demande. `NotFound` : message inconnu ici ; `Erased` : contact effacé.
pub async fn ask_message(
    pool: &PgPool,
    cap: &CanReply,
    (conversation, message): (ConversationId, MessageId),
    lang: Locale,
    now: Timestamp,
) -> Result<Asked, RepoError> {
    let mut tx = pool.begin().await?;
    // La demande d'abord, comme un effacement : ce qui suit voit s'il vient de passer.
    let known: Option<bool> = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM messages m WHERE m.id = $2::uuid AND m.conversation_id = c.id AND m.kind = 'inbound')
         FROM conversations c WHERE c.id = $1::uuid FOR KEY SHARE",
    )
    .bind(conversation.to_string())
    .bind(message.to_string())
    .fetch_optional(&mut *tx)
    .await?;
    if known != Some(true) {
        return Err(RepoError::NotFound);
    }
    // Borne souple : deux demandes au même instant peuvent la dépasser d'une. Une traduction écrite n'est jamais refaite : un clic sur
    // une page en retard ne la remplace pas par un échec.
    let (open, known): (i64, bool) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM ai_texts WHERE finished_at IS NULL),
                EXISTS (SELECT 1 FROM ai_texts WHERE message_id = $1::uuid AND kind = 'message' AND lang = $2 AND reason IS NULL)",
    )
    .bind(message.to_string())
    .bind(lang.as_str())
    .fetch_one(&mut *tx)
    .await?;
    if known {
        return Ok(Asked::Already);
    }
    if open >= limits::AI_RUNS_OPEN_MAX {
        return Ok(Asked::Full);
    }
    let queued = sqlx::query(
        "INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang)
         VALUES ('message', $1::uuid, $2::uuid, $3::uuid, 'epoch'::timestamptz + $4 * interval '1 microsecond', $5)
         ON CONFLICT DO NOTHING",
    )
    .bind(conversation.to_string())
    .bind(message.to_string())
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .bind(lang.as_str())
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(conversation.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(if queued.rows_affected() == 1 { Asked::Queued } else { Asked::Already })
}

/// Demande la traduction vers `lang` de la réponse que l'agent écrit, telle qu'elle est à cet instant. Elle n'est qu'à lui.
pub async fn ask_reply(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    (body, lang): (&ReplyBody, Locale),
    now: Timestamp,
) -> Result<Asked, RepoError> {
    let mut tx = pool.begin().await?;
    let closed: Option<bool> =
        sqlx::query_scalar("SELECT status IN ('closed', 'spam') FROM conversations WHERE id = $1::uuid FOR KEY SHARE")
            .bind(conversation.to_string())
            .fetch_optional(&mut *tx)
            .await?;
    if closed.ok_or(RepoError::NotFound)? {
        return Ok(Asked::Closed);
    }
    let open: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ai_texts WHERE finished_at IS NULL").fetch_one(&mut *tx).await?;
    if open >= limits::AI_RUNS_OPEN_MAX {
        return Ok(Asked::Full);
    }
    // Une seule demande en cours par agent. Le même texte garde sa place ; un autre, ou une autre langue, remplace l'ancien, dont la
    // tâche s'arrête (`wanted`) et dont la dépense reste comptée.
    if let Some(Asking { source, lang: to, state: State::Waiting | State::Running, .. }) =
        reply(&mut tx, cap, conversation).await?
        && (source.as_str(), to) == (body.as_str(), lang)
    {
        return Ok(Asked::Already);
    }
    sqlx::query(
        "DELETE FROM ai_texts WHERE conversation_id = $1::uuid AND requested_by = $2::uuid AND kind = 'reply' AND started_at IS NULL",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE ai_texts SET reason = 'interrupted', finished_at = greatest('epoch'::timestamptz + $3 * interval '1 microsecond', started_at)
         WHERE conversation_id = $1::uuid AND requested_by = $2::uuid AND kind = 'reply' AND finished_at IS NULL",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    // Le dernier message reçu dit de qui masquer le nom et les adresses.
    let asked: Option<(bool, bool)> = sqlx::query_as(
        "WITH last AS (SELECT id FROM messages WHERE conversation_id = $1::uuid AND kind = 'inbound'
                       ORDER BY created_at DESC, id DESC LIMIT 1),
              queued AS (INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang, source)
                         SELECT 'reply', $1::uuid, id, $2::uuid, 'epoch'::timestamptz + $3 * interval '1 microsecond', $4, $5 FROM last
                         ON CONFLICT DO NOTHING RETURNING id)
         SELECT EXISTS (SELECT 1 FROM last), EXISTS (SELECT 1 FROM queued)",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .bind(lang.as_str())
    .bind(body.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((true, queued)) = asked else { return Ok(Asked::NoMessage) };
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(conversation.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(if queued { Asked::Queued } else { Asked::Already })
}

/// Demande le résumé de l'échange, dans la langue `lang`. `NoMessage` : trop court pour en avoir besoin. Un résumé encore à jour n'est
/// pas refait.
pub async fn ask_summary(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    lang: Locale,
    now: Timestamp,
) -> Result<Asked, RepoError> {
    let mut tx = pool.begin().await?;
    let known: Option<i32> = sqlx::query_scalar("SELECT 1 FROM conversations WHERE id = $1::uuid FOR KEY SHARE")
        .bind(conversation.to_string())
        .fetch_optional(&mut *tx)
        .await?;
    known.ok_or(RepoError::NotFound)?;
    match summary(&mut tx, cap, conversation, lang).await? {
        None => return Ok(Asked::NoMessage),
        Some(Summary { written: Some((_, false)), .. }) => return Ok(Asked::Already),
        Some(_) => {}
    }
    let open: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ai_texts WHERE finished_at IS NULL").fetch_one(&mut *tx).await?;
    if open >= limits::AI_RUNS_OPEN_MAX {
        return Ok(Asked::Full);
    }
    // Toutes les personnes qu'il va lire, comme un effacement les prend : il attend, ou il voit ce résumé et l'emporte.
    sqlx::query(
        "SELECT 1 FROM contacts WHERE id IN (SELECT author_contact_id FROM messages WHERE conversation_id = $1::uuid AND kind = 'inbound')
         ORDER BY id FOR KEY SHARE",
    )
    .bind(conversation.to_string())
    .execute(&mut *tx)
    .await?;
    let last: Option<String> = sqlx::query_scalar(
        "SELECT m.id::text FROM messages m JOIN contacts p ON p.id = m.author_contact_id
         WHERE m.conversation_id = $1::uuid AND m.kind = 'inbound' AND p.erased_at IS NULL ORDER BY m.created_at DESC, m.id DESC LIMIT 1",
    )
    .bind(conversation.to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(last) = last else { return Ok(Asked::NoMessage) };
    let queued = sqlx::query(
        "INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang)
         VALUES ('summary', $1::uuid, $5::uuid, $2::uuid, 'epoch'::timestamptz + $3 * interval '1 microsecond', $4) ON CONFLICT DO NOTHING",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .bind(lang.as_str())
    .bind(last)
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(conversation.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(if queued.rows_affected() == 1 { Asked::Queued } else { Asked::Already })
}

/// Un texte à écrire. Pas de `Debug` dérivé : il porte le message et l'identité du contact, à masquer avant tout appel.
pub struct Job {
    pub id: AiTextId,
    pub lang: Locale,
    pub work: Work,
    pub names: Vec<String>,
    pub addresses: Vec<String>,
}

/// Ce qu'il faut lire.
pub enum Work {
    /// Un message reçu, à traduire.
    Message(String),
    /// La réponse de l'agent, à traduire.
    Reply(String),
    /// Les derniers messages échangés, du plus ancien au plus récent ; `older` : il y en a d'autres avant.
    Summary { turns: Vec<Turn>, older: bool },
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Job({})", self.id.as_uuid())
    }
}

/// Prend le plus ancien en attente.
pub async fn claim(conn: &mut PgConnection, plan: Plan<'_>, now: Timestamp) -> Result<Option<Job>, RepoError> {
    let row: Option<(String, String, String, String, String, String)> = sqlx::query_as(
        "WITH taken AS (
           UPDATE ai_texts SET started_at = 'epoch'::timestamptz + $1 * interval '1 microsecond', model = $2, rules_version = $3,
                               calls = $4, input_used = $5, output_used = $6
           WHERE id = (SELECT id FROM ai_texts WHERE started_at IS NULL ORDER BY requested_at, id LIMIT 1 FOR UPDATE SKIP LOCKED)
           RETURNING id, kind, lang, message_id, source, conversation_id)
         SELECT t.id::text, t.kind, t.lang, m.id::text, coalesce(t.source, m.body_new_text, m.body_text),
                t.conversation_id::text
         FROM taken t JOIN messages m ON m.id = t.message_id",
    )
    .bind(now.as_unix_micros())
    .bind(plan.model)
    .bind(i64::from(plan.rules_version))
    .bind(i64::from(plan.worst.calls))
    .bind(i64::from(plan.worst.input_tokens))
    .bind(i64::from(plan.worst.output_tokens))
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, kind, lang, message, text, conversation)) = row else { return Ok(None) };
    let (mut names, mut addresses) = ai_runs::known(&mut *conn, &message).await?;
    let lang = Locale::parse(&lang).map_err(|_| RepoError::Corrupt)?;
    let work = match TextKind::parse(&kind).ok_or(RepoError::Corrupt)? {
        TextKind::Message => Work::Message(text),
        TextKind::Reply => Work::Reply(text),
        TextKind::Summary => {
            for other in authors(conn, &conversation).await? {
                let (more_names, more_addresses) = ai_runs::known(&mut *conn, &other).await?;
                names.extend(more_names);
                addresses.extend(more_addresses);
            }
            for list in [&mut names, &mut addresses] {
                list.sort_unstable();
                list.dedup();
            }
            // L'empreinte d'abord : un message arrivé entre les deux rend le résumé dépassé, jamais faussement à jour.
            let (_, mark, _) = exchange(&mut *conn, &conversation).await?;
            sqlx::query("UPDATE ai_texts SET read_mark = $2 WHERE id = $1::uuid")
                .bind(&id)
                .bind(mark)
                .execute(&mut *conn)
                .await?;
            turns(conn, &conversation).await?
        }
    };
    let id = AiTextId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(Job { id, lang, work, names, addresses }))
}

/// Un message de chaque personne qui a écrit dans l'échange : de quoi masquer chacune.
async fn authors(conn: &mut PgConnection, conversation: &str) -> Result<Vec<String>, RepoError> {
    let authors = sqlx::query_scalar(
        "SELECT DISTINCT ON (author_contact_id) id::text FROM messages
         WHERE conversation_id = $1::uuid AND kind = 'inbound' ORDER BY author_contact_id, id LIMIT $2",
    );
    Ok(authors.bind(conversation).bind(limits::AI_RECAP_MESSAGES_MAX).fetch_all(conn).await?)
}

/// Ce qu'un résumé peut lire : messages reçus d'une personne (ni avis de non-remise, ni réponse automatique) et réponses parties ; jamais une note interne, ni une réponse qu'on peut
/// encore annuler. Vrai s'il y en a assez pour un résumé, et leur empreinte : une réponse partie plus tard ou un message daté d'avant la
/// changent aussi. Enfin, vrai si une autre personne que le contact, ou un expéditeur sans preuve, y a écrit : comme `send::last_inbound`,
/// `sender_mismatch` ne le dit pas (il marque aussi le contact d'une demande liée). Même filtre que [`turns`].
async fn exchange(conn: &mut PgConnection, conversation: &str) -> Result<(bool, Option<String>, bool), RepoError> {
    let found = sqlx::query_as(
        "SELECT count(*) >= $2 AND coalesce(bool_or(m.kind = 'inbound'), false), md5(string_agg(m.id::text, ',' ORDER BY m.id)),
                coalesce(bool_or(m.kind = 'inbound' AND (EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id AND e.attached_unverified)
                    OR NOT (m.author_contact_id = c.contact_id
                            OR EXISTS (SELECT 1 FROM contacts s WHERE s.id = m.author_contact_id AND s.merged_into = c.contact_id)
                            OR (c.channel = 'widget' AND EXISTS (SELECT 1 FROM contacts k JOIN email_meta e ON e.message_id_pk = m.id
                                                                 WHERE k.id = c.contact_id AND k.unverified_email = e.from_address))))), false)
         FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.conversation_id = $1::uuid AND (m.kind = 'inbound' AND NOT EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id AND e.category IN ('ack_bounce', 'bounce', 'auto_reply_header', 'auto_reply_subject', 'read_receipt', 'loop'))
                OR m.kind = 'public_reply' AND m.delivery IN ('held', 'sent'))",
    );
    Ok(found.bind(conversation).bind(limits::AI_RECAP_MIN_MESSAGES).fetch_one(conn).await?)
}

async fn turns(conn: &mut PgConnection, conversation: &str) -> Result<Work, RepoError> {
    let turns: Vec<(bool, String, bool, bool)> = sqlx::query_as(
        "SELECT m.kind = 'inbound', left(coalesce(m.body_new_text, m.body_text), $2),
                char_length(coalesce(m.body_new_text, m.body_text)) > $2,
                m.kind = 'inbound' AND (EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id AND e.attached_unverified)
                    OR NOT (m.author_contact_id = c.contact_id
                            OR EXISTS (SELECT 1 FROM contacts s WHERE s.id = m.author_contact_id AND s.merged_into = c.contact_id)
                            OR (c.channel = 'widget' AND EXISTS (SELECT 1 FROM contacts k JOIN email_meta e ON e.message_id_pk = m.id
                                                                 WHERE k.id = c.contact_id AND k.unverified_email = e.from_address))))
         FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.conversation_id = $1::uuid AND (m.kind = 'inbound' AND NOT EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id AND e.category IN ('ack_bounce', 'bounce', 'auto_reply_header', 'auto_reply_subject', 'read_receipt', 'loop'))
                OR m.kind = 'public_reply' AND m.delivery IN ('held', 'sent'))
         ORDER BY m.created_at DESC, m.id DESC LIMIT $3",
    )
    .bind(conversation)
    .bind(limits::AI_RECAP_MESSAGE_MAX_CHARS)
    .bind(limits::AI_RECAP_MESSAGES_MAX + 1)
    .fetch_all(conn)
    .await?;
    let max = usize::try_from(limits::AI_RECAP_MESSAGES_MAX).map_err(|_| RepoError::Corrupt)?;
    let older = turns.len() > max;
    let voice = |contact, unproven| match (contact, unproven) {
        (false, _) => Voice::Team,
        (true, true) => Voice::Other,
        (true, false) => Voice::Contact,
    };
    let said = turns.into_iter().take(max).rev();
    let turns =
        said.map(|(contact, text, cut, unproven)| Turn { voice: voice(contact, unproven), text, cut }).collect();
    Ok(Work::Summary { turns, older })
}

/// Un texte écrit et vérifié. À montrer échappé. `Debug` ne dit que sa taille.
#[derive(Clone, PartialEq, Eq)]
pub struct Text {
    pub body: String,
    /// La fin de l'original n'a pas été lue par le modèle.
    pub cut: bool,
    /// Un nombre n'est pas le même que dans l'original.
    pub numbers_differ: bool,
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Text({} octets)", self.body.len())
    }
}

/// Note l'issue et prévient les pages ouvertes. Faux : il n'est plus en cours (contact effacé, passage oublié).
pub async fn finish(
    conn: &mut PgConnection,
    id: AiTextId,
    outcome: Result<&Text, Reason>,
    used: Usage,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let (text, reason) = (outcome.ok(), outcome.err());
    let noted: Option<String> = sqlx::query_scalar(
        "WITH done AS (
           UPDATE ai_texts SET finished_at = greatest('epoch'::timestamptz + $2 * interval '1 microsecond', started_at),
                               body = $3, reason = $4, source_cut = $5, numbers_differ = $6,
                               calls = $7, input_used = $8, output_used = $9
           WHERE id = $1::uuid AND started_at IS NOT NULL AND finished_at IS NULL RETURNING conversation_id)
         SELECT pg_notify('conv_changed', conversation_id::text)::text FROM done",
    )
    .bind(id.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(text.map(|t| t.body.as_str()))
    .bind(reason.map(Reason::as_str))
    .bind(text.is_some_and(|t| t.cut))
    .bind(text.is_some_and(|t| t.numbers_differ))
    .bind(i64::from(used.calls))
    .bind(i64::from(used.input_tokens))
    .bind(i64::from(used.output_tokens))
    .fetch_optional(conn)
    .await?;
    Ok(noted.is_some())
}

/// Toujours voulu ? Non si l'IA vient d'être éteinte, ou la personne effacée.
pub async fn wanted(conn: &mut PgConnection, id: AiTextId) -> Result<bool, RepoError> {
    let wanted = sqlx::query_scalar(
        "SELECT ai_on AND EXISTS (
           SELECT 1 FROM ai_texts WHERE id = $1::uuid AND finished_at IS NULL
             AND NOT CASE kind WHEN 'summary' THEN 'summary:off' ELSE 'translate:off' END = ANY (ai_uses)) FROM service_settings",
    );
    Ok(wanted.bind(id.as_uuid().to_string()).fetch_one(conn).await?)
}

/// Un texte commencé et pas fini n'a plus personne pour le finir (arrêt, panne). Sa dépense au pire reste comptée.
pub async fn interrupt(conn: &mut PgConnection, now: Timestamp) -> Result<u64, RepoError> {
    let count: i64 = sqlx::query_scalar(
        "WITH cut AS (
           UPDATE ai_texts SET reason = 'interrupted',
                               finished_at = greatest('epoch'::timestamptz + $1 * interval '1 microsecond', started_at)
           WHERE started_at IS NOT NULL AND finished_at IS NULL RETURNING conversation_id)
         SELECT count(pg_notify('conv_changed', conversation_id::text)::text) FROM cut",
    )
    .bind(now.as_unix_micros())
    .fetch_one(conn)
    .await?;
    u64::try_from(count).map_err(|_| RepoError::Corrupt)
}

/// Où en est un texte demandé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Waiting,
    Running,
    Nothing(Reason),
    Written(Text),
}

/// La dernière traduction vers `lang` de chaque message de la demande, s'il y en a une ; à montrer **à côté** de l'original.
pub async fn of_messages(
    conn: &mut PgConnection,
    _cap: &CanReply,
    conversation: ConversationId,
    lang: Locale,
) -> Result<Vec<(String, State)>, RepoError> {
    type Row = (String, bool, bool, Option<String>, Option<String>, bool, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT DISTINCT ON (message_id) message_id::text, started_at IS NOT NULL, finished_at IS NOT NULL, reason, body, source_cut,
                numbers_differ
         FROM ai_texts WHERE conversation_id = $1::uuid AND kind = 'message' AND lang = $2
         ORDER BY message_id, requested_at DESC, id DESC",
    )
    .bind(conversation.to_string())
    .bind(lang.as_str())
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(message, started, finished, reason, body, cut, numbers_differ)| {
            Ok((message, state((started, finished), reason, body, (cut, numbers_differ))?))
        })
        .collect()
}

fn state(
    (started, finished): (bool, bool),
    reason: Option<String>,
    body: Option<String>,
    (cut, numbers_differ): (bool, bool),
) -> Result<State, RepoError> {
    Ok(match (started, finished, reason, body) {
        (false, ..) => State::Waiting,
        (true, false, ..) => State::Running,
        (true, true, None, Some(body)) => State::Written(Text { body, cut, numbers_differ }),
        (true, true, reason, _) => State::Nothing(reason.as_deref().and_then(Reason::parse).ok_or(RepoError::Corrupt)?),
    })
}

/// La réponse qu'un agent a donnée à traduire. Pas de `Debug` : c'est son texte.
pub struct Asking {
    pub id: AiTextId,
    /// Le texte à cet instant ; il a pu changer depuis dans le champ.
    pub source: String,
    pub lang: Locale,
    pub state: State,
}

/// La dernière traduction de sa réponse demandée par cet agent sur cette demande, tant qu'il n'a pas répondu depuis.
pub async fn reply(
    conn: &mut PgConnection,
    cap: &CanReply,
    conversation: ConversationId,
) -> Result<Option<Asking>, RepoError> {
    type Row = (String, String, String, bool, bool, Option<String>, Option<String>, bool, bool);
    let row: Option<Row> = sqlx::query_as(
        "SELECT t.id::text, t.source, t.lang, t.started_at IS NOT NULL, t.finished_at IS NOT NULL, t.reason, t.body, t.source_cut,
                t.numbers_differ
         FROM (SELECT * FROM ai_texts WHERE conversation_id = $1::uuid AND requested_by = $2::uuid AND kind = 'reply'
               ORDER BY requested_at DESC, id DESC LIMIT 1) t
         WHERE NOT EXISTS (SELECT 1 FROM messages p WHERE p.conversation_id = $1::uuid AND p.author_agent_id = $2::uuid
                             AND p.kind = 'public_reply' AND p.delivery IN ('queued', 'held', 'sent') AND p.created_at >= t.requested_at)",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .fetch_optional(conn)
    .await?;
    let Some((id, source, lang, started, finished, reason, body, cut, numbers_differ)) = row else { return Ok(None) };
    let id = AiTextId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let lang = Locale::parse(&lang).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(Asking { id, source, lang, state: state((started, finished), reason, body, (cut, numbers_differ))? }))
}

/// Le résumé d'un échange assez long pour en avoir un.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Où en est la dernière demande ; `None` : aucune dans cette langue.
    pub state: Option<State>,
    /// Le dernier écrit, gardé pendant qu'un autre se prépare ou échoue ; vrai si l'échange a changé depuis sa lecture.
    pub written: Option<(Text, bool)>,
    /// Une autre personne que le contact, ou un expéditeur sans preuve, a écrit dans l'échange.
    pub others: bool,
}

/// Le résumé vers `lang`, commun à l'équipe ; `None` : échange plus court que `AI_RECAP_MIN_MESSAGES`, ou sans message reçu.
pub async fn summary(
    conn: &mut PgConnection,
    _cap: &CanReply,
    conversation: ConversationId,
    lang: Locale,
) -> Result<Option<Summary>, RepoError> {
    let (long, now, others) = exchange(&mut *conn, &conversation.to_string()).await?;
    if !long {
        return Ok(None);
    }
    let latest = last_summary(&mut *conn, conversation, lang, false).await?;
    let written = last_summary(conn, conversation, lang, true).await?;
    let written = written.and_then(|(state, mark)| match state {
        State::Written(text) => Some((text, mark != now)),
        _ => None,
    });
    Ok(Some(Summary { state: latest.map(|(state, _)| state), written, others }))
}

/// Le dernier résumé demandé, ou le dernier `written` ; et l'empreinte de ce qu'il a lu.
async fn last_summary(
    conn: &mut PgConnection,
    conversation: ConversationId,
    lang: Locale,
    written: bool,
) -> Result<Option<(State, Option<String>)>, RepoError> {
    type Row = (bool, bool, Option<String>, Option<String>, bool, bool, Option<String>);
    let row: Option<Row> = sqlx::query_as(
        "SELECT started_at IS NOT NULL, finished_at IS NOT NULL, reason, body, source_cut, numbers_differ, read_mark FROM ai_texts
         WHERE conversation_id = $1::uuid AND kind = 'summary' AND lang = $2 AND (body IS NOT NULL OR NOT $3)
         ORDER BY requested_at DESC, id DESC LIMIT 1",
    )
    .bind(conversation.to_string())
    .bind(lang.as_str())
    .bind(written)
    .fetch_optional(conn)
    .await?;
    let Some((started, finished, reason, body, cut, numbers_differ, mark)) = row else { return Ok(None) };
    Ok(Some((state((started, finished), reason, body, (cut, numbers_differ))?, mark)))
}

/// Oublie un texte après `DRAFT_KEEP`, comme un brouillon, et un texte jamais fini après `AI_RUN_OPEN_MAX_AGE`. Au plus
/// `DRAFT_PURGE_BATCH_MAX` ; rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let secs = |age: std::time::Duration| i64::try_from(age.as_secs()).map_err(|_| RepoError::Corrupt);
    let deleted = sqlx::query(
        "DELETE FROM ai_texts WHERE id IN (
           SELECT id FROM ai_texts WHERE coalesce(started_at, requested_at) < 'epoch'::timestamptz + $1 * interval '1 microsecond'
                    - CASE WHEN finished_at IS NULL THEN $2 ELSE $3 END * interval '1 second' LIMIT $4)",
    )
    .bind(now.as_unix_micros())
    .bind(secs(limits::AI_RUN_OPEN_MAX_AGE)?)
    .bind(secs(limits::DRAFT_KEEP)?)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
