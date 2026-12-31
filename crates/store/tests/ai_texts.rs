//! P6-T3 (migration 0205) : textes que l'IA écrit pour un agent, ici la traduction d'un message reçu. Rôle de l'application, données
//! inventées.

use domain::ai_run::{Reason, Usage};
use domain::authz::{CanReply, can_reply};
use domain::role::Role;
use domain::{AgentId, ConversationId, Locale, MessageId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ai_runs::{self, Asked, Plan};
use store::ai_texts::{self, Job, State, Text, ask_message, claim, finish, interrupt, of_messages, purge, wanted};
use store::conversation::RepoError;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_121_600_000_000;
const WORST: Usage = Usage { calls: 1, input_tokens: 24_000, output_tokens: 3_000 };
const PLAN: Plan<'static> = Plan { model: "modele-essai", rules_version: 1, worst: WORST };

fn at(secs: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + secs * 1_000_000)?)
}

struct Bench {
    /// Superutilisateur : prépare et relit.
    pool: PgPool,
    /// Le rôle de l'application.
    app: PgPool,
    cap: CanReply,
    conversation: ConversationId,
    message: MessageId,
    _db: testkit::db::TestDb,
}

async fn bench() -> R<Bench> {
    let (pool, db) = testkit::db::fresh().await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('aisha@example.org', 'Aïsha', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let cap = can_reply(&testkit::active_principal(AgentId::parse(&id)?, Role::Agent)?)?;
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let (conversation, message) = request(&pool, "nadia").await?;
    Ok(Bench { pool, app, cap, conversation, message, _db: db })
}

/// Une demande de `name`, avec un message reçu.
async fn request(pool: &PgPool, name: &str) -> R<(ConversationId, MessageId)> {
    let (conversation, message): (String, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT $1 || '@example.net', id FROM c),
              r AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT id, 'email', 'open', now() FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text)
         SELECT id, 'inbound', contact_id, 'La pantalla > cité', 'La pantalla está negra' FROM r
         RETURNING conversation_id::text, id::text",
    )
    .bind(name)
    .fetch_one(pool)
    .await?;
    Ok((ConversationId::parse(&conversation)?, MessageId::parse(&message)?))
}

impl Bench {
    async fn asked(&self, lang: &str, secs: i64) -> R<Asked> {
        let place = (self.conversation, self.message);
        Ok(ask_message(&self.app, &self.cap, place, Locale::parse(lang)?, at(secs)?).await?)
    }

    async fn taken(&self, secs: i64) -> R<Job> {
        Ok(claim(&mut *self.app.acquire().await?, PLAN, at(secs)?).await?.ok_or("rien à faire")?)
    }

    async fn done(&self, job: &Job, outcome: Result<&Text, Reason>, used: Usage, secs: i64) -> R<bool> {
        Ok(finish(&mut *self.app.acquire().await?, job.id, outcome, used, at(secs)?).await?)
    }

    async fn seen(&self, lang: &str) -> R<Vec<(String, State)>> {
        let mut conn = self.app.acquire().await?;
        Ok(of_messages(&mut conn, &self.cap, self.conversation, Locale::parse(lang)?).await?)
    }

    fn at_message(&self, state: State) -> Vec<(String, State)> {
        vec![(self.message.to_string(), state)]
    }
}

fn text(body: &str) -> Text {
    Text { body: body.to_owned(), cut: true, numbers_differ: true }
}

/// Du clic à la traduction : l'attente, le passage, le texte ; l'original ne change pas ; une langue ne montre pas l'autre.
#[tokio::test]
async fn ac_p6_t3_original_always_kept() -> R {
    let b = bench().await?;
    let whole = "SELECT md5(string_agg(m::text, '')) FROM messages m";
    let before: String = sqlx::query_scalar(whole).fetch_one(&b.pool).await?;
    assert_eq!(b.seen("fr").await?, []);
    assert_eq!(b.asked("fr", 0).await?, Asked::Queued);
    assert_eq!(b.asked("fr", 1).await?, Asked::Already, "un collègue l'a déjà demandée");
    assert_eq!(b.seen("fr").await?, b.at_message(State::Waiting));
    let job = b.taken(2).await?;
    assert_eq!(
        format!("{job:?}"),
        format!("Job({}, 23 octets)", job.id.as_uuid()),
        "ni message ni nom dans un journal"
    );
    assert_eq!((job.text.as_str(), job.lang), ("La pantalla está negra", Locale::parse("fr")?));
    assert_eq!((&job.names, &job.addresses), (&vec!["nadia".to_owned()], &vec!["nadia@example.net".to_owned()]));
    assert_eq!(b.seen("fr").await?, b.at_message(State::Running));
    assert!(b.done(&job, Ok(&text("L'écran est noir")), WORST, 3).await?);
    assert_eq!(b.seen("fr").await?, b.at_message(State::Written(text("L'écran est noir"))));
    assert_eq!(b.seen("en").await?, []);
    assert!(!b.done(&job, Err(Reason::Refused), WORST, 4).await?, "déjà fini");
    // Écrite, elle n'est pas refaite : un échec ne la remplace jamais. Un échec, lui, se redemande.
    assert_eq!(b.asked("fr", 5).await?, Asked::Already);
    assert_eq!(b.asked("en", 5).await?, Asked::Queued);
    let failed = b.taken(6).await?;
    assert!(b.done(&failed, Err(Reason::Refused), WORST, 7).await?);
    assert_eq!(b.seen("en").await?, b.at_message(State::Nothing(Reason::Refused)));
    assert_eq!(b.asked("en", 8).await?, Asked::Queued);
    assert_eq!(b.seen("en").await?, b.at_message(State::Waiting));
    let after: String = sqlx::query_scalar(whole).fetch_one(&b.pool).await?;
    assert_eq!(before, after);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&b.pool).await?;
    assert_eq!(left, 0);
    Ok(())
}

/// Seul un message reçu, de cette demande, se traduit ; une personne effacée n'est plus lue.
#[tokio::test]
async fn ac_p6_t3_only_a_received_message_of_the_request() -> R {
    let b = bench().await?;
    let (other, _) = request(&b.pool, "omar").await?;
    let fr = Locale::parse("fr")?;
    let refused = async |place| ask_message(&b.app, &b.cap, place, fr, at(0)?).await.map_err(Into::into);
    let failed: R<Asked> = refused((other, b.message)).await;
    assert!(failed.is_err_and(|e| matches!(e.downcast_ref(), Some(RepoError::NotFound))));
    let note: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text)
         SELECT $1::uuid, 'internal_note', id, 'Note' FROM agents RETURNING id::text",
    )
    .bind(b.conversation.to_string())
    .fetch_one(&b.pool)
    .await?;
    let failed: R<Asked> = refused((b.conversation, MessageId::parse(&note)?)).await;
    assert!(failed.is_err_and(|e| matches!(e.downcast_ref(), Some(RepoError::NotFound))));
    Ok(())
}

/// Trop de demandes en attente : la suivante attendra, sans rien ajouter.
#[tokio::test]
async fn ac_p6_t3_queue_is_bounded() -> R {
    let b = bench().await?;
    for i in 0..limits::AI_RUNS_OPEN_MAX {
        let (conversation, message) = request(&b.pool, &format!("contact{i}")).await?;
        let asked = ask_message(&b.app, &b.cap, (conversation, message), Locale::parse("fr")?, at(0)?).await?;
        assert_eq!(asked, Asked::Queued);
    }
    assert_eq!(b.asked("fr", 1).await?, Asked::Full);
    let waiting: (String, String) =
        sqlx::query_as("SELECT conversation_id::text, message_id::text FROM ai_texts LIMIT 1")
            .fetch_one(&b.pool)
            .await?;
    let place = (ConversationId::parse(&waiting.0)?, MessageId::parse(&waiting.1)?);
    let again = ask_message(&b.app, &b.cap, place, Locale::parse("fr")?, at(1)?).await?;
    assert_eq!(again, Asked::Already, "déjà en attente : la file pleine ne le cache pas");
    assert_eq!(b.seen("fr").await?, []);
    Ok(())
}

/// La dépense compte dans le budget du jour : le pire au départ, puis la vraie. En attente, elle fait passer un essai après.
#[tokio::test]
async fn ac_p6_t3_translation_spends_the_same_budget() -> R {
    let b = bench().await?;
    let spent = async |secs| -> R<Usage> { Ok(ai_runs::spent(&mut *b.app.acquire().await?, at(secs)?).await?) };
    let waiting = async || -> R<bool> { Ok(ai_runs::waiting(&mut *b.app.acquire().await?).await?) };
    assert!(!waiting().await?);
    b.asked("fr", 0).await?;
    assert!(waiting().await?);
    assert_eq!(spent(0).await?, Usage::default());
    let job = b.taken(1).await?;
    assert!(!waiting().await?);
    assert_eq!(spent(1).await?, WORST);
    let used = Usage { calls: 1, input_tokens: 700, output_tokens: 90 };
    b.done(&job, Ok(&text("L'écran est noir")), used, 2).await?;
    assert_eq!(spent(2).await?, used);
    Ok(())
}

/// L'IA éteinte ou le passage fini : le modèle s'arrête. Un arrêt du service laisse la dépense au pire et rend la main.
#[tokio::test]
async fn ac_p6_t3_translation_stops_when_unwanted() -> R {
    let b = bench().await?;
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&b.pool).await?;
    b.asked("fr", 0).await?;
    let job = b.taken(1).await?;
    let still = async || -> R<bool> { Ok(wanted(&mut *b.app.acquire().await?, job.id).await?) };
    assert!(still().await?);
    sqlx::query("UPDATE service_settings SET ai_on = false").execute(&b.pool).await?;
    assert!(!still().await?);
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&b.pool).await?;
    assert_eq!(interrupt(&mut *b.app.acquire().await?, at(2)?).await?, 1);
    assert_eq!(interrupt(&mut *b.app.acquire().await?, at(2)?).await?, 0);
    assert!(!still().await?);
    assert_eq!(b.seen("fr").await?, b.at_message(State::Nothing(Reason::Interrupted)));
    assert_eq!(ai_runs::spent(&mut *b.app.acquire().await?, at(3)?).await?, WORST);
    Ok(())
}

/// Un texte part au bout de trente jours, une demande jamais prise au bout d'un jour.
#[tokio::test]
async fn ac_p6_t3_translation_is_forgotten() -> R {
    let b = bench().await?;
    b.asked("fr", 0).await?;
    let job = b.taken(0).await?;
    b.done(&job, Ok(&text("L'écran est noir")), WORST, 1).await?;
    b.asked("en", 0).await?;
    let open = i64::try_from(limits::AI_RUN_OPEN_MAX_AGE.as_secs())?;
    let kept = i64::try_from(limits::DRAFT_KEEP.as_secs())?;
    assert_eq!(purge(&b.app, at(open)?).await?, 0);
    assert_eq!(purge(&b.app, at(open + 1)?).await?, 1);
    assert_eq!(b.seen("en").await?, []);
    assert_eq!(purge(&b.app, at(kept)?).await?, 0);
    assert_eq!(purge(&b.app, at(kept + 1)?).await?, 1);
    assert_eq!(b.seen("fr").await?, []);
    Ok(())
}

/// Ce qui passe dans un journal ne dit rien du texte.
#[test]
fn ac_p6_t3_debug_says_no_text() {
    assert_eq!(format!("{:?}", text("L'écran est noir")), "Text(17 octets)");
}

/// L'effacement de la personne emporte ses traductions, et plus rien ne se note ni ne se demande.
#[tokio::test]
async fn ac_p6_t3_erased_contact_loses_the_translations() -> R {
    let b = bench().await?;
    b.asked("fr", 0).await?;
    let job = b.taken(1).await?;
    sqlx::raw_sql(
        "BEGIN; INSERT INTO contact_erasures (contact_id, erased_at) SELECT id, now() FROM contacts;
         UPDATE contacts SET erased_at = now(), display_name = NULL; COMMIT;",
    )
    .execute(&b.pool)
    .await?;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_texts").fetch_one(&b.pool).await?;
    assert_eq!(left, 0);
    assert!(!b.done(&job, Ok(&text("L'écran est noir")), WORST, 2).await?);
    let place = (b.conversation, b.message);
    let again = ai_texts::ask_message(&b.app, &b.cap, place, Locale::parse("fr")?, at(3)?).await;
    assert!(matches!(again, Err(RepoError::Erased)), "{again:?}");
    Ok(())
}
