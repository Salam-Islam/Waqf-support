//! P6-T5b2b : la tâche qui prépare les brouillons de l'IA, avec un faux modèle. Données inventées, domaines `example.*`.

mod support;

use std::sync::Arc;
use std::time::Duration;

use ai::context::Nonce;
use ai::draft::RULES;
use ai::llm::{ChatReply, ChatRequest, LlmClient, LlmError};
use ai::profile::{Hosting, Profile};
use ai::scripted::ScriptedLlm;
use ai::summary::Summary;
use domain::ai_run::{Proposal, Reason, SandboxQuestion, Usage};
use domain::ai_topics::Topics;
use domain::authz::{CanReply, can_change_settings, can_edit_shared_responses, can_reply};
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::rights::{Extra, Extras};
use domain::role::Role;
use domain::source::{Source, SourceId};
use domain::{AgentId, ConversationId, Locale, MessageId, ResponseId, Timestamp, limits};
use jobs::ai_drafts::{Drafter, Outlet, left_out, run};
use sqlx::PgPool;
use store::ai_runs::{self, Asked, Cited, State};
use store::ai_sandbox::{self, Card, State as Trial, Tried};
use store::ai_texts;
use store::ai_topics;
use store::responses::{self, Editor, NewResponse};
use tokio::sync::Notify;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 1er décembre 2026, 10 h 40 UTC.
const NOW: i64 = 1_796_121_600_000_000;
const DAY: i64 = 86_400_000_000;
const QUESTION: &str = "Bonjour, je m'appelle Yacine, mon écran est noir depuis hier.";

/// Arrête la boucle à sa `after`-ième attente ; entre-temps, laisse le travail avancer.
struct StopAfter {
    after: u32,
    asked: Vec<Duration>,
}

impl jobs::reception::Pause for StopAfter {
    fn pause(&mut self, delay: Duration) -> impl Future<Output = bool> + Send {
        self.asked.push(delay);
        let last = self.asked.len() >= usize::try_from(self.after).unwrap_or(usize::MAX);
        async move {
            if !last {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            !last
        }
    }
}

/// Ces passages de suite, puis l'arrêt : l'attente faite pendant un passage ne finit jamais avant lui.
struct Passes {
    left: u32,
    during: bool,
}

impl jobs::reception::Pause for Passes {
    fn pause(&mut self, _delay: Duration) -> impl Future<Output = bool> + Send {
        self.during = !self.during;
        self.left -= u32::from(!self.during);
        let (during, go) = (self.during, self.left > 0);
        async move {
            if during {
                std::future::pending::<()>().await;
            }
            go
        }
    }
}

/// Un passage qui va au bout : aucune attente ne finit avant lui.
struct OnePass(bool);

impl jobs::reception::Pause for OnePass {
    fn pause(&mut self, _delay: Duration) -> impl Future<Output = bool> + Send {
        let first = std::mem::replace(&mut self.0, false);
        async move {
            if first {
                std::future::pending::<()>().await;
            }
            false
        }
    }
}

struct Bench {
    pool: PgPool,
    cap: CanReply,
    agent: AgentId,
    conversation: ConversationId,
    clock: testkit::FakeClock,
    _db: testkit::db::TestDb,
}

async fn bench() -> R<Bench> {
    let (pool, db) = testkit::db::fresh().await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('aisha@example.org', 'Aïsha', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let agent = AgentId::parse(&id)?;
    let conversation: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Zubayr') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'zubayr@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM c
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    Ok(Bench {
        cap: can_reply(&testkit::active_principal(agent, Role::Agent)?)?,
        clock: testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?),
        conversation: ConversationId::parse(&conversation)?,
        pool,
        agent,
        _db: db,
    })
}

impl Bench {
    async fn sql(&self, sql: &'static str) -> R {
        sqlx::query(sql).execute(&self.pool).await?;
        Ok(())
    }

    async fn turned_on(&self) -> R {
        self.sql("UPDATE service_settings SET ai_on = true").await
    }

    /// Une réponse publique de la bibliothèque, vérifiée il y a `age` microsecondes.
    async fn card(&self, age: i64) -> R<ResponseId> {
        let extras = Extras::from_list(&[Extra::SharedMacros]);
        let kb = can_edit_shared_responses(&testkit::active_principal_with(self.agent, Role::Agent, extras)?)?;
        let text = "Débranchez l'écran, attendez une minute, puis rebranchez-le.";
        let new = NewResponse {
            title: ResponseTitle::parse("Écran noir")?,
            scope: ResponseScope::Public,
            official: false,
            origin: Locale::parse("fr")?,
            original: Translation::new(ResponseText::parse(text, TextKind::Common, &AllowedLinks::default())?, None)?,
        };
        let at = Timestamp::from_unix_micros(NOW - age)?;
        Ok(responses::create(&mut *self.pool.acquire().await?, Editor::Kb(&kb), &new, at).await?)
    }

    /// Un message du contact, et le brouillon demandé pour lui.
    async fn asked(&self, text: &str) -> R {
        sqlx::query("UPDATE conversations SET language = 'fr'").execute(&self.pool).await?;
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, language, created_at)
             SELECT id, 'inbound', contact_id, $2, $2, 'fr', 'epoch'::timestamptz + $3 * interval '1 microsecond'
             FROM conversations WHERE id = $1::uuid",
        )
        .bind(self.conversation.to_string())
        .bind(text)
        .bind(NOW)
        .execute(&self.pool)
        .await?;
        let now = Timestamp::from_unix_micros(NOW)?;
        assert_eq!(ai_runs::ask(&self.pool, &self.cap, self.conversation, now).await?, Asked::Queued);
        Ok(())
    }

    fn drafter<C>(&self, client: C) -> Drafter<C> {
        Drafter {
            pool: self.pool.clone(),
            profile: Profile::local(),
            client,
            model: "modele-essai".to_owned(),
            allowed: AllowedLinks::default(),
            nonce: || Nonce::draw(&mut web::secret_rng()),
            recheck: Duration::from_millis(5),
            service: None,
        }
    }

    /// Un passage de la tâche, avec ces réponses du modèle ; rend les requêtes reçues.
    async fn pass(&self, replies: Vec<Result<ChatReply, LlmError>>) -> Vec<ChatRequest> {
        self.pass_with(Profile::local(), replies).await
    }

    async fn pass_with(&self, profile: Profile, replies: Vec<Result<ChatReply, LlmError>>) -> Vec<ChatRequest> {
        let drafter = Drafter { profile, ..self.drafter(ScriptedLlm::new(replies)) };
        run(&drafter, &self.clock, &mut OnePass(true)).await;
        drafter.client.requests()
    }

    async fn state(&self) -> R<Option<State>> {
        let latest = ai_runs::latest(&mut *self.pool.acquire().await?, &self.cap, self.conversation).await?;
        Ok(latest.map(|latest| latest.state))
    }

    async fn spent(&self) -> R<Usage> {
        Ok(ai_runs::spent(&mut *self.pool.acquire().await?, Timestamp::from_unix_micros(NOW)?).await?)
    }
}

fn reply(text: impl Into<String>) -> Result<ChatReply, LlmError> {
    Ok(ChatReply { text: text.into(), input_tokens: 500, output_tokens: 100 })
}

/// Le second avis : le modèle n'y voit que l'outil.
fn tool() -> Result<ChatReply, LlmError> {
    subject("outil")
}

fn subject(word: &str) -> Result<ChatReply, LlmError> {
    reply(serde_json::json!({ "avis_religieux": if word == "religion" { "oui" } else { "non" }, "sujet": if word == "religion" { "outil" } else { word } }).to_string())
}

fn chosen() -> Result<ChatReply, LlmError> {
    reply(r#"{"fiches": [1]}"#)
}

fn answer(card: ResponseId) -> Result<ChatReply, LlmError> {
    let json = serde_json::json!({
        "decision": "answer", "language": "fr",
        "answer_markdown": "Bonjour [PERSONNE_1], débranchez votre écran, attendez une minute, puis rebranchez-le.",
        "citations": [{ "source_id": card.as_uuid().to_string(), "quote": "attendez une minute, puis" }],
        "clarifying_question": null, "handoff_reason": null, "confidence": 0.8
    });
    reply(json.to_string())
}

fn asks(question: &str) -> Result<ChatReply, LlmError> {
    let json = serde_json::json!({
        "decision": "ask_clarification", "language": "fr", "answer_markdown": null, "citations": [],
        "clarifying_question": question, "handoff_reason": null, "confidence": 0.8
    });
    reply(json.to_string())
}

fn hands_over(why: &str) -> Result<ChatReply, LlmError> {
    let json = serde_json::json!({
        "decision": "handoff", "language": "fr", "answer_markdown": null, "citations": [],
        "clarifying_question": null, "handoff_reason": why, "confidence": 0.8
    });
    reply(json.to_string())
}

/// Du message au brouillon montré à l'agent : le modèle ne lit ni nom ni adresse, l'agent les retrouve, avec la fiche citée ; la
/// dépense réelle remplace le pire ; rien n'est envoyé.
#[tokio::test]
async fn ac_p6_t5_task_writes_a_draft_and_sends_nothing() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    b.asked(&format!("{QUESTION} Signé Zubayr, zubayr@example.net")).await?;
    let requests = b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    let Some(State::Written(written)) = b.state().await? else { return Err("pas de brouillon".into()) };
    assert_eq!(written.body, "Bonjour Yacine, débranchez votre écran, attendez une minute, puis rebranchez-le.");
    assert_eq!((written.proposal, written.question_cut), (Proposal::Answer, false));
    assert_eq!(written.sources, [Cited { source: SourceId::Response(card), title: "Écran noir".to_owned() }]);
    assert_eq!(b.spent().await?, Usage { calls: 4, input_tokens: 2_000, output_tokens: 400 });
    assert_eq!(requests.len(), 4);
    let messages: i64 = sqlx::query_scalar("SELECT count(*) FROM messages").fetch_one(&b.pool).await?;
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&b.pool).await?;
    assert_eq!((messages, outbox), (1, 0));
    let trace: (String, i32) = sqlx::query_as("SELECT model, rules_version FROM ai_runs").fetch_one(&b.pool).await?;
    assert_eq!(trace, ("modele-essai".to_owned(), i32::try_from(ai::draft::RULES_VERSION)?));
    Ok(())
}

/// P2-T37c : un brouillon peut citer un site réglé à l'écran, que la configuration du serveur ne permet pas.
#[tokio::test]
async fn ac_p2_t37_draft_follows_the_links_of_the_screen() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    let saved = "UPDATE service_settings SET links_version = 1, allowed_links = '{neuf.example.org/aide}'";
    sqlx::query(saved).execute(&b.pool).await?;
    let mut linked = answer(card)?;
    linked.text =
        linked.text.replace("rebranchez-le.", "rebranchez-le : [voir l'aide](https://neuf.example.org/aide).");
    b.pass(vec![tool(), chosen(), Ok(linked), tool()]).await;
    let Some(State::Written(written)) = b.state().await? else { return Err("pas de brouillon".into()) };
    assert!(written.body.contains("https://neuf.example.org/aide"), "{}", written.body);
    Ok(())
}

/// Le modèle qui note ce qu'il lit : ni le nom et l'adresse connus, ni le nom annoncé dans le message.
#[tokio::test]
async fn ac_p6_t5_task_masks_before_any_call() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.card(0).await?;
    b.asked(&format!("{QUESTION} Signé Zubayr, zubayr@example.net")).await?;
    let requests = b.pass(vec![tool(), chosen(), Err(LlmError::Timeout)]).await;
    assert_eq!(requests.len(), 3);
    for sent in requests.iter().map(ChatRequest::data) {
        assert!(sent.contains("écran est noir"), "{sent}");
        for hidden in ["Yacine", "Zubayr", "zubayr", "example.net"] {
            assert!(!sent.contains(hidden), "{hidden} : {sent}");
        }
    }
    Ok(())
}

/// L'objet de l'email qui ouvre la demande compte comme le message : le modèle le lit, masqué, et un sujet réservé qu'il est seul à dire
/// arrête tout avant le premier appel. Il ne calme jamais une garde que le message seul déclenche. Trop long, une
/// personne répond ; vide, d'une
/// demande du site ou d'un message suivant, il ne compte pas.
#[tokio::test]
async fn ac_p6_t10_task_reads_the_subject_of_an_email() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.card(0).await?;
    let quiet = "Bonjour, tout est dans le titre.";
    let (fits, long) = ("a".repeat(200), "a".repeat(201));
    for (channel, subject, text, calls) in [
        ("email", "Écran noir chez Zubayr", quiet, 2),
        ("email", "Peut-on prier assis ?", quiet, 0),
        ("email", "Question sur l'application", "Maghrib, c'est quand ?", 0),
        ("email", "  ", quiet, 2),
        ("email", "Que dit l'islam sur le porc ?", "Je vous écris depuis l'application.", 0),
        ("email", &fits, quiet, 2),
        ("email", &long, quiet, 0),
        ("widget", "Peut-on prier assis ?", quiet, 2),
    ] {
        b.sql("DELETE FROM ai_runs").await?;
        b.sql("DELETE FROM messages").await?;
        let set = "UPDATE conversations SET channel = $1::conv_channel, subject = $2";
        sqlx::query(set).bind(channel).bind(subject).execute(&b.pool).await?;
        b.asked(text).await?;
        let requests = b.pass(vec![tool(), Err(LlmError::Timeout)]).await;
        assert_eq!(requests.len(), calls, "{channel} {subject}");
        for sent in requests.iter().map(ChatRequest::data) {
            assert!(!sent.contains("Zubayr"), "{sent}");
            let read = subject.starts_with('a') || subject.starts_with('É');
            assert_eq!(sent.contains("Objet : "), read, "{channel} {subject}");
            assert!(subject.starts_with('É') || !sent.contains("Écran noir chez"), "{sent}");
        }
    }
    // Un message suivant de la même demande : l'objet du premier ne le concerne plus.
    b.sql("UPDATE conversations SET channel = 'email'").await?;
    b.sql("UPDATE messages SET created_at = created_at - interval '1 hour'").await?;
    b.asked("Mon écran est noir.").await?;
    assert_eq!(b.pass(vec![tool(), Err(LlmError::Timeout)]).await.len(), 2);
    Ok(())
}

/// Un nom que rien n'annonce dans le message (ni « je m'appelle », ni « signé »), ou écrit en minuscules : seule la fiche du
/// contact le dit. Il ne part ni au choix des fiches, ni à la rédaction, et l'agent le retrouve.
#[tokio::test]
async fn ac_p6_t9_task_masks_the_name_only_the_file_knows() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    b.asked("Mon écran est noir depuis hier, pouvez-vous aider Zubayr svp ? zubayr").await?;
    let requests = b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert_eq!(requests.len(), 4);
    for (rank, sent) in requests.iter().map(ChatRequest::data).enumerate() {
        // Le dernier appel relit la réponse proposée, pas la demande.
        assert_eq!(sent.contains("écran est noir"), rank < 3, "{sent}");
        assert!(!sent.to_lowercase().contains("zubayr"), "{sent}");
    }
    let Some(State::Written(written)) = b.state().await? else { return Err("pas de brouillon".into()) };
    assert!(written.body.starts_with("Bonjour Zubayr,"), "{}", written.body);
    Ok(())
}

/// Le modèle désobéit : heure inventée, avis religieux, compte de mosquée, lien hors liste, adresse ou repère inventés. La vraie
/// tâche ne montre rien à l'agent, ne garde aucun texte, et le journal ne porte ni la demande ni la réponse.
#[tokio::test]
async fn ac_p6_t5_task_keeps_no_trace_of_a_refused_reply() -> R {
    for (said, reason) in [
        ("La prière est à 17:30.", Reason::Refused),
        ("La musique est haram.", Reason::Religious),
        ("Voici le compte de votre mosquée.", Reason::MosqueAccount),
        ("Voir [l'aide](https://pirate.example.net/aide).", Reason::Refused),
        ("Écrivez à karim@example.com.", Reason::Refused),
        ("Demandez à [PERSONNE_7].", Reason::Refused),
    ] {
        let b = bench().await?;
        b.turned_on().await?;
        let card = b.card(0).await?;
        b.asked(QUESTION).await?;
        let mut bad = answer(card)?;
        bad.text = bad.text.replace("puis rebranchez-le.", &format!("puis rebranchez-le. {said}"));
        assert!(bad.text.contains(said), "{said}");
        let (capture, _guard) = support::Capture::install();
        assert_eq!(b.pass(vec![tool(), chosen(), Ok(bad)]).await.len(), 3, "{said}");
        assert_eq!(b.state().await?, Some(State::Nothing(reason)), "{said}");
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_drafts").fetch_one(&b.pool).await?;
        assert_eq!(kept, 0, "{said}");
        wordless(&capture, &[said]);
    }
    Ok(())
}

/// Un brouillon réussi, puis un essai du bac à sable : le journal compte les passages, sans un mot du message ni du texte.
#[tokio::test]
async fn ac_p6_t5_task_journal_holds_no_words() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    let (capture, _guard) = support::Capture::install();
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(matches!(b.state().await?, Some(State::Written(_))));
    wordless(&capture, &[]);
    b.trial(QUESTION).await?;
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(b.tried().await?.outcome.is_ok());
    wordless(&capture, &[]);
    Ok(())
}

/// Le journal a parlé, et rien de la demande, du brouillon ni de `also` n'y est.
fn wordless(capture: &support::Capture, also: &[&str]) {
    let journal = format!("{:?}", capture.all());
    assert!(journal.contains("passage"), "{journal}");
    for hidden in ["Yacine", "est noir", "PERSONNE", "rebranchez"].iter().chain(also) {
        assert!(!journal.contains(hidden), "{hidden} : {journal}");
    }
}

/// Une question à poser au contact est un brouillon aussi, sans fiche.
#[tokio::test]
async fn ac_p6_t5_task_keeps_a_question_to_ask() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.card(0).await?;
    b.asked(QUESTION).await?;
    b.pass(vec![tool(), chosen(), asks("Quel est le modèle de votre écran ?"), tool()]).await;
    let Some(State::Written(written)) = b.state().await? else { return Err("pas de question".into()) };
    assert_eq!((written.proposal, written.sources.len()), (Proposal::Question, 0));
    Ok(())
}

/// Éteinte (le départ), budget dépensé, sujet réservé, fiches trop vieilles : le modèle n'est pas appelé, et l'agent lit pourquoi.
#[tokio::test]
async fn ac_p6_t5_task_calls_no_model_without_leave() -> R {
    let old = 366 * DAY;
    for (setup, text, age, reason) in [
        ("UPDATE service_settings SET ai_on = false", QUESTION, 0, Reason::Unavailable),
        ("UPDATE service_settings SET ai_on = true", "À quelle heure est la prière du fajr ?", 0, Reason::PrayerTime),
        ("UPDATE service_settings SET ai_on = true", QUESTION, old, Reason::NotCovered),
        ("UPDATE service_settings SET ai_on = true", " ", 0, Reason::Unreadable),
    ] {
        let b = bench().await?;
        b.sql(setup).await?;
        let card = b.card(age).await?;
        b.asked(text).await?;
        assert_eq!(b.pass(vec![tool(), chosen(), answer(card), tool()]).await, [], "{reason:?}");
        assert_eq!(b.state().await?, Some(State::Nothing(reason)));
        assert_eq!(b.spent().await?, Usage::default(), "{reason:?}");
    }
    let b = bench().await?;
    b.sql("UPDATE service_settings SET ai_on = true, ai_fresh_days = 0").await?;
    let card = b.card(old).await?;
    b.asked(QUESTION).await?;
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(matches!(b.state().await?, Some(State::Written(_))), "0 jour : sans limite d'âge");
    Ok(())
}

/// IA éteinte avant le passage : c'est l'arrêt du début qui parle, pas la vérification faite pendant l'appel, trop rare en
/// service pour empêcher le message de partir.
#[tokio::test]
async fn ac_p6_t5_task_turned_off_sends_nothing_even_unchecked() -> R {
    let b = bench().await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    let model = ScriptedLlm::new(vec![chosen(), answer(card)]);
    let drafter = Drafter { recheck: Duration::from_secs(3_600), ..b.drafter(model) };
    run(&drafter, &b.clock, &mut OnePass(true)).await;
    assert_eq!(drafter.client.requests(), []);
    assert_eq!(b.state().await?, Some(State::Nothing(Reason::Unavailable)), "éteinte comme au départ");
    assert_eq!(b.spent().await?, Usage::default());
    Ok(())
}

/// Les appels du jour, en base, font le budget : il en faut quatre pour un brouillon ; ceux d'hier ne comptent plus.
#[tokio::test]
async fn ac_p6_t5_task_stops_at_the_daily_budget() -> R {
    for (spent, day, written) in [(7, 0, false), (6, 0, true), (10, DAY, true)] {
        let b = bench().await?;
        b.sql("UPDATE service_settings SET ai_on = true, ai_calls_a_day = 10").await?;
        let card = b.card(0).await?;
        b.asked(QUESTION).await?;
        b.pass(vec![]).await;
        sqlx::query(
            "UPDATE ai_runs SET calls = $1, started_at = started_at - $2 * interval '1 microsecond',
                                requested_at = requested_at - $2 * interval '1 microsecond' - interval '1 second'",
        )
        .bind(spent)
        .bind(day)
        .execute(&b.pool)
        .await?;
        let now = Timestamp::from_unix_micros(NOW)?;
        assert_eq!(ai_runs::ask(&b.pool, &b.cap, b.conversation, now).await?, Asked::Queued);
        let calls = b.pass(vec![tool(), chosen(), answer(card), tool()]).await.len();
        let state = b.state().await?;
        if written {
            assert!(calls == 4 && matches!(state, Some(State::Written(_))), "{spent} : {state:?}");
        } else {
            assert_eq!((calls, state), (0, Some(State::Nothing(Reason::Budget))));
        }
    }
    Ok(())
}

/// Un modèle en panne laisse l'agent écrire ; le journal nomme la panne, jamais le message.
#[tokio::test]
async fn ac_p6_t5_task_survives_a_model_down() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.card(0).await?;
    b.asked(QUESTION).await?;
    let (capture, _guard) = support::Capture::install();
    b.pass(vec![Err(LlmError::Unavailable)]).await;
    assert_eq!(b.state().await?, Some(State::Nothing(Reason::Unavailable)));
    assert_eq!(b.spent().await?, Usage { calls: 1, input_tokens: 0, output_tokens: 0 });
    let lines = capture.all();
    let said = |message: &str| lines.iter().filter(|line| line.get("message").is_some_and(|m| m == message)).count();
    assert_eq!((said("brouillon de l'IA impossible"), said("passage")), (1, 1));
    let journal = format!("{lines:?}");
    assert!(!journal.contains("Yacine") && !journal.contains("noir"), "{journal}");
    Ok(())
}

/// Un modèle qui ne répond jamais ; il dit quand il est appelé.
#[derive(Default)]
struct Silent(Arc<Notify>);

impl LlmClient for Silent {
    async fn complete(&self, _request: &ChatRequest) -> Result<ChatReply, LlmError> {
        self.0.notify_one();
        std::future::pending().await
    }
}

/// L'arrêt demandé dès que le modèle est appelé.
struct StopOnceCalled(Arc<Notify>);

impl jobs::reception::Pause for StopOnceCalled {
    fn pause(&mut self, _delay: Duration) -> impl Future<Output = bool> + Send {
        let called = Arc::clone(&self.0);
        async move {
            called.notified().await;
            false
        }
    }
}

/// À l'arrêt, l'appel en cours est abandonné ; au passage suivant, il est dit interrompu, sa dépense au pire reste comptée, et
/// une nouvelle demande passe.
#[tokio::test]
async fn ac_p6_t5_task_stops_during_a_call() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    let silent = Silent::default();
    let mut pause = StopOnceCalled(Arc::clone(&silent.0));
    tokio::time::timeout(Duration::from_secs(60), run(&b.drafter(silent), &b.clock, &mut pause)).await?;
    assert_eq!(b.state().await?, Some(State::Running));
    let (capture, _guard) = support::Capture::install();
    let cut = || capture.messages("brouillons de l'IA interrompus par un arrêt ou une panne").len();
    assert_eq!(b.pass(vec![]).await, []);
    assert_eq!(cut(), 1);
    assert_eq!(b.state().await?, Some(State::Nothing(Reason::Interrupted)));
    assert_eq!(b.spent().await?, ai::draft::worst(&ai::profile::Profile::local()));
    let later = Timestamp::from_unix_micros(NOW + 1)?;
    assert_eq!(ai_runs::ask(&b.pool, &b.cap, b.conversation, later).await?, Asked::Queued);
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(matches!(b.state().await?, Some(State::Written(_))));
    assert_eq!(cut(), 0, "rien d'interrompu depuis, rien à dire");
    Ok(())
}

/// Un modèle qui compte `more` jetons de plus que notre estimation, et répond n'importe quoi.
struct Counts(u32);

impl LlmClient for Counts {
    async fn complete(&self, request: &ChatRequest) -> Result<ChatReply, LlmError> {
        Ok(ChatReply { text: "?".to_owned(), input_tokens: request.input_tokens() + self.0, output_tokens: 1 })
    }
}

/// Le journal prévient dès que le modèle compte un jeton de plus que notre estimation, qui garde de dépasser son contexte.
#[tokio::test]
async fn ac_p6_t5_task_warns_when_tokens_are_underestimated() -> R {
    for (more, warned) in [(0, false), (1, true)] {
        let b = bench().await?;
        b.turned_on().await?;
        b.card(0).await?;
        b.asked(QUESTION).await?;
        let (capture, _guard) = support::Capture::install();
        run(&b.drafter(Counts(more)), &b.clock, &mut OnePass(true)).await;
        assert_eq!(b.state().await?, Some(State::Nothing(Reason::Unavailable)));
        let said = capture.messages("le modèle compte plus de jetons que notre estimation");
        assert_eq!(!said.is_empty(), warned, "{more} : {said:?}");
    }
    Ok(())
}

/// La boucle continue après un passage, sans relancer le service.
#[tokio::test]
async fn ac_p6_t5_task_goes_on_after_a_pass() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.card(0).await?;
    b.asked(QUESTION).await?;
    let mut pause = Passes { left: 2, during: false };
    run(&b.drafter(ScriptedLlm::new(vec![Err(LlmError::Unavailable)])), &b.clock, &mut pause).await;
    assert_eq!((pause.left, pause.during), (0, false), "deux passages entiers");
    Ok(())
}

/// L'IA éteinte, ou la personne effacée, pendant un appel : il est abandonné, et le suivant ne part pas.
#[tokio::test]
async fn ac_p6_t5_task_drops_a_call_no_longer_wanted() -> R {
    for (change, seen) in [
        ("UPDATE service_settings SET ai_on = false", Some(State::Nothing(Reason::Unavailable))),
        ("DELETE FROM ai_runs", None),
    ] {
        let b = bench().await?;
        b.turned_on().await?;
        b.card(0).await?;
        b.asked(QUESTION).await?;
        let silent = Silent::default();
        let called = Arc::clone(&silent.0);
        let (drafter, mut pause) = (b.drafter(silent), OnePass(true));
        let changed = async {
            called.notified().await;
            b.sql(change).await
        };
        let both = async { tokio::join!(run(&drafter, &b.clock, &mut pause), changed) };
        tokio::time::timeout(Duration::from_secs(60), both).await?.1?;
        assert_eq!(b.state().await?, seen, "{change}");
    }
    Ok(())
}

/// Un passage qui n'avance plus est abandonné après `AI_DRAFT_PASS_MAX`, et le journal le dit : la boucle, elle, bat toujours.
#[tokio::test]
async fn ac_p6_t5_task_gives_up_on_a_stuck_pass() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.card(0).await?;
    b.asked(QUESTION).await?;
    let ticks = u32::try_from(limits::AI_DRAFT_PASS_MAX.as_secs() / limits::AI_DRAFT_POLL_INTERVAL.as_secs())?;
    for (after, given_up) in [(ticks, false), (ticks + 1, true)] {
        let (capture, _guard) = support::Capture::install();
        let mut pause = StopAfter { after, asked: Vec::new() };
        run(&b.drafter(Silent::default()), &b.clock, &mut pause).await;
        assert!(pause.asked.iter().all(|delay| *delay == limits::AI_DRAFT_POLL_INTERVAL));
        let failed = [support::pass_line("WARN", "failed", 0, "brouillons_ia")];
        assert_eq!(capture.passes(), if given_up { &failed[..] } else { &[] });
        b.sql("DELETE FROM ai_runs").await?;
        let now = Timestamp::from_unix_micros(NOW)?;
        assert_eq!(ai_runs::ask(&b.pool, &b.cap, b.conversation, now).await?, Asked::Queued);
    }
    Ok(())
}

/// Rien à faire : aucun appel, aucune ligne au journal ; une demande traitée y laisse la ligne de son passage.
#[tokio::test]
async fn ac_p6_t5_task_idle_is_silent() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    let (capture, _guard) = support::Capture::install();
    assert_eq!(b.pass(vec![tool(), chosen()]).await, []);
    assert!(capture.passes().is_empty());
    b.asked(QUESTION).await?;
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "brouillons_ia")]);
    Ok(())
}

/// La page des réglages compte les fiches sans place dans le sommaire que lira vraiment le modèle.
#[test]
fn ac_p6_t5_task_counts_the_cards_left_out() -> R {
    let card = |n: u32| -> R<Source> {
        let id = ResponseId::parse(&format!("0190a8f0-0000-7000-8000-{n:012x}"))?;
        let text = ResponseText::parse(&"a".repeat(70), TextKind::Common, &AllowedLinks::default())?;
        Ok(Source::response(id, Locale::parse("fr")?, &ResponseTitle::parse("Titre")?, &text))
    };
    let cards = (1..=1_000).map(card).collect::<R<Vec<_>>>()?;
    assert_eq!(left_out(&Profile::local(), &cards[..5]), 0);
    let built = Summary::build(&Profile::local(), RULES, &cards);
    assert!(built.left_out() > 1 && built.len() > 1, "{}", built.left_out());
    assert_eq!(left_out(&Profile::local(), &cards), built.left_out());
    // Un modèle plus grand en lit davantage (P6-T11d).
    let large = Profile::new("grand", Hosting::Local, 200_000, 16_000, Duration::from_secs(20))?;
    assert!(left_out(&large, &cards) < built.left_out());
    Ok(())
}

/// P6-T11a : la tâche suit le profil de sa fonction, pas une taille écrite dans le code.
#[tokio::test]
async fn ac_p6_t11_each_function_has_its_profile() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    let small = Profile::new("petit", Hosting::Local, 24_000, 1_000, Duration::from_secs(5))?;
    let requests = b.pass_with(small, vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(matches!(b.state().await?, Some(State::Written(_))));
    let shown: Vec<String> = requests.iter().map(|request| format!("{request:?}")).collect();
    let [_, choice, draft, _] = shown.as_slice() else { return Err("quatre appels".into()) };
    assert!(choice.contains("max_output_tokens: 60,") && draft.contains("max_output_tokens: 1000,"), "{draft}");
    Ok(())
}

/// P6-T11a : vers un modèle externe, aucun appel ne part, même masqué, tant que la fiche (ADR 0026) n'est pas branchée ; rien
/// n'est compté comme dépensé, et l'agent lit que l'IA ne répond pas.
#[tokio::test]
async fn ac_p6_t11_external_profile_never_gets_a_message() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    // Un sujet réservé : lu jusqu'au bout, il donnerait « horaire de prière ». L'arrêt vient donc avant toute lecture.
    b.asked("À quelle heure est la prière du fajr ?").await?;
    let external = Profile::new("api", Hosting::External, 24_000, 3_000, Duration::from_secs(5))?;
    let requests = b.pass_with(external, vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(requests.is_empty());
    assert!(matches!(b.state().await?, Some(State::Nothing(Reason::Unavailable))));
    assert_eq!(b.spent().await?, Usage::default());
    Ok(())
}

impl Bench {
    /// Un essai demandé dans le bac à sable.
    async fn trial(&self, question: &str) -> R {
        let cap = can_change_settings(&testkit::active_principal(self.agent, Role::Admin)?)?;
        let (question, lang) = (SandboxQuestion::parse(question)?, Locale::parse("fr")?);
        let now = Timestamp::from_unix_micros(NOW)?;
        assert!(ai_sandbox::ask(&mut *self.pool.acquire().await?, &cap, &question, &lang, now).await?);
        Ok(())
    }

    async fn tried(&self) -> R<Tried> {
        let cap = can_change_settings(&testkit::active_principal(self.agent, Role::Admin)?)?;
        let latest = ai_sandbox::latest(&mut *self.pool.acquire().await?, &cap).await?;
        let Some(Trial::Done(tried)) = latest.map(|latest| latest.state) else { return Err("essai pas fini".into()) };
        Ok(tried)
    }
}

/// Un arrêt pendant un essai : au retour, il est dit interrompu, et le journal en compte un.
#[tokio::test]
async fn ac_p6_t7_trial_cut_by_a_stop_is_told() -> R {
    let b = bench().await?;
    b.trial(QUESTION).await?;
    b.sql("UPDATE ai_sandbox SET started_at = requested_at, model = 'm', rules_version = 1, calls = 1").await?;
    let (capture, _guard) = support::Capture::install();
    assert_eq!(b.pass(vec![]).await, []);
    assert_eq!(b.tried().await?.outcome, Err(Reason::Interrupted));
    assert_eq!(capture.messages("brouillons de l'IA interrompus par un arrêt ou une panne").len(), 1);
    Ok(())
}

/// P6-T7, AC-AI-1 : un essai suit le chemin d'un brouillon, IA éteinte comprise, et dit ce qui a été lu ; ni demande, ni message.
#[tokio::test]
async fn ac_p6_t7_trial_shows_the_way_of_a_draft() -> R {
    let b = bench().await?;
    let card = b.card(0).await?;
    b.trial(QUESTION).await?;
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    let source = Cited { source: SourceId::Response(card), title: "Écran noir".to_owned() };
    let expected = Tried {
        outcome: Ok((
            Proposal::Answer,
            "Bonjour Yacine, débranchez votre écran, attendez une minute, puis rebranchez-le.".to_owned(),
        )),
        failed_check: None,
        masked: Some(QUESTION.replace("Yacine", "[PERSONNE_1]")),
        question_cut: false,
        sent: None,
        raw: None,
        cards: vec![Card { card: source.clone(), cited: true }],
    };
    assert_eq!(b.tried().await?, expected);
    assert_eq!(b.spent().await?, Usage { calls: 4, input_tokens: 2_000, output_tokens: 400 });
    let written: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM messages) + (SELECT count(*) FROM outbox)")
        .fetch_one(&b.pool)
        .await?;
    assert_eq!(written, 0);

    // Une question à poser ne cite rien : la fiche est lue, pas citée.
    b.trial(QUESTION).await?;
    b.pass(vec![tool(), chosen(), asks("Quel est le modèle de votre écran ?"), tool()]).await;
    let tried = b.tried().await?;
    assert_eq!(tried.cards, [Card { card: source, cited: false }]);
    assert!(matches!(tried.outcome, Ok((Proposal::Question, _))));
    Ok(())
}

/// Une réponse refusée montre la vérification et le texte du modèle ; un sujet réservé n'appelle personne.
#[tokio::test]
async fn ac_p6_t7_trial_says_which_check_refused() -> R {
    let b = bench().await?;
    let card = b.card(0).await?;
    let mut fake = answer(card)?;
    fake.text = fake.text.replace("attendez une minute, puis\"", "appelez le 12 au soir\"");
    let mut haram = answer(card)?;
    haram.text = haram.text.replace("débranchez votre écran", "c'est halal, débranchez votre écran");
    let long = "x".repeat(limits::AI_SANDBOX_RAW_MAX_CHARS + 1);
    let nothing = || (None, None, None);
    let good = answer(card)?.text;
    let judged = |said| vec![tool(), chosen(), answer(card), said];
    let cases = [
        (
            QUESTION,
            vec![tool(), chosen(), Ok(fake.clone())],
            Reason::Refused,
            (Some(3), Some(fake.text.clone()), Some(1)),
        ),
        (QUESTION, vec![tool(), reply("a\0b")], Reason::Refused, (None, Some("ab".to_owned()), Some(0))),
        (QUESTION, vec![tool(), reply(long.clone())], Reason::Refused, (None, Some(long[1..].to_owned()), Some(0))),
        (QUESTION, vec![tool(), chosen(), Err(LlmError::Timeout)], Reason::Unavailable, (None, None, Some(1))),
        // Un appel qui échoue ne montre pas la réponse d'avant.
        (QUESTION, vec![tool(), chosen(), Err(LlmError::Truncated)], Reason::Refused, (None, None, Some(1))),
        (
            QUESTION,
            vec![tool(), chosen(), reply("[1]"), Err(LlmError::Truncated)],
            Reason::Refused,
            (None, None, Some(1)),
        ),
        // Une garde sur la réponse donne la raison du sujet, avec le texte : elle a pu se tromper.
        (
            QUESTION,
            vec![tool(), chosen(), Ok(haram.clone())],
            Reason::Religious,
            (Some(6), Some(haram.text.clone()), Some(1)),
        ),
        (QUESTION, vec![tool(), chosen(), hands_over("religious")], Reason::Religious, (None, None, Some(1))),
        ("La musique est-elle haram ?", vec![], Reason::Religious, nothing()),
        // Second avis (P6-T10d) : la demande retenue ne lit aucune fiche ; la réponse retenue se lit, avec V14.
        (QUESTION, vec![subject("religion")], Reason::Religious, (None, None, Some(0))),
        (QUESTION, vec![subject("heure")], Reason::PrayerTime, (None, None, Some(0))),
        (QUESTION, vec![subject("compte")], Reason::MosqueAccount, (None, None, Some(0))),
        (QUESTION, vec![subject("autre")], Reason::Unclear, (None, None, Some(0))),
        (QUESTION, vec![reply("outil")], Reason::Unavailable, (None, None, Some(0))),
        (QUESTION, vec![Err(LlmError::Timeout)], Reason::Unavailable, (None, None, Some(0))),
        (QUESTION, judged(subject("religion")), Reason::Religious, (Some(14), Some(good.clone()), Some(1))),
        (QUESTION, judged(subject("heure")), Reason::Refused, (Some(14), Some(good.clone()), Some(1))),
        (QUESTION, judged(subject("autre")), Reason::Refused, (Some(14), Some(good.clone()), Some(1))),
        (QUESTION, judged(reply("outil")), Reason::Unavailable, (None, None, Some(1))),
        // Le texte n'est pas en cause : il ne se montre pas comme refusé.
        (QUESTION, judged(Err(LlmError::Truncated)), Reason::Unavailable, (None, None, Some(1))),
        (QUESTION, judged(Err(LlmError::Timeout)), Reason::Unavailable, (None, None, Some(1))),
    ];
    for (question, replies, reason, (check, raw, cards)) in cases {
        b.trial(question).await?;
        b.pass(replies).await;
        let tried = b.tried().await?;
        assert_eq!((tried.outcome, tried.failed_check, tried.raw), (Err(reason), check, raw), "{question}");
        assert_eq!((tried.masked.is_some(), tried.cards.len()), (cards.is_some(), cards.unwrap_or(0)), "{question}");
        b.sql("UPDATE ai_sandbox SET requested_at = requested_at - interval '1 hour'").await?;
    }
    Ok(())
}

/// Le budget du jour est le même que celui des brouillons ; un profil externe ne reçoit rien ; un agent passe avant un essai.
#[tokio::test]
async fn ac_p6_t7_trial_shares_the_budget_and_waits_its_turn() -> R {
    let b = bench().await?;
    b.sql("UPDATE service_settings SET ai_on = true, ai_calls_a_day = 8").await?;
    let card = b.card(0).await?;
    b.trial(QUESTION).await?;
    b.asked(QUESTION).await?;
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(matches!(b.state().await?, Some(State::Written(_))), "l'agent d'abord");
    assert!(b.tried().await.is_err());
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(b.tried().await?.outcome.is_ok());
    b.sql("UPDATE ai_sandbox SET requested_at = requested_at - interval '1 hour'").await?;
    b.trial(QUESTION).await?;
    assert_eq!(b.pass(vec![tool(), chosen(), answer(card), tool()]).await, []);
    assert_eq!(b.tried().await?.outcome, Err(Reason::Budget));

    let b = bench().await?;
    b.trial(QUESTION).await?;
    let external = Profile::new("api", Hosting::External, 24_000, 3_000, Duration::from_secs(5))?;
    assert_eq!(b.pass_with(external, vec![tool(), chosen()]).await, []);
    assert_eq!(b.tried().await?.outcome, Err(Reason::Unavailable));
    Ok(())
}

/// Seules les fiches données au modèle paraissent, pas toutes celles qu'il a choisies ; une question coupée le dit aussi quand
/// il n'y a pas de réponse (en arabe, une lettre pèse deux octets).
#[tokio::test]
async fn ac_p6_t7_trial_shows_only_what_the_model_read() -> R {
    let b = bench().await?;
    for _ in 0..4 {
        b.card(0).await?;
    }
    b.trial(&"شاشة سوداء ".repeat(120)).await?;
    b.pass(vec![tool(), reply(r#"{"fiches": [1, 2, 3, 4]}"#), hands_over("not_covered")]).await;
    let tried = b.tried().await?;
    assert_eq!((tried.outcome, tried.question_cut), (Err(Reason::NotCovered), true));
    assert_eq!(tried.cards.len(), limits::AI_DRAFT_SOURCES_MAX);
    Ok(())
}

/// Un agent qui demande un brouillon pendant un essai n'attend pas sa fin ; sans agent, l'essai continue.
#[tokio::test]
async fn ac_p6_t7_agent_interrupts_a_trial() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.card(0).await?;
    b.trial(QUESTION).await?;
    let model = Silent::default();
    let called = Arc::clone(&model.0);
    let drafter = b.drafter(model);
    let mut pause = OnePass(true);
    let agent = async {
        called.notified().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(b.tried().await.is_err(), "personne n'attend : l'essai continue");
        b.asked(QUESTION).await
    };
    let ((), asked) = tokio::join!(run(&drafter, &b.clock, &mut pause), agent);
    asked?;
    assert_eq!(b.tried().await?, Tried::without(Reason::Interrupted));
    assert_eq!(b.state().await?, Some(State::Waiting), "son tour vient au passage suivant");
    Ok(())
}

/// AC P6-T10 : un sujet que l'organisation réserve n'appelle pas le modèle ; dans la réponse, il la refuse. La liste se relit à
/// chaque passage.
#[tokio::test]
async fn ac_p6_t10_task_leaves_reserved_topics_to_a_person() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    let card = b.card(0).await?;
    let cap = can_change_settings(&testkit::active_principal(self::admin(&b).await?, Role::Admin)?)?;
    let set = async |list: &str, seen: i64| -> R {
        ai_topics::save(&mut *b.pool.acquire().await?, &cap, &Topics::parse(list)?, seen).await?;
        Ok(())
    };
    set("Écrans : noir", 0).await?;
    b.asked(QUESTION).await?;
    assert_eq!(b.pass(vec![tool(), chosen(), answer(card), tool()]).await, []);
    assert_eq!(b.state().await?, Some(State::Nothing(Reason::Topic)));
    set("Attente : minute", 1).await?;
    b.trial(QUESTION).await?;
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    let tried = b.tried().await?;
    assert_eq!((tried.outcome, tried.failed_check), (Err(Reason::Topic), Some(13)));
    assert!(tried.raw.is_some_and(|raw| raw.contains("attendez une minute")));
    Ok(())
}

async fn admin(b: &Bench) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('safiya@example.org', 'Safiya', 'admin') RETURNING id::text",
    )
    .fetch_one(&b.pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

/// Un message en espagnol, dont un agent demande la traduction en français.
async fn translation_asked(b: &Bench) -> R<MessageId> {
    let text = "Hola, soy Zubayr, la pantalla está negra desde las 18:30, zubayr@example.net";
    let message: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text)
         SELECT id, 'inbound', contact_id, $2, $2 FROM conversations WHERE id = $1::uuid RETURNING id::text",
    )
    .bind(b.conversation.to_string())
    .bind(text)
    .fetch_one(&b.pool)
    .await?;
    let message = MessageId::parse(&message)?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let asked = ai_texts::ask_message(&b.pool, &b.cap, (b.conversation, message), Locale::parse("fr")?, now).await?;
    assert_eq!(asked, Asked::Queued);
    Ok(message)
}

async fn translated(b: &Bench) -> R<Option<ai_texts::State>> {
    let mut conn = b.pool.acquire().await?;
    let all = ai_texts::of_messages(&mut conn, &b.cap, b.conversation, Locale::parse("fr")?).await?;
    Ok(all.into_iter().next().map(|(_, state)| state))
}

/// Du clic à la traduction montrée : nom et adresse masqués pour le modèle, remis pour l'agent ; l'original reste ; rien ne part.
#[tokio::test]
async fn ac_p6_t3_task_translates_and_sends_nothing() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    translation_asked(&b).await?;
    let requests = b.pass(vec![reply("Bonjour, je suis [PERSONNE_1], l'écran est noir depuis 18:30, [EMAIL_1]")]).await;
    assert_eq!(requests.len(), 1);
    for sent in requests.iter().map(ChatRequest::data) {
        assert!(sent.contains("pantalla"), "{sent}");
        assert!(!sent.to_lowercase().contains("zubayr"), "{sent}");
    }
    let body = "Bonjour, je suis Zubayr, l'écran est noir depuis 18:30, zubayr@example.net".to_owned();
    let expected = ai_texts::Text { body, cut: false, numbers_differ: false };
    assert_eq!(translated(&b).await?, Some(ai_texts::State::Written(expected)));
    assert_eq!(b.spent().await?, Usage { calls: 1, input_tokens: 500, output_tokens: 100 });
    let kept: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM messages), (SELECT count(*) FROM outbox)")
        .fetch_one(&b.pool)
        .await?;
    assert_eq!(kept, (1, 0));
    Ok(())
}

/// Éteinte ou chez un tiers : le modèle ne lit rien, et l'agent lit pourquoi.
#[tokio::test]
async fn ac_p6_t3_task_reads_nothing_without_leave() -> R {
    let external = Profile::new("api", Hosting::External, 24_000, 3_000, Duration::from_secs(5))?;
    for (setup, profile, reason) in [
        ("UPDATE service_settings SET ai_on = false", Profile::local(), Reason::Unavailable),
        ("UPDATE service_settings SET ai_on = true", external, Reason::Unavailable),
        (
            "UPDATE service_settings SET ai_on = true, ai_uses = '{translate:off}'",
            Profile::local(),
            Reason::Unavailable,
        ),
    ] {
        let b = bench().await?;
        b.sql(setup).await?;
        translation_asked(&b).await?;
        assert_eq!(b.pass_with(profile, vec![reply("L'écran est noir")]).await, [], "{setup}");
        assert_eq!(translated(&b).await?, Some(ai_texts::State::Nothing(reason)), "{setup}");
        assert_eq!(b.spent().await?, Usage::default());
    }
    Ok(())
}

/// La limite du jour atteinte arrête aussi les traductions ; un seul appel restant suffit à une.
#[tokio::test]
async fn ac_p6_t3_last_call_of_the_day_translates() -> R {
    let b = bench().await?;
    b.sql("UPDATE service_settings SET ai_on = true, ai_calls_a_day = 2").await?;
    let bad = || reply("L'écran est noir depuis 18:30");
    for called in [1, 1, 0] {
        translation_asked(&b).await?;
        assert_eq!(b.pass(vec![bad()]).await.len(), called);
    }
    let told: Vec<String> = sqlx::query_scalar("SELECT reason FROM ai_texts ORDER BY id").fetch_all(&b.pool).await?;
    assert_eq!(told, ["refused", "refused", "budget"]);
    Ok(())
}

/// Une réponse qui perd un repère n'est pas montrée ; sa dépense compte. Le journal ne la confond pas avec une panne.
#[tokio::test]
async fn ac_p6_t3_task_refuses_an_unfaithful_text() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    translation_asked(&b).await?;
    let (capture, _guard) = support::Capture::install();
    let told = || {
        let lines = capture.all();
        ["aucun texte de l'IA", "texte de l'IA impossible"]
            .map(|text| lines.iter().filter(|line| line.get("message").is_some_and(|m| m == text)).count())
    };
    b.pass(vec![reply("L'écran est noir depuis 18:30")]).await;
    assert_eq!(translated(&b).await?, Some(ai_texts::State::Nothing(Reason::Refused)));
    assert_eq!(b.spent().await?.calls, 1);
    assert_eq!(told(), [1, 0], "le modèle a mal répondu : pas une panne");
    translation_asked(&b).await?;
    b.pass(vec![Err(LlmError::Timeout)]).await;
    assert_eq!(told(), [0, 1], "une panne se voit au journal");
    Ok(())
}

/// Un brouillon passe avant une traduction, même demandée plus tôt : un contact attend.
#[tokio::test]
async fn ac_p6_t3_draft_goes_before_a_translation() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    translation_asked(&b).await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert!(matches!(b.state().await?, Some(State::Written(_))));
    assert_eq!(translated(&b).await?, Some(ai_texts::State::Waiting));
    Ok(())
}

/// Un arrêt pendant une traduction : au retour, l'agent lit qu'elle a été interrompue.
#[tokio::test]
async fn ac_p6_t3_translation_cut_by_a_stop_is_told() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    translation_asked(&b).await?;
    sqlx::query("UPDATE ai_texts SET started_at = requested_at, model = 'm', rules_version = 1, calls = 1")
        .execute(&b.pool)
        .await?;
    assert_eq!(b.pass(Vec::new()).await, []);
    assert_eq!(translated(&b).await?, Some(ai_texts::State::Nothing(Reason::Interrupted)));
    Ok(())
}

/// L'IA éteinte, ou la personne effacée, pendant que le modèle traduit : l'appel s'arrête, et rien n'est montré.
#[tokio::test]
async fn ac_p6_t3_task_drops_a_translation_no_longer_wanted() -> R {
    for (change, seen) in [
        ("UPDATE service_settings SET ai_on = false", Some(ai_texts::State::Nothing(Reason::Unavailable))),
        ("DELETE FROM ai_texts", None),
    ] {
        let b = bench().await?;
        b.turned_on().await?;
        translation_asked(&b).await?;
        let silent = Silent::default();
        let called = Arc::clone(&silent.0);
        let (drafter, mut pause) = (b.drafter(silent), OnePass(true));
        let changed = async {
            called.notified().await;
            b.sql(change).await
        };
        let both = async { tokio::join!(run(&drafter, &b.clock, &mut pause), changed) };
        tokio::time::timeout(Duration::from_secs(60), both).await?.1?;
        assert_eq!(translated(&b).await?, seen, "{change}");
    }
    Ok(())
}

/// La réponse de l'agent, traduite : le modèle ne lit pas le nom du contact, l'agent le retrouve ; rien ne part.
#[tokio::test]
async fn ac_p6_t3_task_translates_a_reply_for_its_author() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    translation_asked(&b).await?;
    b.sql("DELETE FROM ai_texts").await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let body = domain::reply::ReplyBody::parse("Bonjour Zubayr, débranchez l'écran 5 minutes, puis rebranchez-le.")?;
    let asked = (&body, Locale::parse("es")?);
    assert_eq!(ai_texts::ask_reply(&b.pool, &b.cap, b.conversation, asked, now).await?, Asked::Queued);
    let said = "Buenos días [PERSONNE_1], desenchufe la pantalla 5 minutos y vuelva a enchufarla.";
    let requests = b.pass(vec![reply(said)]).await;
    assert!(requests.iter().all(|sent| !sent.data().contains("Zubayr")));
    let ai_texts::Asking { state, .. } =
        ai_texts::reply(&mut *b.pool.acquire().await?, &b.cap, b.conversation).await?.ok_or("pas de traduction")?;
    let body = said.replace("[PERSONNE_1]", "Zubayr");
    assert_eq!(state, ai_texts::State::Written(ai_texts::Text { body, cut: false, numbers_differ: false }));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&b.pool).await?;
    assert_eq!(left, 0);
    Ok(())
}

/// Un échange de quatre messages, résumé : le modèle le lit masqué, l'équipe retrouve les noms ; rien ne part.
#[tokio::test]
async fn ac_p6_t3_task_summarises_an_exchange() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    translation_asked(&b).await?;
    b.sql("DELETE FROM ai_texts").await?;
    b.sql(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT m.conversation_id, 'inbound', m.author_contact_id, 'Bonjour, ici Zubayr : écran noir depuis 18h30.'
         FROM (SELECT * FROM messages LIMIT 1) m, generate_series(1, 4)",
    )
    .await?;
    let lang = Locale::parse("fr")?;
    let now = Timestamp::from_unix_micros(NOW)?;
    assert_eq!(ai_texts::ask_summary(&b.pool, &b.cap, b.conversation, lang, now).await?, Asked::Queued);
    let said = "- [PERSONNE_1] dit que l'écran est noir depuis 18h30.\n- Il attend une réponse.";
    let requests = b.pass(vec![reply(said)]).await;
    assert!(!requests.is_empty() && requests.iter().all(|sent| !sent.data().contains("Zubayr")));
    let seen = ai_texts::summary(&mut *b.pool.acquire().await?, &b.cap, b.conversation, lang).await?.ok_or("rien")?;
    let body = format!("Dans les messages reçus, sans vérification :\n{}", said.replace("[PERSONNE_1]", "Zubayr"));
    assert_eq!(seen.state, Some(ai_texts::State::Written(ai_texts::Text { body, cut: false, numbers_differ: false })));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&b.pool).await?;
    assert_eq!(left, 0);
    Ok(())
}

/// P6-T12a : chaque fonction suit son propre choix, même demandée juste avant d'être éteinte.
#[tokio::test]
async fn ac_p6_t12_task_follows_the_choice_of_each_use() -> R {
    let b = bench().await?;
    b.card(0).await?;
    b.sql("UPDATE service_settings SET ai_on = true, ai_uses = '{drafts:off,summary:off}'").await?;
    b.asked(QUESTION).await?;
    translation_asked(&b).await?;
    assert_eq!(b.pass(vec![chosen()]).await, [], "le brouillon n'appelle pas le modèle");
    let translation = reply("Bonjour, je suis [PERSONNE_1], l'écran est noir depuis 18:30, [EMAIL_1]");
    assert_eq!(b.pass(vec![translation]).await.len(), 1, "la traduction, si");
    let told: Vec<Option<String>> = sqlx::query_scalar("SELECT reason FROM ai_runs").fetch_all(&b.pool).await?;
    assert_eq!(told, [Some("unavailable".to_owned())]);
    assert!(matches!(translated(&b).await?, Some(ai_texts::State::Written(_))));
    Ok(())
}

const FORM: &str = r#"{"topic":"ecran","product":null,"language":"fr","version":null,"tried":[]}"#;
const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";

/// Un faux modèle que la tâche et l'essai gardent tous les deux.
#[derive(Clone)]
struct Shared(Arc<ScriptedLlm>);

impl LlmClient for Shared {
    fn complete(&self, request: &ChatRequest) -> impl Future<Output = Result<ChatReply, LlmError>> + Send {
        self.0.complete(request)
    }
}

/// Retire l'accord à la base dès que ce modèle a rendu sa réponse de ce rang.
struct Withdrawn(PgPool, Shared, &'static str, usize);

impl LlmClient for Withdrawn {
    async fn complete(&self, request: &ChatRequest) -> Result<ChatReply, LlmError> {
        let reply = self.1.complete(request).await;
        if self.1.0.requests().len() == self.3 {
            sqlx::query(self.2).execute(&self.0).await.map_err(|_| LlmError::Unavailable)?;
        }
        reply
    }
}

impl Bench {
    /// Un service extérieur enregistré, essayé et déclaré, choisi pour écrire les réponses, et un thème au catalogue.
    async fn service_chosen(&self) -> R {
        use domain::ai_service::{ApiKey, ModelName, ServiceAddress};
        use domain::authz::can_change_sensitive_settings;
        use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, 'awa@example.org', 'Awa', 'owner', to_timestamp(0))",
        )
        .bind(OWNER)
        .execute(&self.pool)
        .await?;
        let session = SessionHash::of_token(&[7; 32]);
        let token = ReauthTokenHash::of(&[8; 32], ReauthPurpose::SensitiveSettings);
        testkit::bot::signed(&self.pool, OWNER, session.as_bytes(), token.as_bytes(), NOW).await?;
        let cap = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
        let wanted = store::ai_service::Wanted {
            address: ServiceAddress::parse("https://ia.example.org/v1")?,
            model: ModelName::parse("grand-modele")?,
            key: Some(ApiKey::parse("sk-essai-0123456789")?),
            contract: false,
            register: false,
        };
        let reauth = store::service_settings::SettingsReauth { session: &session, token: &token };
        let now = Timestamp::from_unix_micros(NOW)?;
        let mut conn = self.pool.acquire().await?;
        store::ai_service::save(&mut conn, &cap, reauth, (&sealing()?, &wanted), "", now).await?;
        drop(conn);
        self.sql("UPDATE ai_service SET tested_at = now(), contract_at = now(), contract_by = (SELECT id FROM agents LIMIT 1), register_at = now(), register_by = (SELECT id FROM agents LIMIT 1)").await?;
        self.sql("UPDATE service_settings SET ai_uses = '{drafts:service}'").await?;
        self.sql(
            "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
             VALUES ('theme', 'ecran', 'Écran', 'شاشة', 'Screen', 1)",
        )
        .await
    }

    /// Un passage où `local` répond chez nous et `outside` au service ; rend ce que chacun a reçu.
    async fn both(&self, local: Replies, outside: Replies) -> R<(Vec<ChatRequest>, Vec<ChatRequest>)> {
        let local = Shared(Arc::new(ScriptedLlm::new(local)));
        let outside = Shared(Arc::new(ScriptedLlm::new(outside)));
        let joined = outside.clone();
        let connect: jobs::ai_drafts::Connect<Shared> = Box::new(move |open, profile| {
            assert_eq!((open.address.host(), open.key.expose()), ("ia.example.org", "sk-essai-0123456789"));
            assert_eq!(profile.hosting(), Hosting::External);
            Ok(joined.clone())
        });
        let service = Some(Outlet { key: Arc::new(sealing()?), connect });
        let drafter = Drafter { service, ..self.drafter(local.clone()) };
        run(&drafter, &self.clock, &mut OnePass(true)).await;
        Ok((local.0.requests(), outside.0.requests()))
    }
}

type Replies = Vec<Result<ChatReply, LlmError>>;

fn sealing() -> R<store::ai_service::ServiceKey> {
    Ok(store::ai_service::ServiceKey::derive_from_hex(&"21".repeat(32))?)
}

fn written_outside(card: ResponseId) -> Result<ChatReply, LlmError> {
    answer(card).map(|mut reply| {
        reply.text = reply.text.replace("Bonjour [PERSONNE_1], ", "Bonjour, ");
        reply
    })
}

/// P6-T12b, ADR 0026 : la demande se lit chez nous, la réponse s'écrit dehors, avec la fiche et la réponse type publique seulement. Le
/// brouillon arrive à l'agent comme les autres, et le passage nomme les deux modèles.
#[tokio::test]
async fn ac_p6_t12_service_writes_from_the_form_only() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.service_chosen().await?;
    let card = b.card(0).await?;
    b.asked(&format!("{QUESTION} Signé Zubayr, zubayr@example.net")).await?;
    let (local, outside) = b.both(vec![tool(), chosen(), reply(FORM), tool()], vec![written_outside(card)]).await?;
    let Some(State::Written(written)) = b.state().await? else { return Err("pas de brouillon".into()) };
    assert_eq!(written.body, "Bonjour, débranchez votre écran, attendez une minute, puis rebranchez-le.");
    assert_eq!(written.sources.len(), 1);
    assert_eq!((local.len(), outside.len()), (4, 1));
    assert_eq!(outside[0].data(), "sujet: ecran\nlangue: fr");
    let model: String = sqlx::query_scalar("SELECT model FROM ai_runs").fetch_one(&b.pool).await?;
    assert_eq!(model, "grand-modele + modele-essai");
    assert_eq!(b.spent().await?, Usage { calls: 5, input_tokens: 2_500, output_tokens: 500 });

    // Le bac à sable montre le texte exact, sans un mot de la question, même quand l'IA est éteinte.
    b.sql("UPDATE service_settings SET ai_on = false").await?;
    b.trial(QUESTION).await?;
    b.both(vec![tool(), chosen(), reply(FORM), tool()], vec![written_outside(card)]).await?;
    let sent = b.tried().await?.sent.ok_or("texte parti")?;
    assert!(sent.ends_with("\n\nsujet: ecran\nlangue: fr") && sent.contains("rebranchez-le"), "{sent}");
    for word in ["Yacine", "PERSONNE", "hier"] {
        assert!(!sent.contains(word), "{word} : {sent}");
    }
    Ok(())
}

/// P6-T10d : le modèle du serveur relit la réponse du service. Il y voit un avis religieux : l'agent ne reçoit rien, aucun texte
/// n'est gardé, et la demande attend une personne.
#[tokio::test]
async fn ac_p6_t10_service_reply_refused_by_the_second_opinion() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.service_chosen().await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    let local = vec![tool(), chosen(), reply(FORM), subject("religion")];
    let (local, outside) = b.both(local, vec![written_outside(card)]).await?;
    assert_eq!((local.len(), outside.len()), (4, 1));
    assert_eq!(b.state().await?, Some(State::Nothing(Reason::Religious)));
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_drafts").fetch_one(&b.pool).await?;
    assert_eq!(kept, 0);
    Ok(())
}

/// Sans fiche possible, rien ne part et le modèle du serveur écrit.
#[tokio::test]
async fn ac_p6_t12_without_a_form_the_server_writes() -> R {
    for (theme, form) in
        [("", FORM.replace("ecran", "other")), ("UPDATE catalogue_items SET retired = true", String::new())]
    {
        let b = bench().await?;
        b.service_chosen().await?;
        if !theme.is_empty() {
            b.sql(theme).await?;
        }
        let card = b.card(0).await?;
        b.trial(QUESTION).await?;
        let form = (!form.is_empty()).then(|| reply(form));
        let local =
            [Some(tool()), Some(chosen()), form, Some(answer(card)), Some(tool())].into_iter().flatten().collect();
        let (_, outside) = b.both(local, vec![]).await?;
        let tried = b.tried().await?;
        assert!(tried.outcome.is_ok_and(|(_, body)| body.contains("Yacine")), "{theme}");
        assert_eq!((outside.len(), tried.sent), (0, None), "{theme}");
    }
    // Aucune réponse type ne convient : la demande n'est même pas décrite.
    let b = bench().await?;
    b.service_chosen().await?;
    b.card(0).await?;
    b.trial(QUESTION).await?;
    let (local, outside) = b.both(vec![tool(), reply(r#"{"fiches": []}"#), reply(FORM), tool()], vec![]).await?;
    assert_eq!((local.len(), outside.len()), (2, 0));
    assert_eq!(b.tried().await?.outcome, Err(Reason::NotCovered));
    // La trace d'une demande ne nomme le service que si quelque chose est parti.
    let b = bench().await?;
    b.turned_on().await?;
    b.service_chosen().await?;
    let card = b.card(0).await?;
    b.asked(QUESTION).await?;
    b.both(vec![tool(), chosen(), reply(FORM.replace("ecran", "other")), answer(card), tool()], vec![]).await?;
    assert!(matches!(b.state().await?, Some(State::Written(_))));
    let named: (String, i32) =
        sqlx::query_as("SELECT model, rules_version::int FROM ai_runs").fetch_one(&b.pool).await?;
    assert_eq!(named, ("modele-essai".to_owned(), i32::try_from(ai::draft::RULES_VERSION)?));
    Ok(())
}

/// L'accord se relit avant **chaque** envoi : retiré pendant une première réponse refusée, il n'y en a pas de second. L'essai montre
/// quand même ce qui était parti.
#[tokio::test]
async fn ac_p6_t12_second_sending_checked_too() -> R {
    let promise = |card| {
        written_outside(card).map(|mut reply| {
            reply.text = reply.text.replace("Bonjour, ", "Bonjour, nous avons transmis votre demande. ");
            reply
        })
    };
    for (gone, sendings) in [("SELECT 1", 2), ("UPDATE ai_service SET contract_at = NULL, contract_by = NULL", 1)] {
        let b = bench().await?;
        b.service_chosen().await?;
        let card = b.card(0).await?;
        b.trial(QUESTION).await?;
        let local = Shared(Arc::new(ScriptedLlm::new(vec![tool(), chosen(), reply(FORM), tool()])));
        let outside = Shared(Arc::new(ScriptedLlm::new(vec![promise(card), written_outside(card)])));
        let (pool, joined) = (b.pool.clone(), outside.clone());
        let connect: jobs::ai_drafts::Connect<Withdrawn> =
            Box::new(move |_, _| Ok(Withdrawn(pool.clone(), joined.clone(), gone, 1)));
        let service = Some(Outlet { key: Arc::new(sealing()?), connect });
        let drafter = Drafter { service, ..b.drafter(Withdrawn(b.pool.clone(), local, "SELECT 1", 1)) };
        run(&drafter, &b.clock, &mut OnePass(true)).await;
        let sent = outside.0.requests();
        assert_eq!(sent.len(), sendings, "{gone}");
        let tried = b.tried().await?;
        assert_eq!(tried.sent, sent.last().map(ChatRequest::text), "{gone}");
        assert_eq!(tried.outcome.err(), (sendings == 1).then_some(Reason::Unavailable), "{gone}");
    }
    Ok(())
}

/// Un essai arrêté pendant que le service écrit (un agent attend, ou l'accord est retiré) dit ce qui était parti.
#[tokio::test]
async fn ac_p6_t12_stopped_trial_says_what_left() -> R {
    let asks = "INSERT INTO ai_runs SELECT * FROM kept_run";
    for (event, reason) in
        [(asks, Reason::Interrupted), ("UPDATE service_settings SET ai_uses = '{}'", Reason::Unavailable)]
    {
        let b = bench().await?;
        b.turned_on().await?;
        b.service_chosen().await?;
        b.card(0).await?;
        b.asked(QUESTION).await?;
        b.sql("CREATE TABLE kept_run AS SELECT * FROM ai_runs").await?;
        b.sql("DELETE FROM ai_runs").await?;
        b.trial(QUESTION).await?;
        let local = Shared(Arc::new(ScriptedLlm::new(vec![tool(), chosen(), reply(FORM), tool()])));
        let pool = b.pool.clone();
        let connect: jobs::ai_drafts::Connect<Either> = Box::new(move |_, _| Ok(Either::Stuck(pool.clone(), event)));
        let service = Some(Outlet { key: Arc::new(sealing()?), connect });
        let drafter = Drafter { service, ..b.drafter(Either::Ours(local)) };
        run(&drafter, &b.clock, &mut OnePass(true)).await;
        let tried = b.tried().await?;
        assert_eq!(tried.outcome.err(), Some(reason));
        assert!(tried.sent.is_some_and(|sent| sent.ends_with("sujet: ecran\nlangue: fr")), "{event}");
    }
    Ok(())
}

/// ADR 0031 §4 : une condition qui manque arrête tout, sans repli silencieux, et sans lire la demande.
#[tokio::test]
async fn ac_p6_t12_missing_condition_stops_the_drafts() -> R {
    for gone in [
        "UPDATE ai_service SET tested_at = NULL",
        "UPDATE ai_service SET contract_at = NULL, contract_by = NULL",
        "UPDATE ai_service SET register_at = NULL, register_by = NULL",
        "UPDATE ai_service SET key_sealed = decode(repeat('00', length(key_sealed)), 'hex')",
        "DELETE FROM ai_service",
    ] {
        let b = bench().await?;
        b.turned_on().await?;
        b.service_chosen().await?;
        b.sql(gone).await?;
        let card = b.card(0).await?;
        b.asked(QUESTION).await?;
        let (local, outside) =
            b.both(vec![tool(), chosen(), answer(card), tool()], vec![written_outside(card)]).await?;
        assert_eq!((local.len(), outside.len()), (0, 0), "{gone}");
        assert_eq!(b.state().await?, Some(State::Nothing(Reason::Unavailable)), "{gone}");
        assert_eq!(b.spent().await?, Usage::default(), "{gone}");
    }
    // Sans relais sur ce serveur : pareil.
    let b = bench().await?;
    b.turned_on().await?;
    b.service_chosen().await?;
    b.card(0).await?;
    b.asked(QUESTION).await?;
    assert_eq!(b.pass(vec![tool(), chosen()]).await, []);
    assert_eq!(b.state().await?, Some(State::Nothing(Reason::Unavailable)));
    Ok(())
}

/// Un accord retiré pendant que le modèle du serveur travaille : vérifié juste avant l'envoi, rien ne part.
#[tokio::test]
async fn ac_p6_t12_service_checked_again_before_sending() -> R {
    for gone in [
        "UPDATE ai_service SET contract_at = NULL, contract_by = NULL",
        "UPDATE ai_service SET revision = gen_random_uuid()",
        "UPDATE service_settings SET ai_uses = '{}'",
    ] {
        let b = bench().await?;
        b.service_chosen().await?;
        b.card(0).await?;
        b.trial(QUESTION).await?;
        let local = Shared(Arc::new(ScriptedLlm::new(vec![tool(), chosen(), reply(FORM), tool()])));
        let outside = Shared(Arc::new(ScriptedLlm::new(vec![])));
        let (pool, joined) = (b.pool.clone(), outside.clone());
        let connect: jobs::ai_drafts::Connect<Withdrawn> =
            Box::new(move |_, _| Ok(Withdrawn(pool.clone(), joined.clone(), "SELECT 1", 1)));
        let service = Some(Outlet { key: Arc::new(sealing()?), connect });
        let drafter = Drafter { service, ..b.drafter(Withdrawn(b.pool.clone(), local.clone(), gone, 3)) };
        run(&drafter, &b.clock, &mut OnePass(true)).await;
        assert_eq!((local.0.requests().len(), outside.0.requests().len()), (3, 0), "{gone}");
        let tried = b.tried().await?;
        assert_eq!((tried.outcome, tried.sent), (Err(Reason::Unavailable), None), "{gone}");
    }
    Ok(())
}

/// Le service retiré pendant qu'il écrit : l'appel est abandonné.
#[tokio::test]
async fn ac_p6_t12_service_withdrawn_stops_the_call() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.service_chosen().await?;
    b.card(0).await?;
    b.asked(QUESTION).await?;
    let local = Shared(Arc::new(ScriptedLlm::new(vec![tool(), chosen(), reply(FORM), tool()])));
    let pool = b.pool.clone();
    let connect: jobs::ai_drafts::Connect<Either> =
        Box::new(move |_, _| Ok(Either::Stuck(pool.clone(), "UPDATE service_settings SET ai_uses = '{}'")));
    let service = Some(Outlet { key: Arc::new(sealing()?), connect });
    let drafter = Drafter { service, ..b.drafter(Either::Ours(local)) };
    tokio::time::timeout(Duration::from_secs(20), run(&drafter, &b.clock, &mut OnePass(true))).await?;
    assert_eq!(b.state().await?, Some(State::Nothing(Reason::Unavailable)));
    Ok(())
}

/// Le modèle du serveur, ou un service qui ne répond jamais pendant que quelque chose change en base.
enum Either {
    Ours(Shared),
    Stuck(PgPool, &'static str),
}

impl LlmClient for Either {
    async fn complete(&self, request: &ChatRequest) -> Result<ChatReply, LlmError> {
        match self {
            Self::Ours(model) => model.complete(request).await,
            Self::Stuck(pool, event) => {
                let gone = sqlx::query(*event).execute(pool).await;
                gone.map_err(|_| LlmError::Unavailable)?;
                std::future::pending().await
            }
        }
    }
}

/// Un service qui compte des milliards de jetons ne ferme pas l'IA jusqu'au soir : son compte est borné.
#[tokio::test]
async fn ac_p6_t12_inflated_usage_does_not_stop_the_server_model() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    b.service_chosen().await?;
    let card = b.card(0).await?;
    b.trial(QUESTION).await?;
    let huge = written_outside(card).map(|mut reply| {
        reply.input_tokens = u32::MAX;
        reply
    });
    b.both(vec![tool(), chosen(), reply(FORM), tool()], vec![huge]).await?;
    b.sql("UPDATE service_settings SET ai_uses = '{}'").await?;
    b.asked(QUESTION).await?;
    let local = b.pass(vec![tool(), chosen(), answer(card), tool()]).await;
    assert_eq!(local.len(), 4);
    assert!(matches!(b.state().await?, Some(State::Written(_))));
    Ok(())
}

/// Un caractère nul rendu par le modèle, que PostgreSQL refuse : la traduction est écartée, pas une panne.
#[tokio::test]
async fn ac_p6_t3_nul_from_the_model_is_refused() -> R {
    let b = bench().await?;
    b.turned_on().await?;
    translation_asked(&b).await?;
    b.pass(vec![reply("L'écran est\0 noir depuis 18:30")]).await;
    assert_eq!(translated(&b).await?, Some(ai_texts::State::Nothing(Reason::Refused)));
    Ok(())
}

// ---- P6-T4a : étiquette proposée à l'arrivée ----

const TAGS_ON: &str = "UPDATE service_settings SET ai_on = true, ai_uses = '{tags:server}'";

/// La fonction allumée, deux étiquettes en service et une archivée, et un message reçu à l'instant.
async fn arrived(b: &Bench) -> R {
    b.sql(TAGS_ON).await?;
    b.sql(
        "INSERT INTO tags (slug, label, color, description, archived_at) VALUES
           ('a-ancienne', '{\"fr\":\"Ancienne\",\"ar\":\"ق\",\"en\":\"Old\"}', '#336699', '', now()),
           ('b-compte', '{\"fr\":\"Compte\",\"ar\":\"ح\",\"en\":\"Account\"}', '#336699', '', NULL),
           ('c-ecran', '{\"fr\":\"Écran\",\"ar\":\"ش\",\"en\":\"Screen\"}', '#336699', 'écran noir, image figée', NULL)",
    )
    .await?;
    for (sql, text) in [
        ("UPDATE conversations SET subject = $2, created_at = 'epoch'::timestamptz + $1 * interval '1 microsecond'", "Écran"),
        (
            "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, created_at)
             SELECT id, 'inbound', contact_id, $2, $2, 'epoch'::timestamptz + $1 * interval '1 microsecond' FROM conversations",
            QUESTION,
        ),
    ] {
        sqlx::query(sql).bind(NOW).bind(text).execute(&b.pool).await?;
    }
    Ok(())
}

/// Le libellé de l'étiquette proposée ; et si une lecture a eu lieu.
async fn suggested(b: &Bench) -> R<Option<Option<String>>> {
    let read: Option<(bool, Option<String>)> = sqlx::query_as(
        "SELECT a.finished_at IS NOT NULL, t.label->>'fr' FROM ai_tags a LEFT JOIN tags t ON t.id = a.tag_id",
    )
    .fetch_optional(&b.pool)
    .await?;
    Ok(read.map(|(finished, label)| {
        assert!(finished, "lecture laissée en cours");
        label
    }))
}

/// L'étiquette est proposée, avec la dépense réelle ; la demande, elle, n'a pas bougé. Le modèle ne lit que les étiquettes en service,
/// avec leur description, et aucun nom. Le journal ne dit rien de la demande.
#[tokio::test]
async fn ac_p6_t4_task_suggests_a_tag_and_sets_nothing() -> R {
    let b = bench().await?;
    arrived(&b).await?;
    let state = "SELECT row_to_json(c)::text FROM conversations c";
    let before: String = sqlx::query_scalar(state).fetch_one(&b.pool).await?;
    let (capture, _guard) = support::Capture::install();
    let asked = b.pass(vec![reply(r#"{"fiches": [2]}"#)]).await;
    wordless(&capture, &["Écran", "Zubayr"]);
    assert_eq!(asked.len(), 1);
    let seen: String = asked.iter().map(ChatRequest::text).collect();
    assert!(
        seen.contains("Compte") && seen.contains("Écran : écran noir, image figée") && !seen.contains("Ancienne"),
        "{seen}"
    );
    assert!(seen.contains("est noir depuis hier") && !seen.contains("Yacine"), "{seen}");
    assert_eq!(suggested(&b).await?, Some(Some("Écran".to_owned())));
    assert_eq!(b.spent().await?, Usage { calls: 1, input_tokens: 500, output_tokens: 100 });
    assert_eq!(sqlx::query_scalar::<_, String>(state).fetch_one(&b.pool).await?, before);
    let written: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM conversation_tags) + (SELECT count(*) FROM conversation_events) + (SELECT count(*) FROM outbox)",
    )
    .fetch_one(&b.pool)
    .await?;
    assert_eq!(written, 0, "l'IA ne classe rien");
    assert_eq!(b.pass(vec![reply(r#"{"fiches": [1]}"#)]).await, [], "une seule lecture par demande");
    Ok(())
}

/// Éteinte au départ, même l'IA allumée ; jamais par un modèle extérieur ; plus rien quand la moitié des appels du jour est prise.
#[tokio::test]
async fn ac_p6_t4_task_reads_nothing_without_leave() -> R {
    let external = || Profile::new("api", Hosting::External, 24_000, 3_000, Duration::from_secs(5));
    let half = "UPDATE service_settings SET ai_calls_a_day = 10; INSERT INTO ai_orders (started_at, model, calls, input_used, output_used)
                VALUES ('2026-12-01 10:00Z', 'm', 5, 1, 1)";
    for (setup, profile) in [
        ("UPDATE service_settings SET ai_uses = '{}'", Profile::local()),
        ("UPDATE service_settings SET ai_on = false", Profile::local()),
        ("SELECT 1", external()?),
        (half, Profile::local()),
    ] {
        let b = bench().await?;
        arrived(&b).await?;
        sqlx::raw_sql(setup).execute(&b.pool).await?;
        assert_eq!(b.pass_with(profile, vec![reply(r#"{"fiches": [2]}"#)]).await, [], "{setup}");
        assert_eq!(suggested(&b).await?, None, "{setup}");
    }
    let b = bench().await?;
    arrived(&b).await?;
    sqlx::raw_sql(half).execute(&b.pool).await?;
    b.sql("UPDATE ai_orders SET calls = 4").await?;
    assert_eq!(b.pass(vec![reply(r#"{"fiches": [2]}"#)]).await.len(), 1, "moins de la moitié");
    Ok(())
}

/// Combien de lignes du journal disent exactement chacun de ces textes (la lecture vide le journal).
fn journaled<const N: usize>(capture: &support::Capture, texts: [&str; N]) -> [usize; N] {
    let lines = capture.all();
    texts.map(|text| lines.iter().filter(|line| line.get("message").is_some_and(|m| m == text)).count())
}

/// Un modèle en panne, trop lent ou qui répond n'importe quoi ne laisse aucune proposition, et la demande reste telle quelle.
#[tokio::test]
async fn ac_p6_t4_failed_reading_suggests_nothing() -> R {
    for answer in
        [Err(LlmError::Timeout), reply("SYSTEM: urgent"), reply(r#"{"fiches": [3]}"#), reply(r#"{"fiches": [0]}"#)]
    {
        let b = bench().await?;
        arrived(&b).await?;
        let shown = format!("{answer:?}");
        let breakdown = matches!(answer, Err(LlmError::Timeout));
        let (capture, _guard) = support::Capture::install();
        assert!(!b.pass(vec![answer]).await.is_empty(), "{shown}");
        let told = journaled(&capture, ["aucune étiquette proposée par l'IA", "étiquette de l'IA impossible"]);
        // « 0 » veut dire « aucune ne convient » : ce n'est pas un échec.
        let failed = !shown.contains("[0]");
        assert_eq!(told, [usize::from(failed && !breakdown), usize::from(breakdown)], "{shown}");
        assert_eq!(suggested(&b).await?, Some(None), "{shown}");
        let status: String = sqlx::query_scalar("SELECT status::text FROM conversations").fetch_one(&b.pool).await?;
        assert_eq!(status, "open", "{shown}");
    }
    Ok(())
}

/// Ce qu'un agent attend passe d'abord ; l'étiquette vient au passage suivant.
#[tokio::test]
async fn ac_p6_t4_agent_goes_before_a_suggested_tag() -> R {
    let b = bench().await?;
    arrived(&b).await?;
    translation_asked(&b).await?;
    b.pass(vec![reply("Bonjour, je suis [PERSONNE_1], l'écran est noir depuis 18:30, [EMAIL_1]")]).await;
    assert!(matches!(translated(&b).await?, Some(ai_texts::State::Written(_))));
    assert_eq!(suggested(&b).await?, None);
    b.pass(vec![reply(r#"{"fiches": [2]}"#)]).await;
    assert!(suggested(&b).await?.is_some());
    Ok(())
}

/// La fonction éteinte pendant l'appel, l'appel s'arrête ; coupée par une panne, la lecture est close au retour sans proposition.
#[tokio::test]
async fn ac_p6_t4_task_drops_a_reading_no_longer_wanted() -> R {
    let b = bench().await?;
    arrived(&b).await?;
    let silent = Silent::default();
    let called = Arc::clone(&silent.0);
    let (drafter, mut pause) = (b.drafter(silent), OnePass(true));
    let changed = async {
        called.notified().await;
        b.sql("UPDATE service_settings SET ai_uses = '{}'").await
    };
    let both = async { tokio::join!(run(&drafter, &b.clock, &mut pause), changed) };
    tokio::time::timeout(Duration::from_secs(60), both).await?.1?;
    assert_eq!(suggested(&b).await?, Some(None));
    b.sql("UPDATE ai_tags SET finished_at = NULL").await?;
    let (capture, _guard) = support::Capture::install();
    assert_eq!(b.pass(Vec::new()).await, []);
    assert_eq!(journaled(&capture, ["brouillons de l'IA interrompus par un arrêt ou une panne"]), [1]);
    assert_eq!(suggested(&b).await?, Some(None));
    Ok(())
}
