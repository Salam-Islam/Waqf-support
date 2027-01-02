//! P6-T4a (migration 0219) : étiquette que l'IA propose à l'arrivée d'une demande. Rôle de l'application, données inventées.

use domain::ai_run::Usage;
use domain::authz::{CanAssign, can_assign};
use domain::role::Role;
use domain::{AgentId, ConversationId, TagId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ai_runs::{self, Plan};
use store::ai_tags::{claim, dismiss, finish, interrupt, proposed, purge, wanted};
use store::conversation::RepoError;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_121_600_000_000;
const WORST: Usage = Usage { calls: 1, input_tokens: 24_000, output_tokens: 200 };
const PLAN: Plan<'static> = Plan { model: "modele-essai", rules_version: 1, worst: WORST };

fn at(secs: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + secs * 1_000_000)?)
}

struct Bench {
    /// Superutilisateur : prépare et relit.
    pool: PgPool,
    /// Le rôle de l'application.
    app: PgPool,
    cap: CanAssign,
    conversation: ConversationId,
    tag: TagId,
    _db: testkit::db::TestDb,
}

/// Une demande de Nadia arrivée il y a une minute, et l'étiquette « Écran ».
async fn bench() -> R<Bench> {
    let (pool, db) = testkit::db::fresh().await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('aisha@example.org', 'Aïsha', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let cap = can_assign(&testkit::active_principal(AgentId::parse(&id)?, Role::Agent)?)?;
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let tag = tag(&pool, "ecran").await?;
    let conversation = request(&pool, "Nadia", -60).await?;
    Ok(Bench { pool, app, cap, conversation, tag, _db: db })
}

async fn tag(pool: &PgPool, slug: &str) -> R<TagId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ($1, '{\"fr\":\"É\",\"ar\":\"ش\",\"en\":\"S\"}', '#336699') RETURNING id::text",
    )
    .bind(slug)
    .fetch_one(pool)
    .await?;
    Ok(TagId::parse(&id)?)
}

/// Une demande par email de `name`, arrivée à `secs`, avec son premier message.
async fn request(pool: &PgPool, name: &str, secs: i64) -> R<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT lower($1) || '@example.net', id FROM c),
              r AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, created_at)
                    SELECT id, 'email', 'Écran noir', 'open', now(), 'epoch'::timestamptz + $2 * interval '1 microsecond'
                    FROM c RETURNING id, contact_id, created_at)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, created_at)
         SELECT id, 'inbound', contact_id, 'Mon écran est noir > cité', 'Mon écran est noir', created_at FROM r
         RETURNING conversation_id::text",
    )
    .bind(name)
    .bind(NOW + secs * 1_000_000)
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

impl Bench {
    async fn sql(&self, sql: &'static str) -> R {
        sqlx::query(sql).execute(&self.pool).await?;
        Ok(())
    }

    async fn claimed(&self) -> R<Option<ConversationId>> {
        Ok(claim(&mut *self.app.acquire().await?, PLAN, at(0)?).await?.map(|job| job.conversation))
    }

    async fn finished(&self, tag: Option<TagId>) -> R<bool> {
        let used = Usage { calls: 1, input_tokens: 700, output_tokens: 9 };
        Ok(finish(&mut *self.app.acquire().await?, self.conversation, tag, used, at(5)?).await?)
    }

    async fn proposed(&self) -> R<Option<TagId>> {
        Ok(proposed(&mut *self.app.acquire().await?, &self.cap, self.conversation).await?)
    }

    async fn spent(&self) -> R<Usage> {
        Ok(ai_runs::spent(&mut *self.app.acquire().await?, at(0)?).await?)
    }

    /// Une demande lue, avec cette proposition.
    async fn with_proposal() -> R<Self> {
        let b = bench().await?;
        assert_eq!(b.claimed().await?, Some(b.conversation));
        assert!(b.finished(Some(b.tag)).await?);
        Ok(b)
    }
}

/// La demande est lue une seule fois, objet compris, avec ce qu'il faut masquer ; la proposition ne pose rien et la dépense réelle
/// remplace le pire.
#[tokio::test]
async fn ac_p6_t4_new_request_is_read_once_and_nothing_is_set() -> R {
    let b = bench().await?;
    assert_eq!(b.proposed().await?, None, "rien avant la lecture");
    let job = claim(&mut *b.app.acquire().await?, PLAN, at(0)?).await?.ok_or("rien à lire")?;
    assert_eq!((job.conversation, job.text.as_str()), (b.conversation, "Objet : Écran noir\n\nMon écran est noir"));
    assert_eq!(
        (job.names.as_slice(), job.addresses.as_slice()),
        (&["Nadia".to_owned()][..], &["nadia@example.net".to_owned()][..])
    );
    assert!(!format!("{job:?}").contains("noir"), "le journal ne montre pas la demande");
    assert_eq!((b.spent().await?, b.proposed().await?), (WORST, None));
    assert!(b.finished(Some(b.tag)).await?);
    assert!(!b.finished(None).await?, "déjà finie");
    assert_eq!(b.proposed().await?, Some(b.tag));
    assert_eq!(b.spent().await?, Usage { calls: 1, input_tokens: 700, output_tokens: 9 });
    assert_eq!(b.claimed().await?, None, "jamais relue");
    let untouched: (i64, i64, String, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM conversation_tags), (SELECT count(*) FROM conversation_events), status::text, version FROM conversations",
    )
    .fetch_one(&b.pool)
    .await?;
    assert_eq!(untouched, (0, 0, "open".to_owned(), 0), "l'IA ne classe pas");
    Ok(())
}

/// Chaque demande qui n'est pas à lire, une raison à la fois.
#[tokio::test]
async fn ac_p6_t4_only_a_fresh_untagged_request_of_a_person_is_read() -> R {
    let automatic =
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
                     SELECT id, sha256('m'), sha256('r'), 'nadia@example.net', '{}', 'bulk' FROM messages";
    for (why, setup) in [
        (
            "étiquetée",
            "INSERT INTO conversation_tags (conversation_id, tag_id) SELECT c.id, t.id FROM conversations c, tags t",
        ),
        ("catalogue vide", "UPDATE tags SET archived_at = now()"),
        ("automatique", automatic),
        ("résolue", "UPDATE conversations SET status = 'resolved', status_by_kind = 'system'"),
        ("close", "UPDATE conversations SET status = 'closed'"),
        ("indésirable", "UPDATE conversations SET status = 'spam', status_by_kind = 'system'"),
        (
            "écrite par l'équipe",
            "UPDATE messages SET kind = 'public_reply', author_contact_id = NULL, author_agent_id = (SELECT id FROM agents)",
        ),
    ] {
        let b = bench().await?;
        b.sql(setup).await?;
        assert_eq!(b.claimed().await?, None, "{why}");
    }
    let b = bench().await?;
    b.sql("UPDATE conversations SET status = 'pending'").await?;
    assert_eq!(b.claimed().await?, Some(b.conversation), "encore en cours");
    Ok(())
}

/// Au-delà de `AI_TAG_MAX_AGE`, une demande n'est plus lue : allumer la fonction ne relit pas l'historique. La plus ancienne d'abord.
#[tokio::test]
async fn ac_p6_t4_old_requests_are_left_and_the_oldest_goes_first() -> R {
    let b = bench().await?;
    let day = i64::try_from(limits::AI_TAG_MAX_AGE.as_secs())?;
    request(&b.pool, "Karim", -day).await?;
    let first = request(&b.pool, "Salma", 1 - day).await?;
    assert_eq!(b.claimed().await?, Some(first));
    assert_eq!(b.claimed().await?, Some(b.conversation));
    assert_eq!(b.claimed().await?, None);
    Ok(())
}

/// Une demande qu'un effacement ou une fusion tient attend le passage suivant, sans bloquer la tâche ni les autres demandes.
#[tokio::test]
async fn ac_p6_t4_request_held_elsewhere_waits_its_turn() -> R {
    let b = bench().await?;
    let mut tx = b.pool.begin().await?;
    sqlx::query("SELECT 1 FROM conversations FOR UPDATE").execute(&mut *tx).await?;
    let next = request(&b.pool, "Salma", -30).await?;
    assert_eq!(b.claimed().await?, Some(next));
    assert_eq!(b.claimed().await?, None);
    tx.commit().await?;
    assert_eq!(b.claimed().await?, Some(b.conversation));
    Ok(())
}

/// Un objet trop long est laissé : le couper montrerait le début d'un nom. Hors de l'email, l'objet vient de l'outil.
#[tokio::test]
async fn ac_p6_t4_subject_read_whole_or_not_at_all() -> R {
    let long = "UPDATE conversations SET subject = repeat('a', 2000)";
    for setup in [long, "UPDATE conversations SET subject = ' '", "UPDATE conversations SET channel = 'widget'"] {
        let b = bench().await?;
        b.sql(setup).await?;
        let job = claim(&mut *b.app.acquire().await?, PLAN, at(0)?).await?.ok_or("rien à lire")?;
        assert_eq!(job.text, "Mon écran est noir", "{setup}");
    }
    Ok(())
}

/// AC : une étiquette archivée depuis, ou inconnue, n'est jamais montrée ; une fois posée ou écartée, la proposition disparaît, et
/// elle ne revient pas si l'étiquette est retirée.
#[tokio::test]
async fn ac_p6_t4_unknown_tag_ignored() -> R {
    let tagged = "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id, at)
                  SELECT c.id, 'Tagged', '{}', 'agent', a.id, now() FROM conversations c, agents a";
    for (setup, back) in
        [("UPDATE tags SET archived_at = now()", Some("UPDATE tags SET archived_at = NULL")), (tagged, None)]
    {
        let b = Bench::with_proposal().await?;
        b.sql(setup).await?;
        assert_eq!(b.proposed().await?, None, "{setup}");
        if let Some(back) = back {
            b.sql(back).await?;
            assert_eq!(b.proposed().await?, Some(b.tag));
        }
    }
    let b = bench().await?;
    b.claimed().await?;
    let unknown = TagId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    let refused = finish(&mut *b.app.acquire().await?, b.conversation, Some(unknown), WORST, at(5)?).await;
    assert!(matches!(refused, Err(RepoError::Database { .. })), "{refused:?}");
    assert!(b.finished(None).await?, "aucune étiquette ne convient");
    assert_eq!(b.proposed().await?, None);
    Ok(())
}

/// Écartée par un agent, pour toute l'équipe ; seulement la proposition qu'il a vue, et une seule fois.
#[tokio::test]
async fn ac_p6_t4_dismissed_proposal_is_gone_for_everyone() -> R {
    let b = Bench::with_proposal().await?;
    let other = tag(&b.pool, "autre").await?;
    let mut conn = b.app.acquire().await?;
    assert!(!dismiss(&mut conn, &b.cap, b.conversation, other, at(9)?).await?, "une autre étiquette");
    assert_eq!(b.proposed().await?, Some(b.tag));
    assert!(dismiss(&mut conn, &b.cap, b.conversation, b.tag, at(9)?).await?);
    assert!(!dismiss(&mut conn, &b.cap, b.conversation, b.tag, at(9)?).await?, "déjà écartée");
    assert_eq!(b.proposed().await?, None);
    let by: String = sqlx::query_scalar("SELECT dismissed_by::text FROM ai_tags").fetch_one(&b.pool).await?;
    assert_eq!(by, b.cap.agent().to_string());
    Ok(())
}

/// La lecture s'arrête si la fonction ou l'IA est éteinte, ou si elle est finie ; coupée par un arrêt, elle garde sa dépense au pire.
#[tokio::test]
async fn ac_p6_t4_reading_no_longer_wanted_or_cut() -> R {
    let b = bench().await?;
    let mut conn = b.app.acquire().await?;
    b.sql("UPDATE service_settings SET ai_on = true, ai_uses = '{tags:server}'").await?;
    assert!(!wanted(&mut conn, b.conversation).await?, "pas commencée");
    b.claimed().await?;
    assert!(wanted(&mut conn, b.conversation).await?);
    for off in ["UPDATE service_settings SET ai_on = false", "UPDATE service_settings SET ai_on = true, ai_uses = '{}'"]
    {
        b.sql(off).await?;
        assert!(!wanted(&mut conn, b.conversation).await?, "{off}");
    }
    b.sql("UPDATE service_settings SET ai_uses = '{tags:server}'").await?;
    assert_eq!((interrupt(&mut conn, at(9)?).await?, interrupt(&mut conn, at(9)?).await?), (1, 0));
    assert!(!wanted(&mut conn, b.conversation).await?, "finie");
    assert_eq!((b.spent().await?, b.proposed().await?), (WORST, None));
    Ok(())
}

/// Oubliée après `DRAFT_KEEP`, pas avant.
#[tokio::test]
async fn ac_p6_t4_proposal_forgotten_with_the_other_ai_texts() -> R {
    let b = Bench::with_proposal().await?;
    let keep = i64::try_from(limits::DRAFT_KEEP.as_secs())?;
    assert_eq!(purge(&b.app, at(keep)?).await?, 0);
    assert_eq!(purge(&b.app, at(keep + 1)?).await?, 1);
    assert_eq!(b.proposed().await?, None);
    Ok(())
}

/// Une demande à lire ne montre ni son texte ni son contact dans une trace.
#[tokio::test]
async fn ac_p6_t4_job_trace_hides_the_request() -> R {
    let b = bench().await?;
    let job = claim(&mut *b.app.acquire().await?, PLAN, at(0)?).await?.ok_or("aucune demande")?;
    assert_eq!(format!("{job:?}"), format!("Job({}, {} octets)", b.conversation, job.text.len()));
    Ok(())
}
