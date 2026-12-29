//! P5-T5d (F-BOT-8, BOT §13) : signalements d'un texte du bot, au rôle de l'application. Données inventées.

use std::time::Duration;

use domain::authz::{CanEditBot, CanFollowBot, can_edit_bot, can_follow_bot};
use domain::bot::graph::BlockId;
use domain::bot::report::{ReportComment, ReportOutcome, ReportReason};
use domain::role::Role;
use domain::service_settings::Kept;
use domain::{AgentId, BotReportId, Locale, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::bot_reports::{self, NewReport, Report, ReportError, Settled};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;

fn at(offset: Duration) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + i64::try_from(offset.as_micros())?)?)
}

struct Room {
    /// Comme en production : les droits du rôle `app_rw`.
    app: PgPool,
    admin: PgPool,
    aicha: CanFollowBot,
    karim: CanFollowBot,
    edit: CanEditBot,
    _db: testkit::db::TestDb,
}

async fn agent(pool: &PgPool, name: &str, role: Role) -> R<domain::authz::Principal> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', $1, $2::agent_role) RETURNING id::text",
    )
    .bind(name)
    .bind(role.as_str())
    .fetch_one(pool)
    .await?;
    Ok(testkit::active_principal(AgentId::parse(&id)?, role)?)
}

async fn room() -> R<Room> {
    let (admin, db) = testkit::db::fresh().await?;
    let connect = PgPoolOptions::new().after_connect(|conn, _| {
        Box::pin(async move {
            sqlx::query("SET ROLE app_rw").execute(conn).await?;
            Ok(())
        })
    });
    let app = connect.connect_with((*admin.connect_options()).clone()).await?;
    let (aicha, karim) = (agent(&admin, "Aicha", Role::Agent).await?, agent(&admin, "Karim", Role::Agent).await?);
    let samira = agent(&admin, "Samira", Role::Admin).await?;
    let (aicha, karim) = (can_follow_bot(&aicha)?, can_follow_bot(&karim)?);
    Ok(Room { app, admin, aicha, karim, edit: can_edit_bot(&samira)?, _db: db })
}

fn report(block: u32, reason: ReportReason, comment: &str) -> R<NewReport> {
    Ok(NewReport { block: BlockId::new(block)?, version: None, reason, comment: ReportComment::parse(comment)? })
}

impl Room {
    async fn send(&self, by: &CanFollowBot, new: &NewReport, now: Timestamp) -> R<Result<BotReportId, ReportError>> {
        Ok(bot_reports::send(&mut *self.app.acquire().await?, by, new, now).await)
    }

    async fn settle(&self, id: BotReportId, outcome: ReportOutcome, now: Timestamp) -> R<Result<(), ReportError>> {
        Ok(bot_reports::settle(&mut *self.app.acquire().await?, &self.edit, id, outcome, now).await)
    }

    async fn open(&self) -> R<Vec<Report>> {
        Ok(bot_reports::open(&mut *self.app.acquire().await?, &self.karim).await?)
    }

    async fn answered(&self, to: &CanFollowBot, now: Timestamp) -> R<Vec<Report>> {
        Ok(bot_reports::answered(&mut *self.app.acquire().await?, to, now).await?)
    }
}

#[tokio::test]
async fn ac_p5_t5_dismissed_report_visible_to_author() -> R {
    let room = room().await?;
    let (first, minute) = (at(Duration::ZERO)?, Duration::from_mins(1));
    let arabic = ReportReason::Translation(Locale::parse("ar")?);
    let old = room.send(&room.aicha, &report(4, arabic, "Le menu a changé.")?, first).await??;
    let recent = room.send(&room.aicha, &report(5, ReportReason::NoAnswer, "")?, at(minute)?).await??;
    let expected = Report {
        id: old,
        block: BlockId::new(4)?,
        version: None,
        reason: arabic,
        comment: Some("Le menu a changé.".to_owned()),
        author: "Aicha".to_owned(),
        at: "2026-12-02 10:00".to_owned(),
        settled: None,
    };
    let open = room.open().await?;
    assert_eq!(open.first(), Some(&expected), "toute l'équipe les voit, le plus ancien d'abord");
    assert_eq!(open.iter().map(|r| r.id).collect::<Vec<_>>(), [old, recent]);

    room.settle(old, ReportOutcome::UpToDate, at(minute * 2)?).await??;
    assert_eq!(room.open().await?.iter().map(|r| r.id).collect::<Vec<_>>(), [recent]);
    let settled =
        Settled { outcome: ReportOutcome::UpToDate, by: "Samira".to_owned(), at: "2026-12-02 10:02".to_owned() };
    let expected = Report { settled: Some(settled), ..expected };
    assert_eq!(room.answered(&room.aicha, at(minute * 2)?).await?, [expected]);
    assert_eq!(room.answered(&room.karim, at(minute * 2)?).await?, [], "à son auteur seulement");
    let last = minute * 2 + limits::BOT_REPORT_ANSWER_SHOWN;
    assert_eq!(room.answered(&room.aicha, at(last)?).await?.len(), 1);
    assert_eq!(room.answered(&room.aicha, at(last + minute)?).await?, []);

    // Traité une fois pour toutes : la seconde personne l'apprend, la première suite reste.
    let again = room.settle(old, ReportOutcome::Fixed, at(minute * 3)?).await?;
    assert!(matches!(again, Err(ReportError::Gone)), "{again:?}");
    assert_eq!(room.answered(&room.aicha, at(minute * 3)?).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_same_report_sent_twice_counts_once() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    let (arabic, english) =
        (ReportReason::Translation(Locale::parse("ar")?), ReportReason::Translation(Locale::parse("en")?));
    let id = room.send(&room.aicha, &report(4, ReportReason::Outdated, "a")?, now).await??;
    let again = room.send(&room.aicha, &report(4, ReportReason::Outdated, "b")?, now).await?;
    assert!(matches!(again, Err(ReportError::Already)), "{again:?}");
    // Une autre personne, un autre motif, une autre langue, un autre bloc : d'autres signalements.
    room.send(&room.karim, &report(4, ReportReason::Outdated, "")?, now).await??;
    room.send(&room.aicha, &report(4, arabic, "")?, now).await??;
    room.send(&room.aicha, &report(4, english, "")?, now).await??;
    room.send(&room.aicha, &report(5, ReportReason::Outdated, "")?, now).await??;
    assert_eq!(room.open().await?.len(), 5);
    // Traité, puis encore faux : à signaler de nouveau.
    room.settle(id, ReportOutcome::Fixed, now).await??;
    room.send(&room.aicha, &report(4, ReportReason::Outdated, "encore")?, now).await??;
    assert_eq!(room.open().await?.len(), 5);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_open_reports_are_bounded() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    sqlx::query(
        "INSERT INTO bot_reports (block, reason, author_id, created_at) SELECT 1000 + n, 'outdated', $1::uuid, now() FROM generate_series(1, $2) n",
    )
    .bind(room.edit.agent().to_string())
    .bind(i32::try_from(limits::BOT_REPORTS_OPEN_MAX)? - 1)
    .execute(&room.admin)
    .await?;
    let last = room.send(&room.aicha, &report(1, ReportReason::Outdated, "")?, now).await??;
    let full = room.send(&room.karim, &report(2, ReportReason::Outdated, "")?, now).await?;
    assert!(matches!(full, Err(ReportError::Full)), "{full:?}");
    assert_eq!(room.open().await?.len(), limits::BOT_REPORTS_OPEN_MAX);
    room.settle(last, ReportOutcome::Duplicate, now).await??;
    room.send(&room.karim, &report(2, ReportReason::Outdated, "")?, now).await??;
    Ok(())
}

/// Une seule personne ne ferme pas la porte aux autres.
#[tokio::test]
async fn ac_p5_t5_open_reports_are_bounded_per_author() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    let most = u32::try_from(limits::BOT_REPORTS_OPEN_PER_AUTHOR)?;
    let mut last = None;
    for block in 1..=most {
        last = Some(room.send(&room.aicha, &report(block, ReportReason::Outdated, "")?, now).await??);
    }
    let next = report(most + 1, ReportReason::Outdated, "")?;
    let full = room.send(&room.aicha, &next, now).await?;
    assert!(matches!(full, Err(ReportError::FullForAuthor)), "{full:?}");
    room.send(&room.karim, &next, now).await??;
    room.settle(last.ok_or("aucun")?, ReportOutcome::Fixed, now).await??;
    room.send(&room.aicha, &next, now).await??;
    Ok(())
}

/// L'audit dit qui, quel bloc, quel motif et quelle suite ; jamais le commentaire.
#[tokio::test]
async fn ac_p5_t5_report_comment_never_in_the_audit() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    let id = room.send(&room.aicha, &report(4, ReportReason::NoAnswer, "phrase-secrete")?, now).await??;
    let refused = room.send(&room.aicha, &report(4, ReportReason::NoAnswer, "phrase-secrete")?, now).await?;
    assert!(refused.is_err());
    room.settle(id, ReportOutcome::Intended, now).await??;
    let lines: Vec<String> = sqlx::query_scalar(
        "SELECT to_jsonb(a)::text FROM audit.audit_log a WHERE action LIKE 'bot.report.%' ORDER BY seq",
    )
    .fetch_all(&room.admin)
    .await?;
    let [sent, settled] = lines.as_slice() else { return Err(format!("{lines:?}").into()) };
    assert!(sent.contains("bot.report.sent") && sent.contains("no_answer") && sent.contains(r#""block": 4"#), "{sent}");
    assert!(settled.contains("bot.report.settled") && settled.contains("intended"), "{settled}");
    assert!(sent.contains(&room.aicha.agent().to_string()) && settled.contains(&room.edit.agent().to_string()));
    assert!(!lines.concat().contains("phrase-secrete"), "{lines:?}");
    Ok(())
}

/// Un an après la suite donnée, le signalement et son commentaire disparaissent ; un signalement ouvert reste.
#[tokio::test]
async fn ac_p5_t5_settled_reports_are_purged() -> R {
    let room = room().await?;
    let now = at(Duration::ZERO)?;
    let id = room.send(&room.aicha, &report(4, ReportReason::Outdated, "x")?, now).await??;
    let open = room.send(&room.aicha, &report(5, ReportReason::Outdated, "y")?, now).await??;
    room.settle(id, ReportOutcome::Fixed, now).await??;
    assert_eq!(bot_reports::purge(&room.app, Kept::default().report(), at(Kept::default().report())?).await?, 0);
    // La tâche `purge_acces` s'en charge.
    let late = at(Kept::default().report() + Duration::from_micros(1))?;
    assert_eq!(store::retention::due_kept(&room.app, Kept::default(), late).await?, [0, 0, 0, 1, 0]);
    assert_eq!(store::access_purge::purge(&room.app, Kept::default(), late).await?, 1);
    let left: Vec<String> = sqlx::query_scalar("SELECT id::text FROM bot_reports").fetch_all(&room.admin).await?;
    assert_eq!(left, [open.as_uuid().to_string()]);
    assert_eq!(bot_reports::purge(&room.app, Kept::default().report(), Timestamp::from_unix_micros(0)?).await?, 0);
    Ok(())
}

/// D8 signale ; D10 traite : un agent sans droit en plus ne traite pas, un observateur ne signale pas.
#[tokio::test]
async fn ac_p5_t5_who_reports_and_who_settles() -> R {
    let id = AgentId::parse("0190a8f0-0000-7000-8000-0000000000a1")?;
    let agent = testkit::active_principal(id, Role::Agent)?;
    assert_eq!(can_follow_bot(&agent)?.agent(), id);
    assert!(can_edit_bot(&agent).is_err());
    assert!(can_follow_bot(&testkit::active_principal(id, Role::Viewer)?).is_err());
    Ok(())
}
