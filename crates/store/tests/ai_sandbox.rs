//! P6-T7 : essais de l'IA (`store::ai_sandbox`), au rôle de l'application. Questions inventées.

use domain::ai_run::{Proposal, Reason, SandboxQuestion, Usage};
use domain::article::ArticleVersion;
use domain::authz::{CanChangeSettings, can_change_settings};
use domain::role::Role;
use domain::source::SourceId;
use domain::{AgentId, ArticleId, BulletinId, Locale, ResponseId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ai_runs::{self, Cited, Plan};
use store::ai_sandbox::{Card, Job, Latest, State, Tried, ask, claim, finish, interrupt, latest, purge};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 1er décembre 2026, 10 h 40 UTC.
const NOW: i64 = 1_796_121_600_000_000;
const WORST: Usage = Usage { calls: 3, input_tokens: 54_000, output_tokens: 6_060 };
const PLAN: Plan<'static> = Plan { model: "modele-essai", rules_version: 2, worst: WORST };
const ID: &str = "0190a8f0-0000-7000-8000-000000000001";

fn at(secs: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + secs * 1_000_000)?)
}

struct Bench {
    /// Superutilisateur : relit.
    pool: PgPool,
    /// Le rôle de l'application.
    app: PgPool,
    _db: testkit::db::TestDb,
}

async fn bench() -> R<Bench> {
    let (pool, db) = testkit::db::fresh().await?;
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;
    Ok(Bench { pool, app, _db: db })
}

impl Bench {
    async fn admin(&self, name: &str) -> R<CanChangeSettings> {
        let id: String = sqlx::query_scalar(
            "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', $1, 'admin') RETURNING id::text",
        )
        .bind(name)
        .fetch_one(&self.pool)
        .await?;
        Ok(can_change_settings(&testkit::active_principal(AgentId::parse(&id)?, Role::Admin)?)?)
    }

    async fn asked(&self, cap: &CanChangeSettings, question: &str, secs: i64) -> R<bool> {
        let question = SandboxQuestion::parse(question)?;
        Ok(ask(&mut *self.app.acquire().await?, cap, &question, &Locale::parse("ar")?, at(secs)?).await?)
    }

    async fn taken(&self, secs: i64) -> R<Option<Job>> {
        Ok(claim(&mut *self.app.acquire().await?, PLAN, at(secs)?).await?)
    }

    async fn done(&self, job: &Job, tried: &Tried, used: Usage) -> R<bool> {
        Ok(finish(&mut *self.app.acquire().await?, job.id, tried, used, at(60)?).await?)
    }

    async fn seen(&self, cap: &CanChangeSettings) -> R<Option<Latest>> {
        Ok(latest(&mut *self.app.acquire().await?, cap).await?)
    }

    async fn spent(&self, secs: i64) -> R<Usage> {
        Ok(ai_runs::spent(&mut *self.app.acquire().await?, at(secs)?).await?)
    }
}

fn cards() -> R<Vec<Card>> {
    let article = |section| -> R<SourceId> {
        Ok(SourceId::Article { id: ArticleId::parse(ID)?, version: ArticleVersion::new(4)?, section })
    };
    let one = |source, title: &str, cited| Card { card: Cited { source, title: title.to_owned() }, cited };
    Ok(vec![
        one(SourceId::Response(ResponseId::parse(ID)?), "Écran noir", true),
        one(article(Some(2))?, "Guide › Écran", false),
        one(article(None)?, "Guide", false),
        one(SourceId::Bulletin(BulletinId::parse(ID)?), "Incident", true),
    ])
}

fn answered() -> R<Tried> {
    Ok(Tried {
        outcome: Ok((Proposal::Answer, "Débranchez l'écran, Yacine.".to_owned())),
        failed_check: None,
        masked: Some("Je suis [PERSONNE_1]".to_owned()),
        question_cut: true,
        sent: Some("consignes\n\nsujet: ecran-noir".to_owned()),
        raw: None,
        cards: cards()?,
    })
}

/// AC-AI-1 : de la question au résultat, rien d'autre que l'essai et une ligne d'audit sans la question.
#[tokio::test]
async fn ac_p6_t7_trial_from_the_question_to_the_result() -> R {
    let b = bench().await?;
    let (amina, bilal) = (b.admin("amina").await?, b.admin("bilal").await?);
    assert_eq!(b.seen(&amina).await?, None);
    assert!(b.asked(&amina, "Mon écran est noir", 0).await?);
    assert!(!b.asked(&amina, "Une autre", 1).await?, "un essai à la fois par personne");
    assert_eq!(b.seen(&amina).await?.map(|l| l.state), Some(State::Waiting));
    assert_eq!(b.spent(0).await?, Usage::default());

    let job = b.taken(2).await?.ok_or("essai")?;
    assert_eq!((job.question.as_str(), job.lang.as_str()), ("Mon écran est noir", "ar"));
    assert_eq!(b.seen(&amina).await?.map(|l| l.state), Some(State::Running));
    assert_eq!(b.spent(2).await?, WORST, "le pire compte dès le départ, avec les brouillons");
    assert!(b.taken(3).await?.is_none());

    let used = Usage { calls: 2, input_tokens: 900, output_tokens: 80 };
    assert!(b.done(&job, &answered()?, used).await?);
    assert!(!b.done(&job, &answered()?, used).await?, "fini une fois");
    let seen = b.seen(&amina).await?.ok_or("essai")?;
    assert_eq!((seen.state, seen.used, seen.lang.as_str()), (State::Done(answered()?), used, "ar"));
    assert_eq!(b.spent(60).await?, used);
    assert_eq!(b.seen(&bilal).await?, None, "l'essai d'une autre personne ne se voit pas");
    assert!(b.asked(&amina, "Une autre", 90).await? && b.asked(&bilal, "Salam", 91).await?);

    let trace: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT action, details::text, target FROM audit.audit_log ORDER BY seq")
            .fetch_all(&b.pool)
            .await?;
    assert_eq!(trace, vec![("settings.ai_tried".to_owned(), "{}".to_owned(), None); 3]);
    let others: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM conversations) + (SELECT count(*) FROM messages) + (SELECT count(*) FROM outbox)
              + (SELECT count(*) FROM bot_stats_daily) + (SELECT count(*) FROM ai_runs)",
    )
    .fetch_one(&b.pool)
    .await?;
    assert_eq!(others, 0);
    Ok(())
}

/// Un refus garde le numéro de la vérification et le texte refusé ; une question proposée se relit comme une question.
#[tokio::test]
async fn ac_p6_t7_refusal_keeps_its_check() -> R {
    let b = bench().await?;
    let amina = b.admin("amina").await?;
    let refused = Tried {
        outcome: Err(Reason::Refused),
        failed_check: Some(12),
        masked: None,
        question_cut: false,
        sent: None,
        raw: Some("Nous avons réparé".to_owned()),
        cards: Vec::new(),
    };
    let question = Tried { outcome: Ok((Proposal::Question, "Quel écran ?".to_owned())), ..answered()? };
    for (secs, tried) in [(0, refused), (100, question)] {
        b.asked(&amina, "Salam", secs).await?;
        let job = b.taken(secs).await?.ok_or("essai")?;
        assert!(b.done(&job, &tried, WORST).await?);
        assert_eq!(b.seen(&amina).await?.map(|l| l.state), Some(State::Done(tried)));
    }
    Ok(())
}

/// Un arrêt en plein essai se dit, et sa dépense au pire reste comptée ; un essai qui attend n'est pas touché.
#[tokio::test]
async fn ac_p6_t7_interrupted_trial_says_so() -> R {
    let b = bench().await?;
    let (amina, bilal) = (b.admin("amina").await?, b.admin("bilal").await?);
    b.asked(&amina, "Salam", 0).await?;
    b.taken(0).await?.ok_or("essai")?;
    b.asked(&bilal, "Salam", 1).await?;
    assert_eq!(interrupt(&mut *b.app.acquire().await?, at(5)?).await?, 1);
    let Some(State::Done(tried)) = b.seen(&amina).await?.map(|l| l.state) else { return Err("pas fini".into()) };
    assert_eq!(tried.outcome, Err(Reason::Interrupted));
    assert_eq!(b.seen(&bilal).await?.map(|l| l.state), Some(State::Waiting));
    assert_eq!(b.spent(5).await?, WORST);
    Ok(())
}

/// Oublié deux jours après son départ, ou après la demande s'il n'est jamais parti ; pas une seconde avant.
#[tokio::test]
async fn ac_p6_t7_trial_forgotten_after_two_days() -> R {
    let b = bench().await?;
    let (amina, bilal) = (b.admin("amina").await?, b.admin("bilal").await?);
    b.asked(&amina, "Salam", 0).await?;
    b.taken(10).await?.ok_or("essai")?;
    b.asked(&bilal, "Salam", 5).await?;
    let keep = i64::try_from(limits::AI_SANDBOX_KEEP.as_secs())?;
    for (secs, removed) in [(5, 0), (6, 1), (10, 0), (11, 1)] {
        assert_eq!(purge(&b.app, at(keep + secs)?).await?, removed, "{secs}");
    }
    assert_eq!(b.seen(&amina).await?, None);
    Ok(())
}

#[tokio::test]
async fn ac_p6_t7_debug_shows_no_text() -> R {
    let shown = format!("{:?} {:?}", answered()?, SandboxQuestion::parse("Yacine")?);
    assert_eq!(shown, "Tried(Ok(Answer), vérification None, 4 fiches) SandboxQuestion(6 octets)");
    Ok(())
}
