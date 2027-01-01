//! Listes sans demande (P5-T16a, F-BOT-17, BOT §17, migration 0145) : les listes de l'équipe (`CanEditBot`) et leurs entrées
//! (`CanHandleLists`), et l'envoi public d'une entrée (P5-T16b). Chaque geste de l'équipe est inscrit à l'audit dans la même transaction, sans aucun texte.
//!
//! Un geste sur une entrée prend d'abord le verrou de sa liste : deux regroupements simultanés ne peuvent pas faire de chaîne. Une
//! entrée neuve ne l'attend pas.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::{CanEditBot, CanHandleLists};
use domain::bot::graph::walk::At;
use domain::bot::graph::{Answer, AnswerKind, BlockId};
use domain::bot::list::{AdmittedEntry, EntryStatus, ListName};
use domain::contact_form::{IdempotencyKey, ListRequest};
use domain::note::NoteBody;
use domain::service_settings::Kept;
use domain::{AgentId, BotListId, ConversationNumber, EmailAddress, ListEntryId, Locale, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool, Postgres, Transaction};

use crate::audit::{self, AuditStoreError};
use crate::bot_entries::{Asked, Line};
use crate::contact_form::{self, Spend};
use crate::conversation::RepoError;
use crate::sessions::{self, ReauthTokenHash, SessionError, SessionHash};
use crate::{bot_entries, bot_trail};

/// Attente bornée d'un verrou, comme pour le catalogue d'étiquettes.
const LOCK_TIMEOUT: &str = "SET LOCAL lock_timeout = '2s'";

/// Clé du verrou consultatif (transactionnel) qui sérialise les gestes sur les listes elles-mêmes.
const LISTS_LOCK: i64 = 0x7773_6c69_7374; // « wslist » en ASCII

#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("une liste en service porte déjà ce nom")]
    NameTaken,
    #[error("trop de listes")]
    Full,
    /// Liste ou entrée inconnue, supprimée ou effacée depuis.
    #[error("liste ou entrée absente")]
    Gone,
    /// Quelqu'un a modifié l'entrée depuis l'affichage.
    #[error("page périmée")]
    Stale,
    /// L'entrée est un doublon déjà rangé sous une autre : c'est celle-là qui se traite.
    #[error("entrée rangée sous une autre")]
    Grouped,
    #[error("deux entrées de la même liste, et pas la même, se regroupent")]
    CannotGroup,
    /// Ni adresse, ni texte lisible : personne à qui répondre, ou rien à quoi.
    #[error("entrée sans adresse ni texte")]
    CannotAsk,
    /// La clé d'accès manque, a servi, a expiré ou vaut pour un autre geste.
    #[error("clé d'accès à redemander")]
    Reauth,
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error(transparent)]
    Store(#[from] RepoError),
}

impl From<sqlx::Error> for ListError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        match error.as_database_error() {
            Some(e) if e.is_unique_violation() => Self::NameTaken,
            _ => Self::Store(error.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotList {
    pub id: BotListId,
    pub name: ListName,
    pub archived: bool,
    /// Entrées à l'état « nouvelle », sans les doublons rangés.
    pub unread: i64,
    /// Toutes ses entrées, doublons rangés compris : elle en reçoit au plus `BOT_LIST_ENTRIES_MAX`.
    pub entries: i64,
    /// La version en ligne du bot (même arrêté : elle peut être relancée) y range des réponses.
    pub online: bool,
}

impl BotList {
    /// En service et bientôt pleine : elle refusera alors les envois.
    pub fn nearly_full(&self) -> bool {
        !self.archived && usize::try_from(self.entries).is_ok_and(|entries| entries >= limits::BOT_LIST_NEARLY_FULL)
    }
}

/// Le nom de chaque liste, archivée ou non, pour l'éditeur du bot.
pub async fn names(conn: &mut PgConnection) -> Result<Vec<(BotListId, ListName)>, RepoError> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT id::text, name FROM bot_lists").fetch_all(conn).await?;
    let name = |(id, name): (String, String)| {
        let id = BotListId::parse(&id).map_err(|_| RepoError::Corrupt)?;
        Ok((id, ListName::parse(&name).map_err(|_| RepoError::Corrupt)?))
    };
    rows.into_iter().map(name).collect()
}

/// Toutes les listes, celles en service d'abord, par nom.
pub async fn lists(conn: &mut PgConnection) -> Result<Vec<BotList>, RepoError> {
    let rows: Vec<(String, String, bool, i64, i64, bool)> = sqlx::query_as(
        "WITH online AS (
           SELECT DISTINCT block ->> 'list' AS list FROM bot_live b JOIN bot_versions v ON v.number = b.version,
                  jsonb_path_query(CASE WHEN pg_input_is_valid(v.texts, 'jsonb') THEN v.texts::jsonb END, '$.flows[*].blocks[*] ? (@.type == \"list\")') AS block)
         SELECT l.id::text, l.name, l.archived_at IS NOT NULL, coalesce(n.unread, 0), coalesce(n.entries, 0),
                EXISTS (SELECT 1 FROM online o WHERE o.list = l.id::text)
         FROM bot_lists l LEFT JOIN (
              SELECT list_id, count(*) AS entries, count(*) FILTER (WHERE status = 'new' AND merged_into IS NULL) AS unread
                FROM bot_list_entries GROUP BY list_id) n ON n.list_id = l.id
         ORDER BY l.archived_at IS NOT NULL, lower(l.name), l.id",
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(id, name, archived, unread, entries, online)| {
            let id = BotListId::parse(&id).map_err(|_| RepoError::Corrupt)?;
            let name = ListName::parse(&name).map_err(|_| RepoError::Corrupt)?;
            Ok(BotList { id, name, archived, unread, entries, online })
        })
        .collect()
}

/// Crée une liste (`bot.list.created`). Au plus `BOT_LISTS_MAX` en service, `BOT_LISTS_TOTAL_MAX` en tout.
pub async fn create(
    conn: &mut PgConnection,
    cap: &CanEditBot,
    name: &ListName,
    now: Timestamp,
) -> Result<BotListId, ListError> {
    let mut tx = conn.begin().await?;
    lock_lists(&mut tx).await?;
    room(&mut tx, 1).await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO bot_lists (name, created_at) VALUES ($1, 'epoch'::timestamptz + $2 * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(name.as_str())
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    let id = BotListId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    record(&mut tx, cap.agent(), "bot.list.created", of_list(id)?, AuditDetails::new()).await?;
    tx.commit().await?;
    Ok(id)
}

/// Renomme une liste (`bot.list.renamed`) ; ses blocs et ses entrées ne changent pas.
pub async fn rename(
    conn: &mut PgConnection,
    cap: &CanEditBot,
    id: BotListId,
    name: &ListName,
) -> Result<(), ListError> {
    let mut tx = conn.begin().await?;
    lock_lists(&mut tx).await?;
    let done = sqlx::query("UPDATE bot_lists SET name = $2 WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .bind(name.as_str())
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Err(ListError::Gone);
    }
    record(&mut tx, cap.agent(), "bot.list.renamed", of_list(id)?, AuditDetails::new()).await?;
    tx.commit().await?;
    Ok(())
}

/// Archive une liste (`bot.list.archived`) ou la remet en service (`bot.list.restored`), si elle ne l'était pas déjà. Ses entrées
/// restent, et se traitent encore.
pub async fn archive(
    conn: &mut PgConnection,
    cap: &CanEditBot,
    id: BotListId,
    archived: bool,
    now: Timestamp,
) -> Result<(), ListError> {
    let mut tx = conn.begin().await?;
    lock_lists(&mut tx).await?;
    let known: Option<bool> = sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM bot_lists WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?;
    if known.ok_or(ListError::Gone)? == archived {
        return Ok(());
    }
    if !archived {
        room(&mut tx, 0).await?;
    }
    sqlx::query(
        "UPDATE bot_lists SET archived_at = CASE WHEN $2 THEN 'epoch'::timestamptz + $3 * interval '1 microsecond' END
         WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(archived)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let action = if archived { "bot.list.archived" } else { "bot.list.restored" };
    record(&mut tx, cap.agent(), action, of_list(id)?, AuditDetails::new()).await?;
    tx.commit().await?;
    Ok(())
}

async fn lock_lists(tx: &mut PgConnection) -> Result<(), ListError> {
    sqlx::query(LOCK_TIMEOUT).execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(LISTS_LOCK).execute(&mut *tx).await?;
    Ok(())
}

/// Reste-t-il la place d'une liste en service de plus, dont `created` neuve ? À appeler sous `lock_lists`.
async fn room(tx: &mut PgConnection, created: usize) -> Result<(), ListError> {
    let (active, all): (i64, i64) =
        sqlx::query_as("SELECT count(*) FILTER (WHERE archived_at IS NULL), count(*) FROM bot_lists")
            .fetch_one(tx)
            .await?;
    let used = |count: i64| usize::try_from(count).unwrap_or(usize::MAX);
    if used(active) >= limits::BOT_LISTS_MAX || used(all).saturating_add(created) > limits::BOT_LISTS_TOTAL_MAX {
        return Err(ListError::Full);
    }
    Ok(())
}

/// Ce qu'un visiteur envoie vers une liste : ses réponses, dans l'ordre du parcours rejoué par le serveur.
pub struct NewEntry<'a> {
    pub id: ListEntryId,
    pub list: BotListId,
    pub version: i64,
    pub at: At,
    pub locale: Locale,
    pub answers: &'a [(BlockId, AnswerKind, Answer)],
}

/// Range une entrée, dans la transaction de l'appelant ; faux : elle y est déjà.
/// `ON CONFLICT` sans colonne : `UNIQUE (id, list_id)` arbitre aussi, sinon deux envois simultanés peuvent finir en erreur.
pub async fn insert(tx: &mut PgConnection, entry: &NewEntry<'_>, now: Timestamp) -> Result<bool, RepoError> {
    let id = entry.id.as_uuid().to_string();
    let done = sqlx::query(
        "INSERT INTO bot_list_entries (id, list_id, bot_version, bot_at, locale, created_at, status_since)
         SELECT $1::uuid, $2::uuid, $3, $4, $5, t, t FROM (SELECT 'epoch'::timestamptz + $6 * interval '1 microsecond' AS t) AS now
         ON CONFLICT DO NOTHING",
    )
    .bind(&id)
    .bind(entry.list.as_uuid().to_string())
    .bind(entry.version)
    .bind(entry.at.code())
    .bind(entry.locale.as_str())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    let answers = entry.answers.iter();
    let questions: Vec<i64> = answers.clone().map(|(question, ..)| i64::from(question.get())).collect();
    let emails: Vec<bool> = answers.clone().map(|(_, kind, _)| *kind == AnswerKind::Email).collect();
    let values: Vec<&str> = answers.map(|(.., value)| value.as_str()).collect();
    sqlx::query(
        "INSERT INTO bot_list_answers (entry_id, rank, question, is_email, value)
         SELECT $1::uuid, a.rank, a.question, a.is_email, a.value
         FROM unnest($2::bigint[], $3::boolean[], $4::text[]) WITH ORDINALITY AS a (question, is_email, value, rank)",
    )
    .bind(&id)
    .bind(questions)
    .bind(emails)
    .bind(values)
    .execute(tx)
    .await?;
    Ok(true)
}

/// Issue d'un envoi public. Hors `Created`, rien n'est écrit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Sent {
    Created,
    /// Déjà rangé par un envoi précédent, de même clé et de même contenu : à répondre comme `Created`.
    Replayed,
    /// Bot arrêté ou changé depuis l'ouverture de la page, liste archivée depuis plus de `BOT_TRAIL_KEPT`, ou parcours forgé.
    Unlisted,
    /// La liste a atteint `BOT_LIST_ENTRIES_MAX`.
    Full,
    /// Le navigateur doit demander un nouveau défi.
    ProofSpent,
    ProofExpired,
}

/// Range l'envoi d'un visiteur (P5-T16b), une seule fois, même renvoyé : le numéro de l'entrée se calcule sur la clé et le contenu.
/// La liste vient du parcours rejoué par le serveur, jamais du navigateur. Ni demande, ni contact, ni email, ni alerte. L'appelant a
/// déjà appliqué les limites de débit.
pub async fn send(
    pool: &PgPool,
    entry: &AdmittedEntry,
    key: &IdempotencyKey,
    now: Timestamp,
) -> Result<Sent, RepoError> {
    if !entry.proof().may_be_replayed(now) {
        return Ok(Sent::ProofExpired);
    }
    let id = entry_id(key, entry);
    // Avant de juger : une relance honnête réussit même si la version ou le défi ne servent plus.
    let known: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_list_entries WHERE id = $1::uuid)")
        .bind(id.as_uuid().to_string())
        .fetch_one(pool)
        .await?;
    if known {
        return Ok(Sent::Replayed);
    }
    // Une preuve échue ne fait ni relire ni rejouer le parcours.
    if !entry.proof().is_fresh(now) {
        return Ok(Sent::ProofExpired);
    }
    let Some((version, listed)) = bot_trail::listed(pool, entry, now).await? else { return Ok(Sent::Unlisted) };
    if !receives(pool, listed.list, now).await? {
        return Ok(Sent::Unlisted);
    }
    let mut tx = pool.begin().await?;
    let new = NewEntry {
        id,
        list: listed.list,
        version,
        at: entry.trail().origin.at(),
        locale: entry.locale(),
        answers: &listed.answers,
    };
    // Deux envois simultanés de même clé : le second attend ici, puis retrouve l'entrée du premier.
    let sent = if !insert(&mut tx, &new, now).await? {
        Sent::Replayed
    } else {
        match contact_form::spend(&mut tx, entry.proof(), now).await? {
            Spend::First if over(&mut tx, listed.list).await? => Sent::Full,
            Spend::First => Sent::Created,
            Spend::AlreadySpent => Sent::ProofSpent,
            Spend::Expired => Sent::ProofExpired,
        }
    };
    if sent == Sent::Created {
        tx.commit().await?
    } else {
        tx.rollback().await?
    }
    Ok(sent)
}

/// En service, ou archivée depuis moins de `BOT_TRAIL_KEPT` : comme une version remplacée, elle reçoit encore des pages ouvertes.
async fn receives(pool: &PgPool, list: BotListId, now: Timestamp) -> Result<bool, RepoError> {
    let since = now.checked_sub(limits::BOT_TRAIL_KEPT).map_err(|_| RepoError::Corrupt)?;
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM bot_lists WHERE id = $1::uuid
           AND (archived_at IS NULL OR archived_at > 'epoch'::timestamptz + $2 * interval '1 microsecond'))",
    )
    .bind(list.as_uuid().to_string())
    .bind(since.as_unix_micros())
    .fetch_one(pool)
    .await?)
}

/// La liste dépasse-t-elle `BOT_LIST_ENTRIES_MAX` avec l'entrée qui vient d'y entrer ?
async fn over(tx: &mut PgConnection, list: BotListId) -> Result<bool, RepoError> {
    let max = i64::try_from(limits::BOT_LIST_ENTRIES_MAX).map_err(|_| RepoError::Corrupt)?;
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_list_entries WHERE list_id = $1::uuid OFFSET $2)")
        .bind(list.as_uuid().to_string())
        .bind(max)
        .fetch_one(tx)
        .await?)
}

/// Le même numéro pour la même clé et le même contenu, et lui seul (préfixes de longueur : deux découpages différents ne se
/// confondent pas). La clé, tirée au hasard par le navigateur, le rend imprévisible.
fn entry_id(key: &IdempotencyKey, entry: &AdmittedEntry) -> ListEntryId {
    let mut hash = Sha256::new();
    for part in ["waqf:bot-list-entry", key.as_str(), entry.locale().as_str(), &entry.trail().encode()] {
        hash.update(part.len().to_be_bytes());
        hash.update(part);
    }
    for (question, value) in entry.joined().answers() {
        hash.update(question.get().to_be_bytes());
        hash.update(value.len().to_be_bytes());
        hash.update(value);
    }
    let mut digest = [0; 16];
    for (to, from) in digest.iter_mut().zip(hash.finalize()) {
        *to = from;
    }
    ListEntryId::from_digest(digest)
}

/// Une entrée telle que la page l'a montrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub id: ListEntryId,
    pub revision: i64,
}

/// Change l'état d'une entrée et de ses doublons (`bot.entry.status`, avec le nouvel état et le nombre d'entrées changées). Le même état : rien ne change, la durée
/// de garde ne repart pas.
pub async fn set_status(
    conn: &mut PgConnection,
    cap: &CanHandleLists,
    entry: Seen,
    status: EntryStatus,
    now: Timestamp,
) -> Result<(), ListError> {
    let mut tx = conn.begin().await?;
    let found = lock_entry(&mut tx, entry.id).await?;
    if found.grouped {
        return Err(ListError::Grouped);
    }
    if found.revision != entry.revision {
        return Err(ListError::Stale);
    }
    if found.status == status.as_str() {
        return Ok(());
    }
    let changed = sqlx::query(
        "UPDATE bot_list_entries SET status = $2, status_since = 'epoch'::timestamptz + $3 * interval '1 microsecond',
                revision = revision + 1
         WHERE id = $1::uuid OR merged_into = $1::uuid",
    )
    .bind(entry.id.as_uuid().to_string())
    .bind(status.as_str())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let mut details = touched(changed.rows_affected())?;
    details.insert(AuditCode::from_static("status")?, AuditValue::Code(AuditCode::from_static(status.as_str())?))?;
    record(&mut tx, cap.agent(), "bot.entry.status", of_entry(entry.id)?, details).await?;
    tx.commit().await?;
    Ok(())
}

/// Écrit la note interne, ou l'efface (`bot.entry.noted`).
pub async fn set_note(
    conn: &mut PgConnection,
    cap: &CanHandleLists,
    entry: Seen,
    note: Option<&NoteBody>,
) -> Result<(), ListError> {
    let mut tx = conn.begin().await?;
    if lock_entry(&mut tx, entry.id).await?.revision != entry.revision {
        return Err(ListError::Stale);
    }
    sqlx::query("UPDATE bot_list_entries SET note = $2, revision = revision + 1 WHERE id = $1::uuid")
        .bind(entry.id.as_uuid().to_string())
        .bind(note.map(NoteBody::as_str))
        .execute(&mut *tx)
        .await?;
    record(&mut tx, cap.agent(), "bot.entry.noted", of_entry(entry.id)?, AuditDetails::new()).await?;
    tx.commit().await?;
    Ok(())
}

/// Range `duplicate`, et les doublons qu'elle avait déjà, sous `kept`, dont ils prennent l'état (`bot.entry.grouped`, avec le nombre d'entrées déplacées).
pub async fn group(
    conn: &mut PgConnection,
    cap: &CanHandleLists,
    duplicate: Seen,
    kept: Seen,
) -> Result<(), ListError> {
    let mut tx = conn.begin().await?;
    let moved = lock_entry(&mut tx, duplicate.id).await?;
    let under = lock_entry(&mut tx, kept.id).await?;
    if duplicate.id == kept.id || moved.list != under.list {
        return Err(ListError::CannotGroup);
    }
    if moved.grouped || under.grouped {
        return Err(ListError::Grouped);
    }
    if (moved.revision, under.revision) != (duplicate.revision, kept.revision) {
        return Err(ListError::Stale);
    }
    let changed = sqlx::query(
        "UPDATE bot_list_entries e SET merged_into = k.id, status = k.status, status_since = k.status_since,
                revision = e.revision + 1
         FROM bot_list_entries k WHERE k.id = $2::uuid AND (e.id = $1::uuid OR e.merged_into = $1::uuid)",
    )
    .bind(duplicate.id.as_uuid().to_string())
    .bind(kept.id.as_uuid().to_string())
    .execute(&mut *tx)
    .await?;
    let mut details = touched(changed.rows_affected())?;
    details.insert(AuditCode::from_static("into")?, AuditValue::Id(kept.id.as_uuid()))?;
    record(&mut tx, cap.agent(), "bot.entry.grouped", of_entry(duplicate.id)?, details).await?;
    tx.commit().await?;
    Ok(())
}

/// Sort un doublon de sous l'entrée gardée (`bot.entry.ungrouped`) ; il garde l'état qu'elle avait. Déjà sorti : rien ne change.
pub async fn ungroup(conn: &mut PgConnection, cap: &CanHandleLists, entry: Seen) -> Result<(), ListError> {
    let id = entry.id;
    let mut tx = conn.begin().await?;
    let found = lock_entry(&mut tx, id).await?;
    if !found.grouped {
        return Ok(());
    }
    // Rangé ailleurs depuis : ce n'est plus de sous cette entrée-là qu'on le sortait.
    if found.revision != entry.revision {
        return Err(ListError::Stale);
    }
    sqlx::query("UPDATE bot_list_entries SET merged_into = NULL WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
    record(&mut tx, cap.agent(), "bot.entry.ungrouped", of_entry(id)?, AuditDetails::new()).await?;
    tx.commit().await?;
    Ok(())
}

/// Supprime une entrée pour de bon (`bot.entry.deleted`) ; ses doublons redeviennent des entrées.
pub async fn delete(conn: &mut PgConnection, cap: &CanHandleLists, entry: Seen) -> Result<(), ListError> {
    let mut tx = conn.begin().await?;
    if lock_entry(&mut tx, entry.id).await?.revision != entry.revision {
        return Err(ListError::Stale);
    }
    sqlx::query("DELETE FROM bot_list_entries WHERE id = $1::uuid")
        .bind(entry.id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
    record(&mut tx, cap.agent(), "bot.entry.deleted", of_entry(entry.id)?, AuditDetails::new()).await?;
    tx.commit().await?;
    Ok(())
}

struct Found {
    list: String,
    revision: i64,
    status: String,
    grouped: bool,
}

/// L'entrée, sous le verrou de sa liste jusqu'à la fin de la transaction.
async fn lock_entry(tx: &mut PgConnection, id: ListEntryId) -> Result<Found, ListError> {
    let id = id.as_uuid().to_string();
    sqlx::query(LOCK_TIMEOUT).execute(&mut *tx).await?;
    // Pas `FOR UPDATE` : il ferait attendre une entrée neuve, dont la clé étrangère lit la liste.
    sqlx::query(
        "SELECT 1 FROM bot_lists WHERE id = (SELECT list_id FROM bot_list_entries WHERE id = $1::uuid) FOR NO KEY UPDATE",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    let row: Option<(String, i64, String, bool)> = sqlx::query_as(
        "SELECT list_id::text, revision, status, merged_into IS NOT NULL FROM bot_list_entries WHERE id = $1::uuid
         FOR UPDATE",
    )
    .bind(&id)
    .fetch_optional(tx)
    .await?;
    let (list, revision, status, grouped) = row.ok_or(ListError::Gone)?;
    Ok(Found { list, revision, status, grouped })
}

/// Fait d'une entrée une demande (`bot.entry.requested`) et rend son numéro ; `mailbox` est la boîte du formulaire, d'où partira la
/// réponse. Déjà faite : le numéro de celle-là, même depuis une page périmée. Un doublon rangé peut aussi en donner une : chaque
/// personne attend sa réponse. L'état de l'entrée ne change pas.
pub async fn request(
    conn: &mut PgConnection,
    cap: &CanHandleLists,
    entry: Seen,
    mailbox: &EmailAddress,
    now: Timestamp,
) -> Result<ConversationNumber, ListError> {
    let mut tx = conn.begin().await?;
    let found = lock_entry(&mut tx, entry.id).await?;
    let id = entry.id.as_uuid().to_string();
    let number = "SELECT c.number FROM bot_list_entries e JOIN conversations c ON c.id = e.conversation_id WHERE e.id = $1::uuid";
    if let Some(done) = sqlx::query_scalar(number).bind(&id).fetch_optional(&mut *tx).await? {
        return Ok(bot_entries::number(done)?);
    }
    if found.revision != entry.revision {
        return Err(ListError::Stale);
    }
    let said: Vec<(String, bool, String)> = sqlx::query_as(
        "SELECT a.value, a.is_email, e.locale FROM bot_list_answers a JOIN bot_list_entries e ON e.id = a.entry_id
         WHERE e.id = $1::uuid ORDER BY a.rank",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await?;
    let (email, _, locale) = said.iter().find(|(_, email, _)| *email).ok_or(ListError::CannotAsk)?;
    if said.iter().all(|(_, email, _)| *email) {
        return Err(ListError::CannotAsk);
    }
    // La réponse part à la première adresse ; une autre, s'il y en a, se lit dans le texte.
    let texts: Vec<&str> = said.iter().map(|(text, ..)| text.as_str()).filter(|text| text != email).collect();
    let locale = Locale::parse(locale).map_err(|_| RepoError::Corrupt)?;
    let request = ListRequest::new(cap, email, &texts, locale).map_err(|_| ListError::CannotAsk)?;
    let conversation = contact_form::open_from_list(&mut tx, &request, mailbox, now).await?;
    sqlx::query("UPDATE bot_list_entries SET conversation_id = $2::uuid, revision = revision + 1 WHERE id = $1::uuid")
        .bind(&id)
        .bind(conversation.to_string())
        .execute(&mut *tx)
        .await?;
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("conversation")?, AuditValue::Id(conversation.as_uuid()))?;
    record(&mut tx, cap.agent(), "bot.entry.requested", of_entry(entry.id)?, details).await?;
    let number = sqlx::query_scalar(number).bind(&id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(bot_entries::number(number)?)
}

/// Session complète de l'agent, et le jeton rendu pour `ReauthPurpose::ExportLists`.
#[derive(Clone, Copy)]
pub struct ExportKey<'a> {
    pub session: &'a SessionHash,
    pub token: &'a ReauthTokenHash,
}

/// Une transaction où la clé est consommée ; l'annuler la rend.
async fn confirmed<'a>(
    conn: &'a mut PgConnection,
    cap: &CanHandleLists,
    key: ExportKey<'_>,
    now: Timestamp,
) -> Result<Transaction<'a, Postgres>, ListError> {
    let mut tx = conn.begin().await?;
    match sessions::consume_reauth(&mut tx, key.session, cap.agent(), key.token, now).await? {
        true => Ok(tx),
        false => Err(ListError::Reauth),
    }
}

/// Les entrées de cette recherche pour un fichier : clé vérifiée, lecture, puis clé consommée et ligne d'audit
/// (`bot.lists.exported`) ensemble. Le journal dit combien d'entrées, et de quelle liste s'il n'y en a qu'une ; pas les mots cherchés :
/// ils peuvent être une adresse. `None` : trop d'entrées, rien n'est écrit et la clé sert encore.
pub async fn export(
    conn: &mut PgConnection,
    cap: &CanHandleLists,
    asked: &Asked,
    key: ExportKey<'_>,
    now: Timestamp,
) -> Result<Option<Vec<Line>>, ListError> {
    confirmed(conn, cap, key, now).await?.rollback().await?;
    let Some(lines) = bot_entries::export(conn, cap, asked).await? else { return Ok(None) };
    let mut tx = confirmed(conn, cap, key, now).await?;
    let details = touched(u64::try_from(lines.len()).unwrap_or(u64::MAX))?;
    record(&mut tx, cap.agent(), "bot.lists.exported", asked.list.map(of_list).transpose()?, details).await?;
    tx.commit().await?;
    Ok(Some(lines))
}

/// Efface l'email des entrées envoyées depuis plus longtemps que `kept` ne le permet, puis les entrées faites ou écartées depuis plus de
/// la durée réglée, au plus `ACCESS_PURGE_BATCH_MAX` de chaque ; rend leur nombre. Une entrée ouverte reste.
pub async fn purge(pool: &PgPool, kept: Kept, now: Timestamp) -> Result<u64, RepoError> {
    let mut gone = 0;
    if let Ok(cutoff) = now.checked_sub(kept.list_email()) {
        let emails = sqlx::query(
            "DELETE FROM bot_list_answers WHERE (entry_id, rank) IN (
               SELECT a.entry_id, a.rank FROM bot_list_answers a JOIN bot_list_entries e ON e.id = a.entry_id
                WHERE a.is_email AND e.created_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' LIMIT $2)",
        );
        gone += limited(emails, pool, cutoff).await?;
    }
    if let Ok(cutoff) = now.checked_sub(kept.list_settled()) {
        let entries = sqlx::query(
            "DELETE FROM bot_list_entries WHERE id IN (
               SELECT id FROM bot_list_entries WHERE status IN ('done', 'discarded')
                AND status_since < 'epoch'::timestamptz + $1 * interval '1 microsecond' LIMIT $2 FOR UPDATE SKIP LOCKED)",
        );
        gone += limited(entries, pool, cutoff).await?;
    }
    Ok(gone)
}

type Query = sqlx::query::Query<'static, sqlx::Postgres, sqlx::postgres::PgArguments>;

async fn limited(delete: Query, pool: &PgPool, cutoff: Timestamp) -> Result<u64, RepoError> {
    let done = delete.bind(cutoff.as_unix_micros()).bind(limits::ACCESS_PURGE_BATCH_MAX).execute(pool).await?;
    Ok(done.rows_affected())
}

/// Combien d'entrées un geste a changées, doublons compris.
fn touched(entries: u64) -> Result<AuditDetails, AuditError> {
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("entries")?, AuditValue::Int(i64::try_from(entries).unwrap_or(i64::MAX)))?;
    Ok(details)
}

fn of_list(id: BotListId) -> Result<AuditTarget, AuditError> {
    AuditTarget::new("bot_list", id.as_uuid())
}

fn of_entry(id: ListEntryId) -> Result<AuditTarget, AuditError> {
    AuditTarget::new("bot_list_entry", id.as_uuid())
}

/// Des identifiants et des codes seulement, jamais un nom de liste ni une réponse.
async fn record(
    tx: &mut PgConnection,
    by: AgentId,
    action: &'static str,
    target: impl Into<Option<AuditTarget>>,
    details: AuditDetails,
) -> Result<(), ListError> {
    let (actor, action) = (AuditActor::Agent(by), AuditCode::from_static(action)?);
    audit::append(tx, &AuditEntry { actor, action, target: target.into(), ip_hash: None, details }).await?;
    Ok(())
}
