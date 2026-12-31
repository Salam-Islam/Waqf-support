//! P5-T16a (F-BOT-17, BOT §17) : listes sans demande, au rôle de l'application. Données inventées.

use std::time::Duration;

use domain::authz::{CanEditBot, CanHandleLists, can_edit_bot, can_handle_lists};
use domain::bot::graph::joined::Joined;
use domain::bot::graph::walk::At;
use domain::bot::graph::{AnswerKind, BlockId, FlowId};
use domain::bot::list::{AdmittedEntry, EntryStatus, ListName, ListSubmission};
use domain::contact_form::IdempotencyKey;
use domain::note::NoteBody;
use domain::proof_of_work::{ChallengeCrypto, Difficulty, issue};
use domain::role::Role;
use domain::search::SearchText;
use domain::service_settings::{Kept, Lasting};
use domain::{
    AgentId, BotListId, ConversationNumber, ConversationPrefix, EmailAddress, ListEntryId, Locale, Timestamp, limits,
};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::bot_entries::{self, Asked, Entry, Line, Place};
use store::bot_lists::{self, ExportKey, ListError, NewEntry, Seen, Sent};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;
const SESSION: [u8; 32] = [5; 32];
const TOKEN: [u8; 32] = [7; 32];

fn at(offset: Duration) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + i64::try_from(offset.as_micros())?)?)
}

fn now() -> R<Timestamp> {
    at(Duration::ZERO)
}

struct Room {
    /// Comme en production : les droits du rôle `app_rw`.
    app: PgPool,
    admin: PgPool,
    edit: CanEditBot,
    handle: CanHandleLists,
    _db: testkit::db::TestDb,
}

/// La même base, au rôle de l'application.
async fn as_app(admin: &PgPool) -> R<PgPool> {
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await?)
}

async fn room() -> R<Room> {
    let (admin, db) = testkit::db::fresh().await?;
    testkit::bot::raw_asking(&admin).await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Admin', 'admin') RETURNING id::text",
    )
    .fetch_one(&admin)
    .await?;
    let principal = testkit::active_principal(AgentId::parse(&id)?, Role::Admin)?;
    let app = as_app(&admin).await?;
    Ok(Room { app, admin, edit: can_edit_bot(&principal)?, handle: can_handle_lists(&principal)?, _db: db })
}

fn name(text: &str) -> R<ListName> {
    Ok(ListName::parse(text)?)
}

impl Room {
    /// La clé d'accès que cette personne vient de donner pour exporter les listes.
    async fn sign(&self) -> R {
        sqlx::query(
            "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind, reauth_at, reauth_token_hash)
             SELECT sha256($1), $2::uuid, t, t, t + interval '1 day', 'full', t, $3
             FROM (SELECT 'epoch'::timestamptz + $4 * interval '1 microsecond' AS t) AS now
             ON CONFLICT (id_hash) DO UPDATE SET reauth_at = EXCLUDED.reauth_at, reauth_token_hash = EXCLUDED.reauth_token_hash",
        )
        .bind(SESSION.as_slice())
        .bind(self.handle.agent().to_string())
        .bind(ReauthTokenHash::of(&TOKEN, ReauthPurpose::ExportLists).as_bytes().as_slice())
        .bind(NOW)
        .execute(&self.admin)
        .await?;
        Ok(())
    }

    async fn list(&self, text: &str) -> R<BotListId> {
        Ok(bot_lists::create(&mut *self.app.acquire().await?, &self.edit, &name(text)?, now()?).await?)
    }

    async fn entry(&self, list: BotListId, idea: &str, email: Option<&str>, sent: Timestamp) -> R<ListEntryId> {
        let mut answers = vec![(BlockId::new(2)?, AnswerKind::LongText, AnswerKind::LongText.read(idea)?)];
        if let Some(email) = email {
            answers.push((BlockId::new(3)?, AnswerKind::Email, AnswerKind::Email.read(email)?));
        }
        let at = At { flow: FlowId::new(1)?, block: BlockId::new(4)?, call: None };
        let id: String = sqlx::query_scalar("SELECT uuidv7()::text").fetch_one(&self.admin).await?;
        let id = ListEntryId::parse(&id)?;
        let entry = NewEntry { id, list, version: 1, at, locale: Locale::parse("fr")?, answers: &answers };
        assert!(bot_lists::insert(&mut *self.app.acquire().await?, &entry, sent).await?);
        Ok(id)
    }

    async fn status(
        &self,
        id: ListEntryId,
        revision: i64,
        status: EntryStatus,
        when: Timestamp,
    ) -> R<Result<(), ListError>> {
        let mut conn = self.app.acquire().await?;
        Ok(bot_lists::set_status(&mut conn, &self.handle, Seen { id, revision }, status, when).await)
    }

    async fn group(&self, duplicate: (ListEntryId, i64), kept: (ListEntryId, i64)) -> R<Result<(), ListError>> {
        let seen = |(id, revision)| Seen { id, revision };
        Ok(bot_lists::group(&mut *self.app.acquire().await?, &self.handle, seen(duplicate), seen(kept)).await)
    }

    async fn delete(&self, id: ListEntryId, revision: i64) -> R<Result<(), ListError>> {
        Ok(bot_lists::delete(&mut *self.app.acquire().await?, &self.handle, Seen { id, revision }).await)
    }

    async fn texts(&self, sql: &'static str) -> R<Vec<String>> {
        Ok(sqlx::query_scalar(sql).fetch_all(&self.admin).await?)
    }

    /// Chaque entrée par sa première réponse : état, révision, et celle sous laquelle elle est rangée.
    async fn entries(&self) -> R<Vec<String>> {
        self.texts(
            "SELECT concat_ws(' ', a.value, e.status, e.revision, k.value) FROM bot_list_entries e
               JOIN bot_list_answers a ON a.entry_id = e.id AND a.question = 2
               LEFT JOIN bot_list_answers k ON k.entry_id = e.merged_into AND k.question = 2 ORDER BY a.value",
        )
        .await
    }

    async fn audited(&self) -> R<Vec<String>> {
        self.texts("SELECT concat_ws(' ', action, split_part(target, ':', 1), details::text) FROM audit.audit_log ORDER BY seq").await
    }
}

/// Une liste se crée, se renomme, s'archive et revient ; un nom ne sert qu'une fois en service, sans égard à la casse.
#[tokio::test]
async fn ac_p5_t16_lists_created_renamed_archived() -> R {
    let room = room().await?;
    let mut conn = room.app.acquire().await?;
    let ideas = room.list("Idées").await?;
    let words = room.list("Traductions").await?;
    let taken = bot_lists::create(&mut conn, &room.edit, &name("idées")?, now()?).await;
    assert!(matches!(taken, Err(ListError::NameTaken)), "{taken:?}");
    let taken = bot_lists::rename(&mut conn, &room.edit, words, &name("IDÉES")?).await;
    assert!(matches!(taken, Err(ListError::NameTaken)), "{taken:?}");
    bot_lists::rename(&mut conn, &room.edit, words, &name("Mots")?).await?;
    room.entry(ideas, "Un thème sombre", None, now()?).await?;
    // Deux fois : la seconde ne change rien et ne s'inscrit pas.
    for _ in 0..2 {
        bot_lists::archive(&mut conn, &room.edit, ideas, true, now()?).await?;
    }
    let seen: Vec<_> = bot_lists::lists(&mut conn).await?;
    let seen: Vec<_> = seen.iter().map(|l| (l.id, l.name.as_str(), l.archived, l.unread)).collect();
    assert_eq!(seen, [(words, "Mots", false, 0), (ideas, "Idées", true, 1)]);
    // Son nom était libre ; une fois repris, l'ancienne ne revient pas.
    let again = room.list("Idées").await?;
    let back = bot_lists::archive(&mut conn, &room.edit, ideas, false, now()?).await;
    assert!(matches!(back, Err(ListError::NameTaken)), "{back:?}");
    bot_lists::archive(&mut conn, &room.edit, again, true, now()?).await?;
    bot_lists::archive(&mut conn, &room.edit, ideas, false, now()?).await?;
    let gone = BotListId::parse("0190a8f0-0000-7000-8000-000000000999")?;
    let renamed = bot_lists::rename(&mut conn, &room.edit, gone, &name("X")?).await;
    let archived = bot_lists::archive(&mut conn, &room.edit, gone, true, now()?).await;
    assert!(matches!((&renamed, &archived), (Err(ListError::Gone), Err(ListError::Gone))), "{renamed:?} {archived:?}");
    let expected = ["created", "created", "renamed", "archived", "created", "archived", "restored"];
    assert_eq!(room.audited().await?, expected.map(|verb| format!("bot.list.{verb} bot_list {{}}")));
    Ok(())
}

/// Vingt listes en service au plus, et 200 en comptant les archivées.
#[tokio::test]
async fn ac_p5_t16_lists_are_bounded() -> R {
    let room = room().await?;
    let mut conn = room.app.acquire().await?;
    let mut last = room.list("Liste 1").await?;
    for n in 2..=limits::BOT_LISTS_MAX {
        last = room.list(&format!("Liste {n}")).await?;
    }
    let full = bot_lists::create(&mut conn, &room.edit, &name("De trop")?, now()?).await;
    assert!(matches!(full, Err(ListError::Full)), "{full:?}");
    bot_lists::archive(&mut conn, &room.edit, last, true, now()?).await?;
    room.list("Une autre").await?;
    let full = bot_lists::archive(&mut conn, &room.edit, last, false, now()?).await;
    assert!(matches!(full, Err(ListError::Full)), "{full:?}");
    let old = i32::try_from(limits::BOT_LISTS_TOTAL_MAX - limits::BOT_LISTS_MAX - 2)?;
    sqlx::query("INSERT INTO bot_lists (name, created_at, archived_at) SELECT 'A' || n, now(), now() FROM generate_series(1, $1) n")
        .bind(old)
        .execute(&room.admin)
        .await?;
    // 199 en tout, 20 en service : en archiver une laisse la place d'une dernière, la 200e.
    let first = bot_lists::lists(&mut conn).await?.first().ok_or("liste")?.id;
    bot_lists::archive(&mut conn, &room.edit, first, true, now()?).await?;
    let two = bot_lists::lists(&mut conn).await?.first().ok_or("liste")?.id;
    bot_lists::archive(&mut conn, &room.edit, two, true, now()?).await?;
    room.list("La 200e").await?;
    let full = bot_lists::create(&mut conn, &room.edit, &name("La 201e")?, now()?).await;
    assert!(matches!(full, Err(ListError::Full)), "{full:?}");
    // Pleine en tout, mais pas en service : l'une d'elles peut revenir.
    bot_lists::archive(&mut conn, &room.edit, two, false, now()?).await?;
    Ok(())
}

/// Deux créations simultanées ne dépassent pas la borne : la seconde attend la première, et une attente trop longue est une panne,
/// jamais un nom déjà pris.
#[tokio::test]
async fn ac_p5_t16_lists_change_one_at_a_time() -> R {
    let room = room().await?;
    let mut first = room.admin.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(x'77736c697374'::bigint)").execute(&mut *first).await?;
    let mut conn = room.app.acquire().await?;
    let blocked = bot_lists::create(&mut conn, &room.edit, &name("Idées")?, now()?).await;
    assert!(matches!(blocked, Err(ListError::Store(_))), "{blocked:?}");
    first.rollback().await?;
    drop(conn);
    room.list("Idées").await?;
    Ok(())
}

/// Une entrée garde ses réponses dans l'ordre, l'email reconnu, et d'où elle vient ; ni demande, ni contact, ni email à envoyer.
#[tokio::test]
async fn ac_p5_t16_entry_keeps_the_answers_only() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    room.entry(list, "Un thème sombre", Some("Samira@Example.net"), now()?).await?;
    let row = "SELECT concat_ws(' ', bot_version, bot_at, locale, status, revision, created_at = status_since,
                      (extract(epoch FROM created_at) * 1000000)::bigint) FROM bot_list_entries";
    assert_eq!(room.texts(row).await?, [format!("1 1.4.0 fr new 0 t {NOW}")]);
    let answers = "SELECT concat_ws(' ', rank, question, is_email, value) FROM bot_list_answers ORDER BY rank";
    assert_eq!(room.texts(answers).await?, ["1 2 f Un thème sombre", "2 3 t samira@example.net"]);
    let others = "SELECT concat_ws(' ', (SELECT count(*) FROM conversations), (SELECT count(*) FROM contacts), (SELECT count(*) FROM outbox))";
    assert_eq!(room.texts(others).await?, ["0 0 0"]);
    Ok(())
}

/// L'état et la note demandent la dernière révision vue ; le même état ne relance pas la durée de garde.
#[tokio::test]
async fn ac_p5_t16_status_and_note_refuse_a_stale_page() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let id = room.entry(list, "idée", None, now()?).await?;
    let hour = Duration::from_hours(1);
    room.status(id, 0, EntryStatus::Done, at(hour)?).await??;
    let stale = room.status(id, 0, EntryStatus::Discarded, at(hour)?).await?;
    assert!(matches!(stale, Err(ListError::Stale)), "{stale:?}");
    room.status(id, 1, EntryStatus::Done, at(hour * 2)?).await??;
    let mut conn = room.app.acquire().await?;
    let note = NoteBody::parse("Déjà demandé")?;
    bot_lists::set_note(&mut conn, &room.handle, Seen { id, revision: 1 }, Some(&note)).await?;
    let stale = bot_lists::set_note(&mut conn, &room.handle, Seen { id, revision: 1 }, None).await;
    assert!(matches!(stale, Err(ListError::Stale)), "{stale:?}");
    let kept = "SELECT concat_ws(' ', status, revision, (extract(epoch FROM status_since) * 1000000)::bigint, note) FROM bot_list_entries";
    let since = at(hour)?.as_unix_micros();
    assert_eq!(room.texts(kept).await?, [format!("done 2 {since} Déjà demandé")]);
    bot_lists::set_note(&mut conn, &room.handle, Seen { id, revision: 2 }, None).await?;
    assert_eq!(room.texts(kept).await?, [format!("done 3 {since}")]);
    let expected = [
        "bot.list.created bot_list {}",
        "bot.entry.status bot_list_entry {\"status\": \"done\", \"entries\": 1}",
        "bot.entry.noted bot_list_entry {}",
        "bot.entry.noted bot_list_entry {}",
    ];
    assert_eq!(room.audited().await?, expected, "ni nom de liste, ni note, ni réponse");
    Ok(())
}

/// Les doublons rangés suivent l'entrée gardée, jamais en chaîne ; sortis de dessous ou l'entrée gardée supprimée, ils redeviennent
/// des entrées.
#[tokio::test]
async fn ac_p5_t16_duplicates_follow_the_kept_entry() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let [a, b, c] = [
        room.entry(list, "a", None, now()?).await?,
        room.entry(list, "b", None, now()?).await?,
        room.entry(list, "c", None, now()?).await?,
    ];
    room.status(c, 0, EntryStatus::Selected, now()?).await??;
    // Une page périmée, d'un côté ou de l'autre, ne range rien.
    let stale = [room.group((a, 1), (b, 0)).await?, room.group((a, 0), (b, 1)).await?, room.delete(a, 1).await?];
    assert!(stale.iter().all(|r| matches!(r, Err(ListError::Stale))), "{stale:?}");
    room.group((a, 0), (b, 0)).await??;
    let grouped = [
        room.group((a, 1), (c, 1)).await?,
        room.group((c, 1), (a, 1)).await?,
        room.status(a, 1, EntryStatus::Done, now()?).await?,
    ];
    assert!(grouped.iter().all(|r| matches!(r, Err(ListError::Grouped))), "{grouped:?}");
    // « b » emporte « a » sous « c » : les deux prennent son état.
    room.group((b, 0), (c, 1)).await??;
    assert_eq!(room.entries().await?, ["a selected 2 c", "b selected 1 c", "c selected 1"]);
    let mut conn = room.app.acquire().await?;
    assert_eq!(bot_lists::lists(&mut conn).await?.first().map(|l| l.unread), Some(0));
    room.status(c, 1, EntryStatus::Done, now()?).await??;
    let stale = bot_lists::ungroup(&mut conn, &room.handle, Seen { id: a, revision: 2 }).await;
    assert!(matches!(stale, Err(ListError::Stale)), "{stale:?}");
    // Deux fois : la seconde ne change rien.
    for _ in 0..2 {
        bot_lists::ungroup(&mut conn, &room.handle, Seen { id: a, revision: 3 }).await?;
    }
    assert_eq!(room.entries().await?, ["a done 4", "b done 2 c", "c done 2"]);
    drop(conn);
    room.delete(c, 2).await??;
    let mut conn = room.app.acquire().await?;
    // Libéré par la base : la page qui le montrait rangé est périmée.
    assert_eq!(room.entries().await?, ["a done 4", "b done 3"]);
    let gone = [
        room.delete(c, 2).await?,
        bot_lists::ungroup(&mut conn, &room.handle, Seen { id: c, revision: 2 }).await,
        room.group((a, 4), (c, 2)).await?,
        room.status(c, 2, EntryStatus::New, now()?).await?,
    ];
    assert!(gone.iter().all(|r| matches!(r, Err(ListError::Gone))), "{gone:?}");
    let audited = room.audited().await?;
    let verbs: Vec<_> = audited.iter().filter_map(|line| line.split(' ').next()?.strip_prefix("bot.entry.")).collect();
    assert_eq!(verbs, ["status", "grouped", "grouped", "status", "ungrouped", "deleted"]);
    assert!(
        audited
            .contains(&format!("bot.entry.grouped bot_list_entry {{\"into\": \"{}\", \"entries\": 2}}", c.as_uuid())),
        "{audited:?}"
    );
    Ok(())
}

/// On ne range une entrée ni sous elle-même, ni sous celle d'une autre liste ; la base le refuse aussi.
#[tokio::test]
async fn ac_p5_t16_only_two_entries_of_one_list_are_grouped() -> R {
    let room = room().await?;
    let (ideas, words) = (room.list("Idées").await?, room.list("Mots").await?);
    let (a, b) = (room.entry(ideas, "a", None, now()?).await?, room.entry(words, "b", None, now()?).await?);
    for (duplicate, kept) in [(a, a), (a, b)] {
        let refused = room.group((duplicate, 0), (kept, 0)).await?;
        assert!(matches!(refused, Err(ListError::CannotGroup)), "{refused:?}");
        let forced = sqlx::query("UPDATE bot_list_entries SET merged_into = $2::uuid WHERE id = $1::uuid")
            .bind(duplicate.as_uuid().to_string())
            .bind(kept.as_uuid().to_string())
            .execute(&room.app)
            .await;
        assert!(forced.is_err());
    }
    assert_eq!(room.entries().await?, ["a new 0", "b new 0"]);
    Ok(())
}

/// Deux regroupements croisés au même instant : un seul passe, jamais une boucle.
#[tokio::test]
async fn ac_p5_t16_crossed_groupings_make_no_loop() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let (a, b) = (room.entry(list, "a", None, now()?).await?, room.entry(list, "b", None, now()?).await?);
    let (one, two) = tokio::join!(room.group((a, 0), (b, 0)), room.group((b, 0), (a, 0)));
    let done = [one?, two?];
    assert_eq!(done.iter().filter(|r| r.is_ok()).count(), 1, "{done:?}");
    assert!(done.iter().any(|r| matches!(r, Err(ListError::Grouped))), "{done:?}");
    // Une entrée neuve n'attend pas un geste de l'équipe en cours.
    let mut held = room.app.begin().await?;
    sqlx::query("SELECT 1 FROM bot_lists FOR NO KEY UPDATE").execute(&mut *held).await?;
    tokio::time::timeout(Duration::from_secs(5), room.entry(list, "c", None, now()?)).await??;
    Ok(())
}

/// L'email part 24 mois après l'envoi, le reste de l'entrée demeure ; une entrée faite ou écartée part 36 mois après ce geste ; une
/// idée ouverte reste.
#[tokio::test]
async fn ac_p5_t16_old_emails_and_settled_entries_are_forgotten() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let mut ids = Vec::new();
    for idea in ["a ouverte", "b faite", "c écartée", "d retenue"] {
        ids.push(room.entry(list, idea, Some("samira@example.net"), now()?).await?);
    }
    let [_, b, c, d] = ids[..] else { return Err("quatre".into()) };
    let day = Duration::from_hours(24);
    room.status(b, 0, EntryStatus::Done, now()?).await??;
    room.status(c, 0, EntryStatus::Discarded, at(day)?).await??;
    room.status(d, 0, EntryStatus::Selected, now()?).await??;
    let late = room.entry(list, "e récente", Some("samira@example.net"), at(day)?).await?;
    let emails = "SELECT count(*)::text FROM bot_list_answers WHERE is_email";
    let moment = Duration::from_micros(1);
    assert_eq!(
        bot_lists::purge(&room.app, Kept::default(), at(Kept::default().list_email())?).await?,
        0,
        "24 mois pile"
    );
    // La tâche `purge_acces` s'en charge.
    assert_eq!(
        store::access_purge::purge(&room.app, Kept::default(), at(Kept::default().list_email() + moment)?).await?,
        4
    );
    assert_eq!(room.texts(emails).await?, ["1"]);
    let due =
        store::retention::due_kept(&room.app, Kept::default(), at(Kept::default().list_settled() + moment)?).await?;
    assert_eq!(due, [0, 1, 1, 0, 0], "la confirmation annonce l'email de la récente et l'idée faite");
    assert_eq!(
        bot_lists::purge(&room.app, Kept::default(), at(Kept::default().list_settled())?).await?,
        1,
        "l'email de la récente"
    );
    assert_eq!(bot_lists::purge(&room.app, Kept::default(), at(Kept::default().list_settled() + moment)?).await?, 1);
    let left = ["a ouverte new 0", "c écartée discarded 1", "d retenue selected 1", "e récente new 0"];
    assert_eq!(room.entries().await?, left);
    assert_eq!(
        bot_lists::purge(&room.app, Kept::default(), at(Kept::default().list_settled() + day + moment)?).await?,
        1
    );
    room.delete(late, 0).await??;
    assert_eq!(room.entries().await?, ["a ouverte new 0", "d retenue selected 1"]);
    // Avant le premier instant représentable plus la durée : rien à faire.
    assert_eq!(bot_lists::purge(&room.app, Kept::default(), Timestamp::from_unix_micros(0)?).await?, 0);
    Ok(())
}

/// P2-T40b : chaque durée réglée vaut pour ce qu'elle nomme.
#[tokio::test]
async fn ac_p2_t40_lists_follow_the_kept_periods() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let id = room.entry(list, "a", Some("samira@example.net"), now()?).await?;
    room.status(id, 0, EntryStatus::Done, now()?).await??;
    let kept = Lasting::from_values([0, 0, 0, 0, 1, 2, 30, 30, 0, 0])?.kept();
    let day = Duration::from_hours(24);
    assert_eq!(bot_lists::purge(&room.app, kept, at(day * 31)?).await?, 0);
    assert_eq!(bot_lists::purge(&room.app, kept, at(day * 32)?).await?, 1, "l'email, après un mois");
    assert_eq!(room.entries().await?, ["a done 1"]);
    assert_eq!(bot_lists::purge(&room.app, kept, at(day * 62)?).await?, 1, "l'idée, après deux mois");
    assert_eq!(room.entries().await?, [""; 0]);
    Ok(())
}

/// Une entrée rouverte au moment où la purge passe n'est pas supprimée : la purge laisse ce qu'un geste tient.
#[tokio::test]
async fn ac_p5_t16_purge_spares_an_entry_being_reopened() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let id = room.entry(list, "a", None, now()?).await?;
    room.status(id, 0, EntryStatus::Done, now()?).await??;
    let mut held = room.app.begin().await?;
    sqlx::query("UPDATE bot_list_entries SET status = 'new'").execute(&mut *held).await?;
    let late = at(Kept::default().list_settled() * 2)?;
    let purged =
        tokio::time::timeout(Duration::from_secs(5), bot_lists::purge(&room.app, Kept::default(), late)).await??;
    held.commit().await?;
    assert_eq!((purged, room.entries().await?), (0, vec!["a new 1".to_owned()]));
    Ok(())
}

/// D2 lit et traite les entrées ; D10 crée et archive les listes : un agent sans droit en plus ne le peut pas, un observateur ne
/// peut rien.
#[tokio::test]
async fn ac_p5_t16_who_handles_lists() -> R {
    let id = AgentId::parse("0190a8f0-0000-7000-8000-0000000000a1")?;
    let agent = testkit::active_principal(id, Role::Agent)?;
    assert_eq!(can_handle_lists(&agent)?.agent(), id);
    assert!(can_edit_bot(&agent).is_err());
    assert!(can_handle_lists(&testkit::active_principal(id, Role::Viewer)?).is_err());
    Ok(())
}

impl Room {
    async fn page(&self, asked: &Asked) -> R<(Vec<Entry>, bool)> {
        let page = bot_entries::page(&mut *self.app.acquire().await?, &self.handle, asked).await?;
        Ok((page.entries, page.more))
    }

    /// Les premières réponses de cette page.
    async fn ideas(&self, asked: &Asked) -> R<Vec<String>> {
        Ok(self.page(asked).await?.0.iter().map(idea).collect())
    }
}

fn idea(entry: &Entry) -> String {
    entry.answers.first().map(|answer| answer.value.clone()).unwrap_or_default()
}

/// L'écran lit une liste, ou toutes, de la plus récente à la plus ancienne ; un doublon rangé se lit sous l'entrée gardée.
#[tokio::test]
async fn ac_p5_t16_entries_read_newest_first() -> R {
    let room = room().await?;
    let (ideas, words) = (room.list("Idées").await?, room.list("Mots").await?);
    let day = Duration::from_hours(24);
    let kept = room.entry(ideas, "Un thème sombre", Some("samira@example.net"), now()?).await?;
    let twin = room.entry(ideas, "Mode nuit", None, at(day)?).await?;
    room.entry(words, "« Asr » mal écrit", None, at(day * 2)?).await?;
    room.status(kept, 0, EntryStatus::Selected, at(day)?).await??;
    room.group((twin, 0), (kept, 1)).await??;

    assert_eq!(room.ideas(&Asked::default()).await?, ["« Asr » mal écrit", "Un thème sombre"]);
    let one = |status| Asked { list: Some(ideas), status, ..Asked::default() };
    assert_eq!(room.ideas(&one(None)).await?, ["Un thème sombre"]);
    assert_eq!(room.ideas(&one(Some(EntryStatus::Selected))).await?, ["Un thème sombre"]);
    assert!(room.ideas(&one(Some(EntryStatus::New))).await?.is_empty());

    let mut conn = room.app.acquire().await?;
    let read = bot_entries::one(&mut conn, &room.handle, kept).await?.ok_or("gardée")?;
    assert_eq!(read.seen, Seen { id: kept, revision: 1 });
    assert_eq!((read.list, read.list_name.as_str(), read.locale.as_str()), (ideas, "Idées", "fr"));
    assert_eq!((read.at.as_str(), read.status, read.duplicates), ("2026-12-02 10:00", EntryStatus::Selected, 1));
    assert!(read.note.is_none() && read.under.is_none());
    let answers: Vec<_> = read.answers.iter().map(|a| (a.titles.len(), a.value.as_str())).collect();
    assert_eq!(answers, [(1, "Un thème sombre"), (2, "samira@example.net")]);
    let title = read.answers.first().and_then(|a| a.titles.first()).map(|(_, title)| title.as_str());
    assert_eq!(title, Some("Votre <prénom> ?"));
    let under = bot_entries::duplicates(&mut conn, &room.handle, kept).await?.entries;
    assert_eq!(under.iter().map(|e| (e.seen.id, e.under)).collect::<Vec<_>>(), [(twin, Some(kept))]);
    assert!(bot_entries::duplicates(&mut conn, &room.handle, twin).await?.entries.is_empty());
    assert!(bot_entries::one(&mut conn, &room.handle, twin).await?.is_some());
    let gone = ListEntryId::parse("0190a8f0-0000-7000-8000-000000000999")?;
    assert!(bot_entries::one(&mut conn, &room.handle, gone).await?.is_none());
    // Version caviardée depuis : les réponses restent, sans leur intitulé.
    sqlx::query("UPDATE bot_versions SET texts = '', redacted_at = now()").execute(&room.admin).await?;
    let read = bot_entries::one(&mut conn, &room.handle, kept).await?.ok_or("gardée")?;
    assert!(read.answers.len() == 2 && read.answers.iter().all(|answer| answer.titles.is_empty()));
    Ok(())
}

/// Chercher une personne (adresse, prénom écrit autrement) trouve tout ce qu'elle a envoyé, dans toutes les listes, doublons rangés
/// et listes archivées compris ; la note aussi se cherche. Un signe spécial vaut pour lui-même.
#[tokio::test]
async fn ac_p5_t16_search_finds_every_entry_of_a_person() -> R {
    let room = room().await?;
    let (ideas, words) = (room.list("Idées").await?, room.list("Mots").await?);
    let kept = room.entry(ideas, "Un thème sombre", None, now()?).await?;
    let twin = room.entry(ideas, "Aïcha : mode nuit", Some("aicha@example.net"), now()?).await?;
    let other =
        room.entry(words, "Corriger 100 % des mots", Some("aicha@example.net"), at(Duration::from_secs(1))?).await?;
    room.group((twin, 0), (kept, 0)).await??;
    let note = NoteBody::parse("Demandé à la mosquée")?;
    let mut conn = room.app.acquire().await?;
    bot_lists::set_note(&mut conn, &room.handle, Seen { id: other, revision: 0 }, Some(&note)).await?;
    bot_lists::archive(&mut conn, &room.edit, words, true, now()?).await?;
    let corrected = other;
    let (twin, other) = ("Aïcha : mode nuit", "Corriger 100 % des mots");
    for (words, found) in [
        ("AICHA@example.net", vec![other, twin]),
        ("aicha :", vec![twin]),
        ("0 %", vec![other]),
        ("mosquee", vec![other]),
        ("_", vec![]),
        ("ـ", vec![]),
        ("nuit ـ", vec![twin]),
    ] {
        let asked = Asked { words: SearchText::parse(words)?, ..Asked::default() };
        assert_eq!(room.ideas(&asked).await?, found, "{words}");
    }
    let asked = Asked { words: SearchText::parse("aicha")?, list: Some(ideas), ..Asked::default() };
    assert_eq!(room.ideas(&asked).await?, [twin]);
    // Où ranger « other » : ni elle, ni un doublon.
    for (words, list, found) in [("aicha", None, vec![]), ("sombre", None, vec!["Un thème sombre"])] {
        let asked = Asked { words: SearchText::parse(words)?, list, beside: Some(corrected), ..Asked::default() };
        assert_eq!(room.ideas(&asked).await?, found, "{words}");
    }
    Ok(())
}

/// Aucune entrée sautée ni répétée d'une page à l'autre, même envoyées au même instant.
#[tokio::test]
async fn ac_p5_t16_entries_by_pages() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    for n in 0..=limits::BOT_LIST_PAGE {
        room.entry(list, &format!("idée {n}"), None, now()?).await?;
    }
    let (first, more) = room.page(&Asked::default()).await?;
    assert_eq!((first.len(), more), (limits::BOT_LIST_PAGE, true));
    let after = first.last().map(|entry| entry.place).ok_or("dernière")?;
    assert_eq!(Place::parse(&after.code()), Some(after));
    let (rest, more) = room.page(&Asked { after: Some(after), ..Asked::default() }).await?;
    assert_eq!((rest.iter().map(idea).collect::<Vec<_>>(), more), (vec!["idée 0".to_owned()], false));
    room.delete(rest.first().ok_or("reste")?.seen.id, 0).await??;
    assert!(!room.page(&Asked::default()).await?.1, "une page pile n'a pas de suite");
    for bad in [
        "",
        "1",
        "x.0190a8f0-0000-7000-8000-000000000999",
        "1.x",
        "9223372036854775807.0190a8f0-0000-7000-8000-000000000999",
    ] {
        assert_eq!(Place::parse(bad), None, "{bad}");
    }
    Ok(())
}

/// Toujours résolu : la vraie preuve de travail a ses tests dans `domain` et `web`.
struct Easy;

impl ChallengeCrypto for Easy {
    fn mac(&self, _: &[u8]) -> [u8; 32] {
        [1; 32]
    }
    fn sha256(&self, _: &[u8]) -> [u8; 32] {
        [0; 32]
    }
}

/// Envoi public au défi `n`, depuis le bloc `from` de la version `mark`, comme la page l'écrit.
fn sent(n: u8, from: &str, path: &str, answers: &[(u32, &str)]) -> R<AdmittedEntry> {
    let submission = ListSubmission {
        locale: "fr".to_owned(),
        from: from.to_owned(),
        joined: Joined::parse(Some(path), answers.iter().map(|(id, text)| Some((*id, (*text).to_owned())))),
        trap: String::new(),
        challenge: issue([n; 16], Difficulty::default(), now()?, &Easy)?,
        solution: "0".to_owned(),
    };
    Ok(submission.admit(&Easy)?)
}

fn key(n: u8) -> R<IdempotencyKey> {
    Ok(IdempotencyKey::parse(&format!("cle-de-test-inventee-{n:03}"))?)
}

const IDEA: [(u32, &str); 2] = [(2, "Amina <b>"), (3, "Un rappel")];

/// AC-BOT-25 : une seule entrée, même renvoyée, même avec un défi déjà servi ou périmé ; ni demande, ni contact, ni email.
#[tokio::test]
async fn ac_p5_t16_list_entry_once_no_conversation() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let from = format!("{}.1.4.0.w", testkit::bot::raw_listing(&admin).await?);
    let app = as_app(&admin).await?;
    let entry = sent(1, &from, "r.r", &IDEA)?;
    assert_eq!(bot_lists::send(&app, &entry, &key(1)?, now()?).await?, Sent::Created);
    let row: (String, i64, String, String, String, i64) = sqlx::query_as(
        "SELECT list_id::text, bot_version, bot_at, locale, status, (extract(epoch FROM created_at) * 1000000)::bigint FROM bot_list_entries",
    )
    .fetch_one(&admin)
    .await?;
    let own = |text: &str| text.to_owned();
    assert_eq!(row, (own(testkit::bot::LIST), 1, own("1.4.0"), own("fr"), own("new"), NOW));
    let answers = "SELECT concat_ws(' ', rank, question, is_email, value) FROM bot_list_answers ORDER BY rank";
    let kept: Vec<String> = sqlx::query_scalar(answers).fetch_all(&admin).await?;
    assert_eq!(kept, ["1 2 f Amina <b>", "2 3 f Un rappel"]);
    // Renvoi : même défi, défi neuf, défi périmé, bot arrêté depuis.
    assert_eq!(bot_lists::send(&app, &entry, &key(1)?, now()?).await?, Sent::Replayed);
    let other = sent(2, &from, "r.r", &IDEA)?;
    assert_eq!(bot_lists::send(&app, &other, &key(1)?, at(limits::WIDGET_POW_VALIDITY)?).await?, Sent::Replayed);
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&admin).await?;
    assert_eq!(bot_lists::send(&app, &entry, &key(1)?, now()?).await?, Sent::Replayed);
    let late = at(limits::WIDGET_POW_VALIDITY + limits::IDEMPOTENCY_KEEP + Duration::from_secs(1))?;
    assert_eq!(bot_lists::send(&app, &entry, &key(1)?, late).await?, Sent::ProofExpired);
    let made: Vec<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM bot_list_entries UNION ALL SELECT count(*) FROM contact_form_challenges
         UNION ALL SELECT (SELECT count(*) FROM conversations) + (SELECT count(*) FROM contacts) + (SELECT count(*) FROM outbox)",
    )
    .fetch_all(&admin)
    .await?;
    assert_eq!(made, [1, 1, 0]);
    Ok(())
}

/// Une clé ne masque jamais un autre contenu, et une preuve ne sert qu'à une entrée.
#[tokio::test]
async fn ac_p5_t16_proof_serves_one_entry() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let from = format!("{}.1.4.0.w", testkit::bot::raw_listing(&admin).await?);
    let app = as_app(&admin).await?;
    let send = async |n: u8, k: u8, answers: &[(u32, &str)], when: Timestamp| {
        Ok::<_, Box<dyn std::error::Error>>(
            bot_lists::send(&app, &sent(n, &from, "r.r", answers)?, &key(k)?, when).await?,
        )
    };
    assert_eq!(send(1, 1, &IDEA, now()?).await?, Sent::Created);
    let other = [(2, "Amina <b>"), (3, "Un autre rappel")];
    assert_eq!(send(1, 1, &other, now()?).await?, Sent::ProofSpent, "même clé, autre contenu, même défi");
    assert_eq!(send(1, 2, &IDEA, now()?).await?, Sent::ProofSpent, "autre clé");
    assert_eq!(send(2, 2, &IDEA, at(limits::WIDGET_POW_VALIDITY)?).await?, Sent::ProofExpired, "défi échu");
    assert_eq!(send(2, 1, &other, now()?).await?, Sent::Created, "la clé seule ne reconnaît pas un renvoi");
    // Le même texte coupé autrement entre deux réponses n'est pas le même envoi.
    assert_eq!(send(3, 1, &[(2, "Amina <b>U"), (3, "n rappel")], now()?).await?, Sent::Created);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_list_entries").fetch_one(&admin).await?;
    assert_eq!(count, 3, "un refus n'écrit rien");
    Ok(())
}

/// Deux envois simultanés de même clé : une entrée, et les deux réussissent.
#[tokio::test]
async fn ac_p5_t16_concurrent_resend_one_entry() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let from = format!("{}.1.4.0.w", testkit::bot::raw_listing(&admin).await?);
    let app = as_app(&admin).await?;
    let entries = [sent(1, &from, "r.r", &IDEA)?, sent(2, &from, "r.r", &IDEA)?];
    let (key, when) = (key(1)?, now()?);
    let (a, b) =
        tokio::join!(bot_lists::send(&app, &entries[0], &key, when), bot_lists::send(&app, &entries[1], &key, when));
    let mut both = [a?, b?];
    both.sort_by_key(|sent| *sent != Sent::Created);
    assert_eq!(both, [Sent::Created, Sent::Replayed]);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_list_entries").fetch_one(&admin).await?;
    assert_eq!(count, 1);
    Ok(())
}

/// Bot arrêté, version inconnue ou remplacée depuis plus d'un jour, bloc ou réponses que le chemin n'explique pas : rien ne part.
/// Une liste archivée reçoit encore un jour, pour les pages déjà ouvertes.
#[tokio::test]
async fn ac_p5_t16_unlisted_entry_refused_whole() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let mark = testkit::bot::raw_listing(&admin).await?;
    let from = format!("{mark}.1.4.0.w");
    let app = as_app(&admin).await?;
    let send = async |n: u8, from: &str, path: &str, answers: &[(u32, &str)]| {
        Ok::<_, Box<dyn std::error::Error>>(
            bot_lists::send(&app, &sent(n, from, path, answers)?, &key(n)?, now()?).await?,
        )
    };
    assert_eq!(send(1, "0123456789abcdef.1.4.0.w", "r.r", &IDEA).await?, Sent::Unlisted, "version inconnue");
    assert_eq!(send(1, &format!("{mark}.1.3.0.w"), "r", &IDEA[..1]).await?, Sent::Unlisted, "bloc sans liste");
    assert_eq!(send(1, &from, "p.r", &IDEA).await?, Sent::Unlisted, "réponse que le chemin n'explique pas");
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&admin).await?;
    assert_eq!(send(1, &from, "r.r", &IDEA).await?, Sent::Unlisted, "bot arrêté");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&admin).await?;
    let archived = "UPDATE bot_lists SET archived_at = 'epoch'::timestamptz + $1 * interval '1 microsecond'";
    let cutoff = NOW - i64::try_from(limits::BOT_TRAIL_KEPT.as_micros())?;
    sqlx::query(archived).bind(cutoff).execute(&admin).await?;
    assert_eq!(send(1, &from, "r.r", &IDEA).await?, Sent::Unlisted, "archivée depuis un jour");
    sqlx::query(archived).bind(cutoff + 1).execute(&admin).await?;
    assert_eq!(send(1, &from, "r.r", &IDEA).await?, Sent::Created, "le même défi sert encore");
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'kb@example.org', 'A', 'agent');
         INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
         SELECT 2, 'publish', languages, texts, content_digest, sha256('deux'), '0190a8f0-0000-7000-8000-00000000000a', to_timestamp(0)
         FROM bot_versions;
         UPDATE bot_live SET version = 2",
    )
    .execute(&admin)
    .await?;
    assert_eq!(send(2, &from, "r.r", &IDEA).await?, Sent::Unlisted, "remplacée depuis plus d'un jour");
    Ok(())
}

/// La liste où range la version en ligne se signale, même le bot arrêté ; une liste presque pleine aussi, doublons compris.
#[tokio::test]
async fn ac_p5_t16_lists_say_online_and_nearly_full() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    testkit::bot::raw_listing(&admin).await?;
    let app = as_app(&admin).await?;
    let other = "0193b5f0-0000-7000-8000-0000000000d2";
    sqlx::query("INSERT INTO bot_lists (id, name, created_at) VALUES ($1::uuid, 'Mots', to_timestamp(0))")
        .bind(other)
        .execute(&admin)
        .await?;
    let fill = "INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since)
                SELECT $1::uuid, 1, '1.4.0', 'fr', to_timestamp(0), to_timestamp(0) FROM generate_series(1, $2)";
    let nearly = i32::try_from(limits::BOT_LIST_NEARLY_FULL)?;
    sqlx::query(fill).bind(other).bind(nearly - 1).execute(&admin).await?;
    let read = async || -> R<Vec<(String, bool, i64, bool)>> {
        let lists = bot_lists::lists(&mut *app.acquire().await?).await?;
        Ok(lists.iter().map(|l| (l.name.as_str().to_owned(), l.online, l.entries, l.nearly_full())).collect())
    };
    let before = [("Idées".to_owned(), true, 0, false), ("Mots".to_owned(), false, i64::from(nearly) - 1, false)];
    assert_eq!(read().await?, before);
    sqlx::query(fill).bind(other).bind(1).execute(&admin).await?;
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&admin).await?;
    let after = [("Idées".to_owned(), true, 0, false), ("Mots".to_owned(), false, i64::from(nearly), true)];
    assert_eq!(read().await?, after);
    // Archivée, elle refuse déjà. Une version illisible ne ferme pas l'écran.
    sqlx::query("UPDATE bot_lists SET archived_at = now() WHERE id = $1::uuid").bind(other).execute(&admin).await?;
    sqlx::query("ALTER TABLE bot_versions DISABLE TRIGGER USER").execute(&admin).await?;
    sqlx::query("UPDATE bot_versions SET texts = 'abîmé'").execute(&admin).await?;
    let after = [("Idées".to_owned(), false, 0, false), ("Mots".to_owned(), false, i64::from(nearly), false)];
    assert_eq!(read().await?, after);
    let names = bot_lists::names(&mut *app.acquire().await?).await?;
    let mut names: Vec<_> = names.iter().map(|(id, name)| (id.as_uuid().to_string(), name.as_str())).collect();
    names.sort_unstable();
    assert_eq!(names, [(testkit::bot::LIST.to_owned(), "Idées"), (other.to_owned(), "Mots")]);
    Ok(())
}

/// Une liste pleine refuse, l'autre reçoit encore.
#[tokio::test]
async fn ac_p5_t16_full_list_refuses() -> R {
    let (admin, _db) = testkit::db::fresh().await?;
    let from = format!("{}.1.4.0.w", testkit::bot::raw_listing(&admin).await?);
    let app = as_app(&admin).await?;
    let other = "0193b5f0-0000-7000-8000-0000000000d2";
    sqlx::query("INSERT INTO bot_lists (id, name, created_at) VALUES ($1::uuid, 'Mots', to_timestamp(0))")
        .bind(other)
        .execute(&admin)
        .await?;
    let fill = "INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since)
                SELECT $1::uuid, 1, '1.4.0', 'fr', to_timestamp(0), to_timestamp(0) FROM generate_series(1, $2)";
    let max = i32::try_from(limits::BOT_LIST_ENTRIES_MAX)?;
    for (list, count) in [(other, 10), (testkit::bot::LIST, max - 1)] {
        sqlx::query(fill).bind(list).bind(count).execute(&admin).await?;
    }
    let last = sent(1, &from, "r.r", &IDEA)?;
    assert_eq!(bot_lists::send(&app, &last, &key(1)?, now()?).await?, Sent::Created, "la dernière place");
    let over = sent(2, &from, "r.r", &IDEA)?;
    assert_eq!(bot_lists::send(&app, &over, &key(2)?, now()?).await?, Sent::Full);
    assert_eq!(bot_lists::send(&app, &last, &key(1)?, now()?).await?, Sent::Replayed);
    Ok(())
}

/// Une entrée donne une demande, une seule, au nom de la personne et sans accusé ; deux personnes de la même idée en ont chacune une.
#[tokio::test]
async fn ac_p5_t16_entry_becomes_request_once() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let kept = room.entry(list, "Un thème sombre pour l'écran", Some("samira@example.net"), now()?).await?;
    let twin = room.entry(list, "Mode nuit", Some("yusuf@example.net"), now()?).await?;
    let silent = room.entry(list, "Sans adresse", None, now()?).await?;
    room.group((twin, 0), (kept, 0)).await??;
    let mailbox = EmailAddress::parse("support@example.org")?;
    let later = at(Duration::from_hours(48))?;
    let ask = async |id, revision| -> R<Result<ConversationNumber, ListError>> {
        let mut conn = room.app.acquire().await?;
        Ok(bot_lists::request(&mut conn, &room.handle, Seen { id, revision }, &mailbox, later).await)
    };
    assert!(matches!(ask(kept, 4).await?, Err(ListError::Stale)));
    assert!(matches!(ask(silent, 0).await?, Err(ListError::CannotAsk)));
    let count = async || -> R<i64> {
        Ok(sqlx::query_scalar("SELECT count(*) FROM conversations").fetch_one(&room.admin).await?)
    };
    assert_eq!(count().await?, 0);
    let number = ask(kept, 0).await??;
    assert_eq!(ask(kept, 0).await??, number, "la même, depuis une page périmée aussi");
    let other = ask(twin, 1).await??;
    assert!(other != number && count().await? == 2);
    let opened: (String, String, String, Option<String>, i64) = sqlx::query_as(
        "SELECT c.channel::text, k.unverified_email::text, m.body_text, c.assignee_id::text,
                (extract(epoch FROM m.created_at) * 1000000)::bigint
         FROM conversations c JOIN contacts k ON k.id = c.contact_id JOIN messages m ON m.conversation_id = c.id
         WHERE c.number = $1",
    )
    .bind(number.to_text(&ConversationPrefix::parse("WS")?).trim_start_matches("WS-").parse::<i64>()?)
    .fetch_one(&room.admin)
    .await?;
    let said = ("widget".to_owned(), "samira@example.net".to_owned(), "Un thème sombre pour l'écran".to_owned());
    assert_eq!(opened, (said.0, said.1, said.2, None, later.as_unix_micros()));
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&room.admin).await?;
    let known: i64 = sqlx::query_scalar("SELECT count(*) FROM contact_emails").fetch_one(&room.admin).await?;
    assert_eq!((outbox, known), (0, 0), "ni accusé, ni adresse vérifiée");
    let mut conn = room.app.acquire().await?;
    let read = bot_entries::one(&mut conn, &room.handle, kept).await?.ok_or("gardée")?;
    assert_eq!((read.request, read.seen.revision, read.answerable), (Some(number), 1, true));
    assert_eq!(read.status, EntryStatus::New);
    let read = bot_entries::one(&mut conn, &room.handle, silent).await?.ok_or("muette")?;
    assert_eq!((read.request, read.answerable), (None, false));
    let audited: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action = 'bot.entry.requested'")
            .fetch_all(&room.admin)
            .await?;
    assert_eq!(audited.len(), 2);
    Ok(())
}

/// Deux agents au même instant : la même demande. Une seconde adresse se lit dans le texte.
#[tokio::test]
async fn ac_p5_t16_two_agents_one_request() -> R {
    let room = room().await?;
    let list = room.list("Idées").await?;
    let id = room.entry(list, "Un thème sombre", Some("samira@example.net"), now()?).await?;
    sqlx::query(
        "INSERT INTO bot_list_answers (entry_id, rank, question, value, is_email)
         SELECT entry_id, max(rank) + 1, max(question) + 1, 'samira@example.org', true FROM bot_list_answers
         WHERE entry_id = $1::uuid GROUP BY entry_id",
    )
    .bind(id.as_uuid().to_string())
    .execute(&room.admin)
    .await?;
    let (mailbox, now) = (EmailAddress::parse("support@example.org")?, now()?);
    let (mut one, mut two) = (room.app.acquire().await?, room.app.acquire().await?);
    let seen = || Seen { id, revision: 0 };
    let (one, two) = tokio::join!(
        bot_lists::request(&mut one, &room.handle, seen(), &mailbox, now),
        bot_lists::request(&mut two, &room.handle, seen(), &mailbox, now),
    );
    assert_eq!(one?, two?);
    let opened: Vec<(String, String)> = sqlx::query_as(
        "SELECT k.unverified_email::text, m.body_text FROM conversations c JOIN contacts k ON k.id = c.contact_id
         JOIN messages m ON m.conversation_id = c.id",
    )
    .fetch_all(&room.admin)
    .await?;
    let [(email, text)] = opened.as_slice() else { return Err(format!("{opened:?}").into()) };
    assert_eq!(email, "samira@example.net");
    assert!(text.contains("Un thème sombre") && text.contains("samira@example.org"), "{text}");
    Ok(())
}

/// L'export reprend la recherche, sans pages ; trop d'entrées : rien, plutôt qu'une partie.
#[tokio::test]
async fn ac_p5_t16_export_is_whole_or_nothing() -> R {
    let room = room().await?;
    let (ideas, words) = (room.list("Idées").await?, room.list("Mots").await?);
    let kept = room.entry(ideas, "Un thème sombre", Some("samira@example.net"), now()?).await?;
    let twin = room.entry(ideas, "Mode nuit", None, now()?).await?;
    room.entry(words, "« Asr » mal écrit", None, at(Duration::from_secs(1))?).await?;
    room.group((twin, 0), (kept, 0)).await??;
    let asked = |list, words| -> R<Asked> { Ok(Asked { list, words: SearchText::parse(words)?, ..Asked::default() }) };
    let export = async |asked: &Asked| -> R<Option<Vec<Line>>> {
        room.sign().await?;
        let token = ReauthTokenHash::of(&TOKEN, ReauthPurpose::ExportLists);
        let key = ExportKey { session: &SessionHash::of_token(&SESSION), token: &token };
        Ok(bot_lists::export(&mut *room.app.acquire().await?, &room.handle, asked, key, now()?).await?)
    };
    let lines = export(&asked(Some(ideas), "")?).await?.ok_or("trop")?;
    let read: Vec<_> = lines.iter().map(|l| (l.text.as_str(), l.email.as_str(), l.duplicates)).collect();
    assert_eq!(read, [("Un thème sombre", "samira@example.net", 1)]);
    assert_eq!(export(&asked(None, "")?).await?.map(|l| l.len()), Some(2));
    assert_eq!(export(&asked(None, "ـ")?).await?.map(|l| l.len()), Some(0));
    sqlx::query(
        "INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since)
         SELECT $1::uuid, 1, '1.4.0', 'fr', now(), now() FROM generate_series(1, $2)",
    )
    .bind(words.as_uuid().to_string())
    .bind(i32::try_from(limits::BOT_LIST_EXPORT_MAX)? - 1)
    .execute(&room.admin)
    .await?;
    let many = export(&asked(Some(words), "")?).await?;
    assert_eq!(many.map(|l| l.len()), Some(limits::BOT_LIST_EXPORT_MAX), "pile la limite");
    assert!(export(&asked(None, "")?).await?.is_none());
    let found = export(&asked(Some(ideas), "mode")?).await?.ok_or("trop")?;
    assert_eq!(found.iter().map(|l| l.grouped).collect::<Vec<_>>(), [true], "un doublon rangé se dit");
    assert!(lines.iter().all(|l| !l.grouped));
    let logged: Vec<(Option<String>, String)> = sqlx::query_as(
        "SELECT target, details::text FROM audit.audit_log WHERE action = 'bot.lists.exported' ORDER BY seq",
    )
    .fetch_all(&room.admin)
    .await?;
    // Une ligne par fichier, avec sa liste s'il n'y en a qu'une ; aucune pour l'export refusé.
    let read: Vec<_> = logged.iter().map(|(list, said)| (list.is_some(), said.as_str())).collect();
    let many = format!("{{\"entries\": {}}}", limits::BOT_LIST_EXPORT_MAX);
    let one = r#"{"entries": 1}"#;
    assert_eq!(
        read,
        [(true, one), (false, r#"{"entries": 2}"#), (false, r#"{"entries": 0}"#), (true, &many), (true, one)]
    );
    assert!(
        logged.first().and_then(|(list, _)| list.as_ref()).is_some_and(|l| l.contains(&ideas.as_uuid().to_string()))
    );
    // Des notes qui font pile la limite, puis un octet de trop.
    let heavy = room.list("Lourde").await?;
    let note = limits::BOT_LIST_EXPORT_MAX_BYTES / 2048;
    sqlx::query(
        "INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since, note)
         SELECT $1::uuid, 1, '1.4.0', 'fr', now(), now(), repeat('a', $2) FROM generate_series(1, 2048)",
    )
    .bind(heavy.as_uuid().to_string())
    .bind(i32::try_from(note)?)
    .execute(&room.admin)
    .await?;
    let full = export(&asked(Some(heavy), "")?).await?;
    assert_eq!(full.map(|l| l.len()), Some(2048));
    room.entry(heavy, "a", None, now()?).await?;
    assert!(export(&asked(Some(heavy), "")?).await?.is_none());
    // Refusé faute de place, l'export n'a pas pris la clé ; elle sert ensuite une fois, et une seule.
    let (session, token) = (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::ExportLists));
    let (key, one) = (ExportKey { session: &session, token: &token }, asked(Some(ideas), "")?);
    let mut conn = room.app.acquire().await?;
    assert!(bot_lists::export(&mut conn, &room.handle, &one, key, now()?).await?.is_some());
    let again = bot_lists::export(&mut conn, &room.handle, &one, key, now()?).await;
    assert!(matches!(again, Err(ListError::Reauth)));
    Ok(())
}
