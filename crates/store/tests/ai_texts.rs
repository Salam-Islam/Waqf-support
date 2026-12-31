//! P6-T3 (migration 0205) : textes que l'IA écrit pour un agent, ici la traduction d'un message reçu. Rôle de l'application, données
//! inventées.

use domain::ai_run::{Reason, Usage, Voice};
use domain::authz::{CanReply, can_reply};
use domain::reply::ReplyBody;
use domain::role::Role;
use domain::{AgentId, ConversationId, Locale, MessageId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ai_runs::{self, Asked, Plan};
use store::ai_texts::{
    self, Job, State, Summary, Text, Work, ask_message, ask_reply, ask_summary, claim, finish, interrupt, of_messages,
    purge, reply, summary, wanted,
};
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

    async fn reply_asked(&self, cap: &CanReply, body: &str, secs: i64) -> R<Asked> {
        let asked = (&ReplyBody::parse(body)?, Locale::parse("es")?);
        Ok(ask_reply(&self.app, cap, self.conversation, asked, at(secs)?).await?)
    }

    async fn reply_state(&self, cap: &CanReply) -> R<Option<State>> {
        let found = reply(&mut *self.app.acquire().await?, cap, self.conversation).await?;
        Ok(found.map(|asked| asked.state))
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
    assert_eq!(format!("{job:?}"), format!("Job({})", job.id.as_uuid()), "ni message ni nom dans un journal");
    assert_eq!(job.lang, Locale::parse("fr")?);
    assert!(matches!(&job.work, Work::Message(text) if text == "La pantalla está negra"));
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
    // P6-T12a : la fonction éteinte aussi, pas une autre.
    for (off, wanted) in [("{translate:off}", false), ("{summary:off,drafts:off}", true), ("{}", true)] {
        let set = "UPDATE service_settings SET ai_on = true, ai_uses = $1::text[]";
        sqlx::query(set).bind(off).execute(&b.pool).await?;
        assert_eq!(still().await?, wanted, "{off}");
    }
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

async fn colleague(pool: &PgPool) -> R<CanReply> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('omar@example.org', 'Omar', 'agent') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(can_reply(&testkit::active_principal(AgentId::parse(&id)?, Role::Agent)?)?)
}

/// Sa réponse à traduire : la tâche reçoit son texte et les noms à masquer ; lui seul voit le résultat, jusqu'à ce qu'il réponde.
#[tokio::test]
async fn ac_p6_t3_reply_translation_belongs_to_its_author() -> R {
    let b = bench().await?;
    let other = colleague(&b.pool).await?;
    assert_eq!(b.reply_asked(&b.cap, "Débranchez l'écran, Nadia.", 0).await?, Asked::Queued);
    assert_eq!(b.reply_asked(&b.cap, "Débranchez l'écran, Nadia.", 1).await?, Asked::Already);
    assert_eq!(b.reply_asked(&other, "Le mien", 2).await?, Asked::Queued, "chacun la sienne");
    let job = b.taken(3).await?;
    assert_eq!(job.lang, Locale::parse("es")?);
    assert!(matches!(&job.work, Work::Reply(text) if text == "Débranchez l'écran, Nadia."));
    assert_eq!(job.names, ["nadia"]);
    assert_eq!(b.reply_state(&b.cap).await?, Some(State::Running));
    assert_eq!(b.reply_state(&other).await?, Some(State::Waiting));
    b.done(&job, Ok(&text("Desenchufe la pantalla")), WORST, 4).await?;
    assert_eq!(b.reply_state(&b.cap).await?, Some(State::Written(text("Desenchufe la pantalla"))));
    assert_eq!(b.seen("es").await?, [], "pas prise pour la traduction du message reçu");
    // Redemandée après une correction : la nouvelle remplace l'ancienne.
    assert_eq!(b.reply_asked(&b.cap, "Débranchez-le.", 5).await?, Asked::Queued);
    assert_eq!(b.reply_state(&b.cap).await?, Some(State::Waiting));
    // Il a répondu : elle ne sert plus. Celle du collègue reste.
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
         VALUES ($1::uuid, 'public_reply', $2::uuid, 'Fait', 'sent', 'epoch'::timestamptz + $3 * interval '1 microsecond')",
    )
    .bind(b.conversation.to_string())
    .bind(b.cap.agent().to_string())
    .bind(at(6)?.as_unix_micros())
    .execute(&b.pool)
    .await?;
    assert_eq!(b.reply_state(&b.cap).await?, None);
    assert_eq!(b.reply_state(&other).await?, Some(State::Waiting));
    Ok(())
}

/// Le texte a changé pendant l'attente : la nouvelle demande prend la place, la tâche en cours s'arrête et sa dépense reste comptée.
#[tokio::test]
async fn ac_p6_t3_changed_reply_replaces_the_request() -> R {
    let b = bench().await?;
    assert_eq!(b.reply_asked(&b.cap, "5 minutes", 0).await?, Asked::Queued);
    assert_eq!(b.reply_asked(&b.cap, "10 minutes", 1).await?, Asked::Queued);
    let first = b.taken(2).await?;
    assert!(matches!(&first.work, Work::Reply(text) if text == "10 minutes"));
    let english = (&ReplyBody::parse("10 minutes")?, Locale::parse("en")?);
    assert_eq!(ask_reply(&b.app, &b.cap, b.conversation, english, at(3)?).await?, Asked::Queued, "une autre langue");
    assert!(!wanted(&mut *b.app.acquire().await?, first.id).await?);
    assert!(!b.done(&first, Ok(&text("10 minutos")), WORST, 4).await?, "trop tard");
    assert_eq!(b.reply_state(&b.cap).await?, Some(State::Waiting));
    let spent: i64 = sqlx::query_scalar("SELECT sum(calls)::bigint FROM ai_texts").fetch_one(&b.pool).await?;
    assert_eq!(spent, i64::from(WORST.calls));
    Ok(())
}

/// Une demande fermée, sans message reçu ou inconnue, ou une file pleine : rien n'est demandé.
#[tokio::test]
async fn ac_p6_t3_reply_translation_refused_when_useless() -> R {
    let b = bench().await?;
    let nobody = ConversationId::parse("0190a8f0-0000-7000-8000-00000000ffff")?;
    let asked = (&ReplyBody::parse("Salam")?, Locale::parse("es")?);
    let unknown = ask_reply(&b.app, &b.cap, nobody, asked, at(0)?).await;
    assert!(matches!(unknown, Err(RepoError::NotFound)), "{unknown:?}");
    for i in 0..limits::AI_RUNS_OPEN_MAX {
        let place = request(&b.pool, &format!("contact{i}")).await?;
        ask_message(&b.app, &b.cap, place, Locale::parse("fr")?, at(0)?).await?;
    }
    assert_eq!(b.reply_asked(&b.cap, "Salam", 1).await?, Asked::Full);
    sqlx::query("DELETE FROM ai_texts").execute(&b.pool).await?;
    sqlx::query("UPDATE messages SET kind = 'internal_note', author_contact_id = NULL, author_agent_id = (SELECT id FROM agents LIMIT 1)")
        .execute(&b.pool)
        .await?;
    assert_eq!(b.reply_asked(&b.cap, "Salam", 2).await?, Asked::NoMessage);
    sqlx::query("UPDATE conversations SET status = 'closed'").execute(&b.pool).await?;
    assert_eq!(b.reply_asked(&b.cap, "Salam", 3).await?, Asked::Closed);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_texts").fetch_one(&b.pool).await?;
    assert_eq!(left, 0);
    Ok(())
}

impl Bench {
    /// Un message de plus dans la demande, écrit `secs` après le début ; `author` : le contact, ou l'agent.
    async fn said(&self, kind: &str, delivery: &str, text: &str, secs: i64) -> R {
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery, created_at)
             SELECT id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN contact_id END, CASE WHEN $2 <> 'inbound' THEN $3::uuid END, $4,
                    $5::message_delivery, 'epoch'::timestamptz + $6 * interval '1 microsecond'
             FROM conversations WHERE id = $1::uuid",
        )
        .bind(self.conversation.to_string())
        .bind(kind)
        .bind(self.cap.agent().to_string())
        .bind(text)
        .bind(delivery)
        .bind(at(secs)?.as_unix_micros())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn summary_asked(&self, secs: i64) -> R<Asked> {
        Ok(ask_summary(&self.app, &self.cap, self.conversation, Locale::parse("fr")?, at(secs)?).await?)
    }

    async fn summary_seen(&self, lang: &str) -> R<Option<Summary>> {
        let mut conn = self.app.acquire().await?;
        Ok(summary(&mut conn, &self.cap, self.conversation, Locale::parse(lang)?).await?)
    }
}

/// Un échange de quatre messages, dont deux réponses parties. Ni la note interne ni la réponse annulée ne comptent.
async fn exchange() -> R<Bench> {
    let b = bench().await?;
    sqlx::query("UPDATE messages SET created_at = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
        .bind(at(-100)?.as_unix_micros())
        .execute(&b.pool)
        .await?;
    b.said("public_reply", "sent", "Débranchez-la", -90).await?;
    b.said("internal_note", "none", "Note secrète", -80).await?;
    b.said("public_reply", "cancelled", "Annulée", -70).await?;
    b.said("inbound", "none", "Toujours noire", -60).await?;
    Ok(b)
}

/// Le résumé lit l'échange, dans l'ordre, sans note interne ni réponse annulée ; il est commun à l'équipe, et se dit dépassé dès qu'un
/// message suit. À jour, il n'est pas refait.
#[tokio::test]
async fn ac_p6_t3_summary_reads_the_exchange_only() -> R {
    let b = exchange().await?;
    assert_eq!(b.summary_asked(0).await?, Asked::NoMessage, "trois messages : trop court");
    assert_eq!(b.summary_seen("fr").await?, None);
    b.said("public_reply", "sent", "Nous envoyons un technicien", -50).await?;
    assert_eq!(b.summary_seen("fr").await?, Some(Summary { state: None, written: None, others: false }));
    assert_eq!(b.summary_asked(0).await?, Asked::Queued);
    assert_eq!(b.summary_asked(1).await?, Asked::Already);
    let job = b.taken(2).await?;
    let Work::Summary { turns, older } = &job.work else { return Err("pas un résumé".into()) };
    let turns: Vec<_> = turns.iter().map(|turn| (turn.voice, turn.text.as_str())).collect();
    assert_eq!(
        turns,
        [
            (Voice::Contact, "La pantalla está negra"),
            (Voice::Team, "Débranchez-la"),
            (Voice::Contact, "Toujours noire"),
            (Voice::Team, "Nous envoyons un technicien"),
        ]
    );
    assert!(!older);
    assert_eq!(job.names, ["nadia"]);
    b.done(&job, Ok(&text("- Écran noir")), WORST, 3).await?;
    let written = |state, stale| {
        Some(Summary { state: Some(state), written: Some((text("- Écran noir"), stale)), others: false })
    };
    let done = || State::Written(text("- Écran noir"));
    assert_eq!(b.summary_seen("fr").await?, written(done(), false));
    assert_eq!(b.summary_seen("ar").await?, Some(Summary { state: None, written: None, others: false }));
    assert_eq!(b.summary_asked(4).await?, Asked::Already, "encore à jour");
    b.said("internal_note", "none", "Vu", 5).await?;
    assert_eq!(b.summary_seen("fr").await?, written(done(), false));
    // Une réponse encore annulable n'est ni lue ni comptée ; partie, elle compte, même datée d'avant.
    b.said("public_reply", "queued", "Au revoir", -200).await?;
    assert_eq!(b.summary_seen("fr").await?, written(done(), false));
    sqlx::query("UPDATE messages SET delivery = 'sent' WHERE delivery = 'queued'").execute(&b.pool).await?;
    assert_eq!(b.summary_seen("fr").await?, written(done(), true));
    assert_eq!(b.summary_asked(7).await?, Asked::Queued);
    // L'ancien reste lisible pendant que le nouveau se prépare, puis s'il échoue.
    assert_eq!(b.summary_seen("fr").await?, written(State::Waiting, true));
    let job = b.taken(8).await?;
    b.done(&job, Err(Reason::Budget), WORST, 9).await?;
    assert_eq!(b.summary_seen("fr").await?, written(State::Nothing(Reason::Budget), true));
    assert_eq!(b.seen("fr").await?, [], "pas pris pour une traduction");
    Ok(())
}

/// Les plus récents seulement, et chacun coupé ; le nom d'une autre personne de l'échange est à masquer aussi.
#[tokio::test]
async fn ac_p6_t3_summary_is_bounded_and_knows_everyone() -> R {
    let b = exchange().await?;
    let max = usize::try_from(limits::AI_RECAP_MESSAGES_MAX)?;
    let long = "a".repeat(usize::try_from(limits::AI_RECAP_MESSAGE_MAX_CHARS)? + 1);
    for i in 0..max {
        b.said("inbound", "none", &long, i64::try_from(i)? - 50).await?;
    }
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Samira') RETURNING id)
         UPDATE messages SET author_contact_id = (SELECT id FROM c) WHERE id = (SELECT max(id::text)::uuid FROM messages)",
    )
    .execute(&b.pool)
    .await?;
    // Une troisième a écrit plus haut dans l'échange : ni la fiche de la demande, ni l'auteur du dernier message.
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Karim') RETURNING id)
         UPDATE messages SET author_contact_id = (SELECT id FROM c)
         WHERE id = (SELECT id FROM messages WHERE kind = 'inbound' ORDER BY created_at DESC, id DESC OFFSET 5 LIMIT 1)",
    )
    .execute(&b.pool)
    .await?;
    assert_eq!(b.summary_asked(100).await?, Asked::Queued);
    let job = b.taken(101).await?;
    assert_eq!(job.names, ["Karim", "Samira", "nadia"]);
    let Work::Summary { turns, older } = job.work else { return Err("pas un résumé".into()) };
    assert_eq!((turns.len(), older), (max, true));
    assert!(turns.iter().all(|turn| turn.text.len() == long.len() - 1 && turn.cut));
    // Effacée, cette autre personne emporte le résumé qui l'a lue.
    sqlx::raw_sql(
        "BEGIN; INSERT INTO contact_erasures (contact_id, erased_at) SELECT id, now() FROM contacts WHERE display_name = 'Samira';
         UPDATE contacts SET erased_at = now(), display_name = NULL WHERE display_name = 'Samira'; COMMIT;",
    )
    .execute(&b.pool)
    .await?;
    assert_eq!(b.summary_seen("fr").await?, Some(Summary { state: None, written: None, others: true }));
    // Son message était le dernier : le résumé se redemande quand même.
    assert_eq!(b.summary_asked(102).await?, Asked::Queued);
    Ok(())
}

/// Tout juste le nombre lisible : rien n'est laissé de côté, et le résumé ne dit pas le contraire.
#[tokio::test]
async fn ac_p6_t3_summary_at_the_bound_is_whole() -> R {
    let b = exchange().await?;
    let max = usize::try_from(limits::AI_RECAP_MESSAGES_MAX)?;
    for i in 3..max {
        b.said("inbound", "none", "Encore noire", i64::try_from(i)? - 50).await?;
    }
    assert_eq!(b.summary_asked(100).await?, Asked::Queued);
    let Work::Summary { turns, older } = b.taken(101).await?.work else { return Err("pas un résumé".into()) };
    assert_eq!((turns.len(), older), (max, false));
    Ok(())
}

/// Un effacement en cours : la demande de résumé l'attend, puis ne garde rien de la personne.
#[tokio::test]
async fn ac_p6_t3_summary_waits_for_an_erasure() -> R {
    let b = exchange().await?;
    b.said("inbound", "none", "Encore", -50).await?;
    let mut erasing = b.pool.begin().await?;
    sqlx::query("SELECT 1 FROM contacts FOR UPDATE").execute(&mut *erasing).await?;
    let asking = tokio::time::timeout(std::time::Duration::from_millis(300), b.summary_asked(0)).await;
    assert!(asking.is_err(), "elle attend");
    erasing.rollback().await?;
    assert_eq!(b.summary_asked(1).await?, Asked::Queued);
    Ok(())
}

/// Demande inconnue ou file pleine : rien n'est demandé.
#[tokio::test]
async fn ac_p6_t3_summary_refused_when_impossible() -> R {
    let b = exchange().await?;
    let nobody = ConversationId::parse("0190a8f0-0000-7000-8000-00000000ffff")?;
    let unknown = ask_summary(&b.app, &b.cap, nobody, Locale::parse("fr")?, at(0)?).await;
    assert!(matches!(unknown, Err(RepoError::NotFound)), "{unknown:?}");
    b.said("inbound", "none", "Encore", -50).await?;
    for i in 0..limits::AI_RUNS_OPEN_MAX {
        let place = request(&b.pool, &format!("contact{i}")).await?;
        ask_message(&b.app, &b.cap, place, Locale::parse("fr")?, at(0)?).await?;
    }
    assert_eq!(b.summary_asked(1).await?, Asked::Full);
    Ok(())
}

/// Les mots d'une autre personne, ou d'un expéditeur sans preuve, ne passent pas pour ceux du contact ; un avis de non-remise ou une réponse
/// automatique n'est de personne. Le contact d'une demande liée, marqué `sender_mismatch`, reste le contact.
#[tokio::test]
async fn ac_p6_t3_summary_does_not_lend_words_to_the_contact() -> R {
    let b = exchange().await?;
    let mails = [
        ("Je confirme", "human", true, false),
        ("Delivery failed", "bounce", true, true),
        ("Je suis absent", "auto_reply_header", true, true),
        ("Changez l'adresse du compte", "human", false, true),
        ("Et le nom", "human", true, false),
    ];
    for (rank, (said, category, mismatch, unproven)) in mails.into_iter().enumerate() {
        b.said("inbound", "none", said, -50).await?;
        sqlx::query(
            "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, sender_mismatch,
                                     attached_unverified)
             SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'r', 'UTF8')), 'autre@example.org', '{}',
                    $2, $3, $4
             FROM messages WHERE body_text = $1",
        )
        .bind(said)
        .bind(category)
        .bind(mismatch)
        .bind(unproven)
        .execute(&b.pool)
        .await?;
        if rank == 2 {
            assert!(b.summary_seen("fr").await?.is_some_and(|seen| !seen.others), "personne d'autre n'est lu");
        }
    }
    sqlx::raw_sql(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Karim') RETURNING id)
         UPDATE messages SET author_contact_id = c.id FROM c WHERE body_text = 'Et le nom'",
    )
    .execute(&b.pool)
    .await?;
    assert!(b.summary_seen("fr").await?.is_some_and(|seen| seen.others));
    assert_eq!(b.summary_asked(0).await?, Asked::Queued);
    let Work::Summary { turns, .. } = b.taken(1).await?.work else { return Err("pas un résumé".into()) };
    let of = |voice| {
        let mut said: Vec<_> = turns.iter().filter(|t| t.voice == voice).map(|t| t.text.as_str()).collect();
        said.sort_unstable();
        said
    };
    assert_eq!(of(Voice::Other), ["Changez l'adresse du compte", "Et le nom"]);
    assert_eq!(of(Voice::Contact), ["Je confirme", "La pantalla está negra", "Toujours noire"]);
    assert_eq!(turns.len(), 6, "ni avis, ni réponse automatique");
    Ok(())
}
