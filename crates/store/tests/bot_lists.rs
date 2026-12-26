//! P5-T16a (F-BOT-17, BOT §17) : listes sans demande, au rôle de l'application. Données inventées.

use std::time::Duration;

use domain::authz::{CanEditBot, CanHandleLists, can_edit_bot, can_handle_lists};
use domain::bot::graph::walk::At;
use domain::bot::graph::{AnswerKind, BlockId, FlowId};
use domain::bot::list::{EntryStatus, ListName};
use domain::note::NoteBody;
use domain::role::Role;
use domain::{AgentId, BotListId, ListEntryId, Locale, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::bot_lists::{self, ListError, NewEntry, Seen};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;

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

async fn room() -> R<Room> {
    let (admin, db) = testkit::db::fresh().await?;
    testkit::bot::raw_asking(&admin).await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Admin', 'admin') RETURNING id::text",
    )
    .fetch_one(&admin)
    .await?;
    let principal = testkit::active_principal(AgentId::parse(&id)?, Role::Admin)?;
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await?;
    Ok(Room { app, admin, edit: can_edit_bot(&principal)?, handle: can_handle_lists(&principal)?, _db: db })
}

fn name(text: &str) -> R<ListName> {
    Ok(ListName::parse(text)?)
}

impl Room {
    async fn list(&self, text: &str) -> R<BotListId> {
        Ok(bot_lists::create(&mut *self.app.acquire().await?, &self.edit, &name(text)?, now()?).await?)
    }

    async fn entry(&self, list: BotListId, idea: &str, email: Option<&str>, sent: Timestamp) -> R<ListEntryId> {
        let mut answers = vec![(BlockId::new(2)?, AnswerKind::LongText, AnswerKind::LongText.read(idea)?)];
        if let Some(email) = email {
            answers.push((BlockId::new(3)?, AnswerKind::Email, AnswerKind::Email.read(email)?));
        }
        let at = At { flow: FlowId::new(1)?, block: BlockId::new(4)?, call: None };
        let entry = NewEntry { list, version: 1, at, locale: Locale::parse("fr")?, answers: &answers };
        Ok(bot_lists::insert(&mut *self.app.acquire().await?, &entry, sent).await?)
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
    // Deux fois : la seconde ne change rien.
    for _ in 0..2 {
        bot_lists::ungroup(&mut conn, &room.handle, a).await?;
    }
    assert_eq!(room.entries().await?, ["a done 4", "b done 2 c", "c done 2"]);
    drop(conn);
    room.delete(c, 2).await??;
    let mut conn = room.app.acquire().await?;
    // Libéré par la base : la page qui le montrait rangé est périmée.
    assert_eq!(room.entries().await?, ["a done 4", "b done 3"]);
    let gone = [
        room.delete(c, 2).await?,
        bot_lists::ungroup(&mut conn, &room.handle, c).await,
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
    assert_eq!(bot_lists::purge(&room.app, at(limits::BOT_LIST_EMAIL_KEEP)?).await?, 0, "24 mois pile");
    // La tâche `purge_acces` s'en charge.
    assert_eq!(store::access_purge::purge(&room.app, at(limits::BOT_LIST_EMAIL_KEEP + moment)?).await?, 4);
    assert_eq!(room.texts(emails).await?, ["1"]);
    assert_eq!(bot_lists::purge(&room.app, at(limits::BOT_LIST_SETTLED_KEEP)?).await?, 1, "l'email de la récente");
    assert_eq!(bot_lists::purge(&room.app, at(limits::BOT_LIST_SETTLED_KEEP + moment)?).await?, 1);
    let left = ["a ouverte new 0", "c écartée discarded 1", "d retenue selected 1", "e récente new 0"];
    assert_eq!(room.entries().await?, left);
    assert_eq!(bot_lists::purge(&room.app, at(limits::BOT_LIST_SETTLED_KEEP + day + moment)?).await?, 1);
    room.delete(late, 0).await??;
    assert_eq!(room.entries().await?, ["a ouverte new 0", "d retenue selected 1"]);
    // Avant le premier instant représentable plus la durée : rien à faire.
    assert_eq!(bot_lists::purge(&room.app, Timestamp::from_unix_micros(0)?).await?, 0);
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
    let late = at(limits::BOT_LIST_SETTLED_KEEP * 2)?;
    let purged = tokio::time::timeout(Duration::from_secs(5), bot_lists::purge(&room.app, late)).await??;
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
