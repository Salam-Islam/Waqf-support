//! P6-T5b2 : passages de l'IA (`store::ai_runs`), au rôle de l'application. Données inventées, domaines `example.*`.

use std::time::Duration;

use domain::ai_run::{Proposal, Reason, Usage};
use domain::article::ArticleVersion;
use domain::authz::{CanReply, can_reply};
use domain::role::Role;
use domain::source::SourceId;
use domain::{AgentId, AiRunId, ArticleId, BulletinId, ConversationId, ResponseId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::{PgListener, PgPoolOptions};
use store::ai_runs::{
    Asked, Cited, Job, Latest, Plan, State, Written, ask, claim, finish, interrupt, last_written, latest, purge, spent,
    stayed_here, waiting, wanted,
};
use store::conversation::RepoError;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 1er décembre 2026, 10 h 40 UTC.
const NOW: i64 = 1_796_121_600_000_000;
const WORST: Usage = Usage { calls: 3, input_tokens: 54_000, output_tokens: 6_060 };
const PLAN: Plan<'static> = Plan { model: "modele-essai", rules_version: 2, worst: WORST };

fn at(secs: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + secs * 1_000_000)?)
}

struct Bench {
    /// Superutilisateur : prépare et relit.
    pool: PgPool,
    /// Le rôle de l'application.
    app: PgPool,
    cap: CanReply,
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
    Ok(Bench { pool, app, cap, _db: db })
}

impl Bench {
    /// Une demande de `name`, sans message.
    async fn request(&self, name: &str) -> R<ConversationId> {
        let id: String = sqlx::query_scalar(
            "WITH c AS (INSERT INTO contacts (display_name, unverified_email) VALUES ($1, $1 || '-autre@example.com') RETURNING id),
                  e AS (INSERT INTO contact_emails (email, contact_id) SELECT $1 || '@example.net', id FROM c)
             INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM c
             RETURNING id::text",
        )
        .bind(name)
        .fetch_one(&self.pool)
        .await?;
        Ok(ConversationId::parse(&id)?)
    }

    /// Un message du contact de la demande, reçu `secs` après [`NOW`].
    async fn message(&self, conversation: ConversationId, text: &str, lang: Option<&str>, secs: i64) -> R {
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, language, created_at)
             SELECT id, 'inbound', contact_id, $2 || ' > cité', $2, $3, 'epoch'::timestamptz + $4 * interval '1 microsecond'
             FROM conversations WHERE id = $1::uuid",
        )
        .bind(conversation.to_string())
        .bind(text)
        .bind(lang)
        .bind(at(secs)?.as_unix_micros())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn asked(&self, conversation: ConversationId, secs: i64) -> R<Asked> {
        Ok(ask(&self.app, &self.cap, conversation, at(secs)?).await?)
    }

    async fn taken(&self, secs: i64) -> R<Option<Job>> {
        Ok(claim(&mut *self.app.acquire().await?, PLAN, at(secs)?).await?)
    }

    async fn done(&self, id: AiRunId, outcome: Result<&Written, Reason>, used: Usage, secs: i64) -> R<bool> {
        Ok(finish(&mut *self.app.acquire().await?, id, outcome, used, at(secs)?).await?)
    }

    async fn seen(&self, conversation: ConversationId) -> R<Option<Latest>> {
        Ok(latest(&mut *self.app.acquire().await?, &self.cap, conversation).await?)
    }

    async fn state(&self, conversation: ConversationId) -> R<Option<State>> {
        Ok(self.seen(conversation).await?.map(|latest| latest.state))
    }

    async fn spent(&self, secs: i64) -> R<Usage> {
        Ok(spent(&mut *self.app.acquire().await?, at(secs)?).await?)
    }
}

fn written(body: &str) -> Written {
    Written { proposal: Proposal::Answer, body: body.to_owned(), question_cut: false, sources: Vec::new() }
}

/// De la demande d'un agent au brouillon montré : l'attente, le passage en cours, puis le texte et ses fiches dans l'ordre. La
/// tâche reçoit le message sans sa citation, la langue, et tout ce qu'il faut masquer.
#[tokio::test]
async fn ac_p6_t5_run_from_the_ask_to_the_draft() -> R {
    let b = bench().await?;
    let id = b.request("nadia").await?;
    b.message(id, "Ancienne question", Some("en"), 0).await?;
    // Une fiche rangée dans la sienne (P1-T16b) : son nom peut signer le message.
    sqlx::query("INSERT INTO contacts (display_name, merged_into) SELECT 'nadia b.', id FROM contacts WHERE display_name = 'nadia'")
        .execute(&b.pool)
        .await?;
    // Son nom d'avant une correction (P1-T16d) aussi.
    sqlx::query("UPDATE contacts SET former_names = '{nadia a.}' WHERE display_name = 'nadia'")
        .execute(&b.pool)
        .await?;
    b.message(id, "Où est le lien ?", Some("ar"), 1).await?;
    sqlx::query("UPDATE conversations SET language = 'ar'").execute(&b.pool).await?;
    assert_eq!(b.seen(id).await?, None);
    assert_eq!(b.asked(id, 5).await?, Asked::Queued);
    assert_eq!(b.state(id).await?, Some(State::Waiting));
    assert_eq!(b.asked(id, 6).await?, Asked::Already);

    let job = b.taken(10).await?.ok_or("passage")?;
    assert_eq!((job.message.as_str(), job.lang.as_str()), ("Où est le lien ?", "ar"));
    let mut names = job.names.clone();
    names.sort();
    assert_eq!(names, ["nadia", "nadia a.", "nadia b."]);
    let mut addresses = job.addresses.clone();
    addresses.sort();
    assert_eq!(addresses, ["nadia-autre@example.com", "nadia@example.net"]);
    let shown = format!("{job:?}");
    assert!(shown.contains("octets") && !shown.contains("nadia") && !shown.contains("lien"), "{shown}");
    assert_eq!(b.state(id).await?, Some(State::Running));
    assert_eq!(b.asked(id, 11).await?, Asked::Already);
    assert!(b.taken(11).await?.is_none(), "un passage n'est pris qu'une fois");

    let mut heard = PgListener::connect_with(&b.pool).await?;
    heard.listen("conv_changed").await?;
    let draft = Written {
        question_cut: true,
        sources: vec![
            Cited {
                source: SourceId::Article {
                    id: ArticleId::parse("0190a8f0-0000-7000-8000-0000000000f1")?,
                    version: ArticleVersion::new(4)?,
                    section: Some(0),
                },
                title: "Guide › Liens".to_owned(),
            },
            Cited {
                source: SourceId::Response(ResponseId::parse("0190a8f0-0000-7000-8000-0000000000f2")?),
                title: "Le lien".to_owned(),
            },
            Cited {
                source: SourceId::Bulletin(BulletinId::parse("0190a8f0-0000-7000-8000-0000000000f3")?),
                title: "Incident en cours".to_owned(),
            },
            Cited {
                source: SourceId::Article {
                    id: ArticleId::parse("0190a8f0-0000-7000-8000-0000000000f4")?,
                    version: ArticleVersion::new(1)?,
                    section: None,
                },
                title: "Page".to_owned(),
            },
        ],
        ..written("Le lien est en bas.")
    };
    let used = Usage { calls: 2, input_tokens: 9_000, output_tokens: 300 };
    assert!(b.done(job.id, Ok(&draft), used, 70).await?);
    let told = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await??;
    assert_eq!(told.payload(), id.to_string());
    assert_eq!(b.seen(id).await?, Some(Latest { id: job.id, state: State::Written(draft.clone()), outdated: false }));
    assert!(!format!("{draft:?}").contains("lien"));
    assert_eq!(format!("{:?}", written("Bonjour")), "Written(Answer, 7 octets, 0 fiches)");
    assert!(!b.done(job.id, Err(Reason::Refused), used, 71).await?, "fini une seule fois");
    assert_eq!(b.state(id).await?, Some(State::Written(draft)));
    Ok(())
}

/// Un collègue écrit dans la demande d'une autre personne, depuis une adresse que sa fiche n'a pas : la tâche reçoit les noms et
/// adresses des deux, et celle de l'en-tête. Sans eux, le masque les laisserait partir vers le modèle.
#[tokio::test]
async fn ac_p6_t9_run_knows_everyone_in_the_message() -> R {
    let b = bench().await?;
    let (owner, writer) = (b.request("nadia").await?, b.request("karim").await?);
    b.message(owner, "Salam, karim à la place de nadia", None, 0).await?;
    sqlx::query("UPDATE contacts SET former_names = '{karim z.}' WHERE display_name = 'karim'")
        .execute(&b.pool)
        .await?;
    sqlx::query("UPDATE messages SET author_contact_id = (SELECT contact_id FROM conversations WHERE id = $1::uuid)")
        .bind(writer.to_string())
        .execute(&b.pool)
        .await?;
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         SELECT id, sha256('a'), sha256('b'), 'bureau@example.org', '{}', 'human' FROM messages",
    )
    .execute(&b.pool)
    .await?;
    assert_eq!(b.asked(owner, 1).await?, Asked::Queued);
    let mut job = b.taken(2).await?.ok_or("passage")?;
    job.names.sort();
    job.addresses.sort();
    assert_eq!(job.names, ["karim", "karim z.", "nadia"]);
    let all = [
        "bureau@example.org",
        "karim-autre@example.com",
        "karim@example.net",
        "nadia-autre@example.com",
        "nadia@example.net",
    ];
    assert_eq!(job.addresses, all);
    Ok(())
}

/// La langue de la demande, sinon celle réglée pour une langue inconnue ; ni celle du message, ni celle des réponses de l'équipe.
#[tokio::test]
async fn ac_p6_t5_run_language() -> R {
    let b = bench().await?;
    sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'es', responses_source_lang = 'fr'")
        .execute(&b.pool)
        .await?;
    for (of_request, of_message, expected) in
        [(Some("en"), Some("ar"), "en"), (None, Some("ar"), "es"), (None, None, "es")]
    {
        let id = b.request("samir").await?;
        b.message(id, "Bonjour", of_message, 0).await?;
        sqlx::query("UPDATE conversations SET language = $2 WHERE id = $1::uuid")
            .bind(id.to_string())
            .bind(of_request)
            .execute(&b.pool)
            .await?;
        sqlx::query("DELETE FROM contact_emails").execute(&b.pool).await?;
        assert_eq!(b.asked(id, 1).await?, Asked::Queued);
        assert_eq!(b.taken(2).await?.ok_or("passage")?.lang.as_str(), expected);
    }
    Ok(())
}

/// Rien à lire, demande inconnue, contact effacé, trop d'attente : chacun son mot, et aucune ligne écrite.
#[tokio::test]
async fn ac_p6_t5_run_refused_when_it_makes_no_sense() -> R {
    let b = bench().await?;
    let id = b.request("nadia").await?;
    assert_eq!(b.asked(id, 0).await?, Asked::NoMessage);
    let unknown = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert!(matches!(ask(&b.app, &b.cap, unknown, at(0)?).await, Err(RepoError::NotFound)));
    // L'avis de non-remise d'un accusé n'est pas une question (P1-T16c).
    b.message(id, "Undelivered", None, 0).await?;
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         SELECT id, sha256('a'), sha256('b'), 'daemon@example.net', '{}', 'ack_bounce' FROM messages",
    )
    .execute(&b.pool)
    .await?;
    assert_eq!(b.asked(id, 0).await?, Asked::NoMessage);
    b.message(id, "Salam", None, 0).await?;
    let fill = "WITH c AS (INSERT INTO contacts (display_name) SELECT 'x' FROM generate_series(1, $1) RETURNING id),
                     v AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                           SELECT id, 'email', 'open', now() FROM c RETURNING id)
                INSERT INTO ai_runs (conversation_id, message_id, requested_by, requested_at, lang)
                SELECT v.id, (SELECT id FROM messages LIMIT 1), (SELECT id FROM agents), 'epoch', 'fr' FROM v";
    sqlx::query(fill).bind(limits::AI_RUNS_OPEN_MAX - 1).execute(&b.pool).await?;
    assert_eq!(b.asked(id, 1).await?, Asked::Queued, "la dernière place");
    assert_eq!(b.asked(id, 2).await?, Asked::Already, "plein, mais la sienne y est");
    let other = b.request("karim").await?;
    b.message(other, "Salam", None, 0).await?;
    assert_eq!(b.asked(other, 3).await?, Asked::Full);
    sqlx::query("DELETE FROM ai_runs").execute(&b.pool).await?;
    sqlx::query("SELECT erase_contact(id, now()) FROM contacts WHERE display_name = 'karim'").execute(&b.pool).await?;
    assert!(matches!(ask(&b.app, &b.cap, other, at(4)?).await, Err(RepoError::Erased)));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_runs").fetch_one(&b.pool).await?;
    assert_eq!(left, 0);
    Ok(())
}

/// Un passage demandé pendant l'effacement de l'auteur du message, dans la demande d'un autre : il attend, puis est refusé.
#[tokio::test]
async fn ac_p6_t5_ask_waits_for_an_erasure_under_way() -> R {
    let b = bench().await?;
    let (_, karim) = (b.request("nadia").await?, b.request("karim").await?);
    b.message(karim, "Salam", None, 0).await?;
    let nadia = "UPDATE messages SET author_contact_id = (SELECT id FROM contacts WHERE display_name = 'nadia')";
    sqlx::query(nadia).execute(&b.pool).await?;
    let mut erasing = b.pool.begin().await?;
    sqlx::query("SELECT erase_contact(id, now()) FROM contacts WHERE display_name = 'nadia'")
        .execute(&mut *erasing)
        .await?;
    let waiting =
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
    let commit = async {
        for _ in 0..200 {
            if sqlx::query_scalar::<_, i64>(waiting).fetch_one(&b.pool).await? > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        erasing.commit().await
    };
    let (asked, committed) = tokio::join!(ask(&b.app, &b.cap, karim, at(1)?), commit);
    committed?;
    assert!(matches!(asked, Err(RepoError::Erased)), "{asked:?}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_runs").fetch_one(&b.pool).await?;
    assert_eq!(left, 0);
    Ok(())
}

/// Le plus ancien d'abord. Un nouveau message rend le brouillon dépassé ; une réponse de l'équipe, même en file, le retire, pas
/// une réponse annulée ni une note.
#[tokio::test]
async fn ac_p6_t5_draft_follows_the_conversation() -> R {
    let b = bench().await?;
    let (first, second) = (b.request("nadia").await?, b.request("karim").await?);
    for id in [first, second] {
        b.message(id, "Salam", None, 0).await?;
    }
    b.asked(second, 1).await?;
    b.asked(first, 2).await?;
    let job = b.taken(3).await?.ok_or("passage")?;
    assert_eq!((b.state(second).await?, b.state(first).await?), (Some(State::Running), Some(State::Waiting)));
    b.done(job.id, Ok(&written("Bonjour")), WORST, 4).await?;
    let reply = "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
                 SELECT $1::uuid, $2::message_kind, id, 'x', $3::message_delivery,
                        'epoch'::timestamptz + $4 * interval '1 microsecond' FROM agents";
    for (kind, delivery) in [("internal_note", "none"), ("public_reply", "cancelled")] {
        let secs = at(5)?.as_unix_micros();
        sqlx::query(reply).bind(second.to_string()).bind(kind).bind(delivery).bind(secs).execute(&b.pool).await?;
    }
    assert!(b.seen(second).await?.is_some_and(|latest| !latest.outdated));
    b.message(second, "Autre chose", None, 6).await?;
    assert!(b.seen(second).await?.is_some_and(|latest| latest.outdated));
    // Retenue pendant la marche parallèle : l'équipe a répondu quand même.
    let secs = at(7)?.as_unix_micros();
    sqlx::query(reply).bind(second.to_string()).bind("public_reply").bind("queued").bind(secs).execute(&b.pool).await?;
    for delivery in ["queued", "sent", "held"] {
        let set = "UPDATE messages SET delivery = $1::message_delivery WHERE kind = 'public_reply' AND delivery <> 'cancelled'";
        sqlx::query(set).bind(delivery).execute(&b.pool).await?;
        assert_eq!(b.seen(second).await?, None, "{delivery}");
    }
    // Un nouveau passage lit le nouveau message : l'ancien ne se montre plus.
    b.message(second, "Encore", None, 8).await?;
    b.asked(second, 9).await?;
    assert!(b.seen(second).await?.is_some_and(|latest| latest.state == State::Waiting && !latest.outdated));
    Ok(())
}

/// Le dernier brouillon écrit reste lisible pendant qu'un autre se prépare, ou quand il ne donne rien.
#[tokio::test]
async fn ac_p6_t5_last_draft_outlives_the_next_ask() -> R {
    let b = bench().await?;
    let id = b.request("nadia").await?;
    b.message(id, "Salam", None, 0).await?;
    let kept =
        async || Ok::<_, Box<dyn std::error::Error>>(last_written(&mut *b.app.acquire().await?, &b.cap, id).await?);
    assert_eq!(kept().await?, None);
    b.asked(id, 1).await?;
    let first = b.taken(2).await?.ok_or("passage")?.id;
    assert_eq!(kept().await?, None, "pas encore écrit");
    b.done(first, Ok(&written("Bonjour")), WORST, 3).await?;
    b.asked(id, 4).await?;
    let draft = Some(Latest { id: first, state: State::Written(written("Bonjour")), outdated: false });
    assert_eq!((b.state(id).await?, kept().await?), (Some(State::Waiting), draft.clone()));
    let second = b.taken(5).await?.ok_or("passage")?.id;
    b.done(second, Err(Reason::NotCovered), WORST, 6).await?;
    assert_eq!((b.state(id).await?, kept().await?), (Some(State::Nothing(Reason::NotCovered)), draft));
    Ok(())
}

/// La dépense du jour UTC se relit en base : au pire tant qu'un passage n'est pas fini, réelle ensuite. Un arrêt en plein passage
/// la laisse au pire ; un passage en attente reste à faire.
#[tokio::test]
async fn ac_p6_t5_spending_survives_a_restart() -> R {
    let b = bench().await?;
    let ids = [b.request("nadia").await?, b.request("karim").await?, b.request("samir").await?];
    for (secs, id) in (0..).zip(ids) {
        b.message(id, "Salam", None, 0).await?;
        b.asked(id, secs).await?;
    }
    let [first, second, third] = ids;
    assert_eq!(b.spent(10).await?, Usage::default());
    let job = b.taken(10).await?.ok_or("passage")?;
    assert_eq!(b.spent(10).await?, WORST);
    let used = Usage { calls: 1, input_tokens: 100, output_tokens: 7 };
    b.done(job.id, Err(Reason::NotCovered), used, 11).await?;
    assert_eq!(b.state(first).await?, Some(State::Nothing(Reason::NotCovered)));
    assert_eq!(b.spent(12).await?, used);
    let cut = b.taken(12).await?.ok_or("passage")?;
    let both = Usage { calls: 4, input_tokens: 54_100, output_tokens: 6_067 };
    assert_eq!(b.spent(13).await?, both);
    assert_eq!(interrupt(&mut *b.app.acquire().await?, at(14)?).await?, 1);
    assert_eq!(interrupt(&mut *b.app.acquire().await?, at(14)?).await?, 0);
    assert_eq!(b.state(second).await?, Some(State::Nothing(Reason::Interrupted)));
    assert!(!b.done(cut.id, Ok(&written("x")), used, 15).await?);
    assert_eq!(b.state(third).await?, Some(State::Waiting));
    assert_eq!(b.spent(15).await?, both);
    // 10 h 40 : le jour UTC finit 48 000 secondes plus tard.
    assert_eq!(b.spent(47_999).await?, both);
    assert_eq!(b.spent(48_000).await?, Usage::default());
    Ok(())
}

/// Un passage en cours n'est plus voulu dès que l'IA est éteinte, que sa trace est effacée ou qu'il est fini.
#[tokio::test]
async fn ac_p6_t5_run_wanted_until_turned_off_or_gone() -> R {
    let b = bench().await?;
    let id = b.request("nadia").await?;
    b.message(id, "Salam", None, 0).await?;
    b.asked(id, 1).await?;
    let job = b.taken(2).await?.ok_or("passage")?;
    let set = async |on: bool| sqlx::query("UPDATE service_settings SET ai_on = $1").bind(on).execute(&b.pool).await;
    let still = async || Ok::<_, Box<dyn std::error::Error>>(wanted(&mut *b.app.acquire().await?, job.id).await?);
    assert!(!still().await?, "éteinte, comme au départ");
    set(true).await?;
    assert!(still().await?);
    // P6-T12a : la fonction éteinte aussi, pas une autre.
    for (off, wanted) in [("{drafts:off}", false), ("{translate:off,summary:off}", true)] {
        sqlx::query("UPDATE service_settings SET ai_uses = $1::text[]").bind(off).execute(&b.pool).await?;
        assert_eq!(still().await?, wanted, "{off}");
    }
    b.done(job.id, Err(Reason::NotCovered), Usage::default(), 3).await?;
    assert!(!still().await?, "fini");
    sqlx::query("DELETE FROM ai_runs").execute(&b.pool).await?;
    assert!(!still().await?, "effacé");
    Ok(())
}

/// Le texte part après 30 jours, la trace après 12 mois, un passage jamais fini après un jour ; pas une seconde avant.
#[tokio::test]
async fn ac_p6_t5_draft_text_forgotten_before_its_trace() -> R {
    let b = bench().await?;
    let (done, waiting) = (b.request("nadia").await?, b.request("karim").await?);
    for id in [done, waiting] {
        b.message(id, "Salam", None, 0).await?;
        b.asked(id, 0).await?;
    }
    let job = b.taken(0).await?.ok_or("passage")?;
    b.done(job.id, Ok(&written("Bonjour")), WORST, 0).await?;
    let left = async || -> R<(i64, i64)> {
        Ok(sqlx::query_as("SELECT count(*), count(body) FROM ai_runs LEFT JOIN ai_drafts ON run_id = id")
            .fetch_one(&b.pool)
            .await?)
    };
    let secs = |age: Duration| i64::try_from(age.as_secs());
    for (age, removed, rows) in [
        (limits::AI_RUN_OPEN_MAX_AGE, (0, 1), ((2, 1), (1, 1))),
        (limits::DRAFT_KEEP, (0, 1), ((1, 1), (1, 0))),
        (limits::AI_RUN_KEEP, (0, 1), ((1, 0), (0, 0))),
    ] {
        assert_eq!(purge(&b.app, at(secs(age)?)?).await?, removed.0);
        assert_eq!(left().await?, rows.0);
        assert_eq!(purge(&b.app, at(secs(age)? + 1)?).await?, removed.1);
        assert_eq!(left().await?, rows.1);
        assert!(!matches!(b.state(done).await?, Some(State::Written(_))) || rows.1.1 == 1);
    }
    Ok(())
}

/// Un passage pris tard n'est pas oublié en plein calcul : son jour court depuis son départ.
#[tokio::test]
async fn ac_p6_t5_a_run_taken_late_is_not_forgotten() -> R {
    let b = bench().await?;
    let id = b.request("nadia").await?;
    b.message(id, "Salam", None, 0).await?;
    b.asked(id, 0).await?;
    let day = i64::try_from(limits::AI_RUN_OPEN_MAX_AGE.as_secs())?;
    assert!(b.taken(day).await?.is_some());
    assert_eq!(purge(&b.app, at(day + 1)?).await?, 0);
    assert_eq!(purge(&b.app, at(2 * day + 1)?).await?, 1);
    Ok(())
}

/// Un agent attend tant que personne n'a commencé son brouillon.
#[tokio::test]
async fn ac_p6_t7_agent_waits_until_taken() -> R {
    let b = bench().await?;
    let waits = async || Ok::<_, Box<dyn std::error::Error>>(waiting(&mut *b.app.acquire().await?).await?);
    assert!(!waits().await?);
    let id = b.request("nadia").await?;
    b.message(id, "Salam", None, 0).await?;
    b.asked(id, 1).await?;
    assert!(waits().await?);
    b.taken(2).await?.ok_or("passage")?;
    assert!(!waits().await?);
    Ok(())
}

/// P6-T12b : rien n'est parti vers le service, la trace ne nomme plus que le modèle du serveur ; un passage fini ne change plus.
#[tokio::test]
async fn ac_p6_t12_trace_names_who_really_wrote() -> R {
    let b = bench().await?;
    let conversation = b.request("yacine").await?;
    b.message(conversation, "Bonjour", Some("fr"), 0).await?;
    b.asked(conversation, 1).await?;
    let job = b.taken(2).await?.ok_or("passage")?;
    let named = async || -> R<(String, i32)> {
        let trace = sqlx::query_as("SELECT model, rules_version::int FROM ai_runs");
        Ok(trace.fetch_one(&b.pool).await?)
    };
    assert_eq!(named().await?, ("modele-essai".to_owned(), 2));
    stayed_here(&mut *b.app.acquire().await?, job.id, "modele-local", 7).await?;
    assert_eq!(named().await?, ("modele-local".to_owned(), 7));
    assert!(b.done(job.id, Err(Reason::NotCovered), Usage::default(), 3).await?);
    stayed_here(&mut *b.app.acquire().await?, job.id, "modele-tardif", 9).await?;
    assert_eq!(named().await?, ("modele-local".to_owned(), 7));
    Ok(())
}
