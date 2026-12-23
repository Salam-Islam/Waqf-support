//! P1-T12f1 : brouillons d'une réponse (SPEC F-COLLAB-5), par agent et par demande, effacés à l'envoi et oubliés après
//! `DRAFT_KEEP`. Données inventées, domaines `example.*`.

use domain::authz::{CanReply, can_reply};
use domain::decide::{Command, State, decide};
use domain::reply::ReplyBody;
use domain::response_actions::MacroActions;
use domain::role::Role;
use domain::{AgentId, ConversationId, Timestamp, Version, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{PgRepo, RepoError};
use store::drafts::{self, Saved};
use store::reply::{QueuedReply, new_message_id, queue_public_reply};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AISHA: &str = "0190a8f0-0000-7000-8000-00000000000a";
const BILAL: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_205_600_000_000;

fn at(offset_secs: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + offset_secs * 1_000_000)?)
}

fn body(text: &str) -> R<ReplyBody> {
    Ok(ReplyBody::parse(text)?)
}

async fn agent(pool: &PgPool, id: &str) -> R<CanReply> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', 'agent')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(can_reply(&testkit::active_principal(AgentId::parse(id)?, Role::Agent)?)?)
}

/// Une demande ouverte, avec une boîte et une adresse de contact : on peut y répondre.
async fn conversation(pool: &PgPool) -> R<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id, status)
                    SELECT 'c' || gen_random_uuid() || '@example.net', id, 'verified' FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
         SELECT c.id, b.id, 'email', 'open', now() FROM c, b RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

/// Les connexions de l'application agissent en `app_rw`.
async fn app_pool(pool: &PgPool) -> R<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

/// Chaque agent a son brouillon par demande ; un nouvel enregistrement remplace le précédent ; `clear` l'efface.
#[tokio::test]
async fn ac_p1_t12_draft_saved_per_agent_and_conversation() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = agent(&pool, AISHA).await?;
    let bilal = agent(&pool, BILAL).await?;
    let first = conversation(&pool).await?;
    let second = conversation(&pool).await?;
    let app = app_pool(&pool).await?;
    assert!(drafts::read(&mut *app.acquire().await?, &aisha, first).await?.is_none());
    drafts::save(&app, &aisha, first, &body("Salam,\nje regarde.")?, Version::new(3)?, None, at(0)?).await?;
    drafts::save(&app, &bilal, first, &body("Bonjour")?, Version::new(3)?, None, at(1)?).await?;
    drafts::save(&app, &aisha, second, &body("Autre demande")?, Version::new(0)?, None, at(2)?).await?;
    let read = drafts::read(&mut *app.acquire().await?, &aisha, first).await?.ok_or("brouillon d'Aïsha")?;
    assert_eq!(
        (read.body.as_str(), read.base_version, read.updated_at),
        ("Salam,\nje regarde.", Version::new(3)?, at(0)?)
    );
    drafts::save(&app, &aisha, first, &body("Salam,\nc'est réglé.")?, Version::new(4)?, Some(at(0)?), at(5)?).await?;
    // Un enregistrement parti plus tôt et arrivé plus tard (deux onglets) ne remplace pas le plus récent.
    let late = drafts::save(&app, &aisha, first, &body("Salam")?, Version::new(4)?, Some(at(0)?), at(4)?).await?;
    assert!(matches!(late, Saved::Newer(ref draft) if draft.body == "Salam,\nc'est réglé."), "{late:?}");
    let read = drafts::read(&mut *app.acquire().await?, &aisha, first).await?.ok_or("brouillon remplacé")?;
    assert_eq!(
        (read.body.as_str(), read.base_version, read.updated_at),
        ("Salam,\nc'est réglé.", Version::new(4)?, at(5)?)
    );
    assert_eq!(
        drafts::read(&mut *app.acquire().await?, &bilal, first).await?.map(|d| d.body),
        Some("Bonjour".to_owned())
    );
    drafts::clear(&app, &aisha, first, Some(at(5)?)).await?;
    assert!(drafts::read(&mut *app.acquire().await?, &aisha, first).await?.is_none());
    assert!(
        drafts::read(&mut *app.acquire().await?, &bilal, first).await?.is_some(),
        "le brouillon d'un collègue reste"
    );
    assert!(
        drafts::read(&mut *app.acquire().await?, &aisha, second).await?.is_some(),
        "celui d'une autre demande aussi"
    );
    drafts::clear(&app, &aisha, first, None).await?; // rien à effacer : pas d'erreur
    // Demande inconnue : rien n'est écrit.
    let unknown = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    let saved = drafts::save(&app, &aisha, unknown, &body("x")?, Version::new(0)?, None, at(0)?).await;
    assert!(matches!(saved, Err(RepoError::NotFound)), "{saved:?}");
    Ok(())
}

/// La réponse mise en file efface le brouillon de son auteur dans la même transaction, pas celui d'un collègue. Un
/// enregistrement parti avant l'envoi et arrivé après (version vue plus ancienne) ne fait pas revenir le texte envoyé ;
/// un nouveau brouillon, sur la page rechargée après l'envoi, s'enregistre.
#[tokio::test]
async fn ac_p1_t12_draft_cleared_when_reply_queued() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = agent(&pool, AISHA).await?;
    let bilal = agent(&pool, BILAL).await?;
    let id = conversation(&pool).await?;
    let app = app_pool(&pool).await?;
    drafts::save(&app, &aisha, id, &body("Salam")?, Version::new(0)?, None, at(0)?).await?;
    drafts::save(&app, &bilal, id, &body("Bonjour")?, Version::new(0)?, None, at(0)?).await?;
    let state = State::Opened(Box::new(PgRepo::new(app.clone()).load(id).await?.ok_or("absente")?));
    let State::Opened(c) = &state else { return Err("absente".into()) };
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AISHA)?, Role::Agent)?)?;
    let command = Command::SendPublicReply { cap, expected: c.version(), message: new_message_id(&app).await? };
    let decided = decide(&state, command, at(10)?)?;
    queue_public_reply(
        &app,
        QueuedReply {
            decided: &decided,
            body: &body("Salam")?,
            now: at(10)?,
            cancel: domain::reply::CancelWindow::default(),
            actions: &MacroActions::none(),
            files: &[],
        },
    )
    .await?;
    assert!(drafts::read(&mut *app.acquire().await?, &aisha, id).await?.is_none());
    assert!(drafts::read(&mut *app.acquire().await?, &bilal, id).await?.is_some());
    let stale = drafts::save(&app, &aisha, id, &body("Salam")?, Version::new(0)?, None, at(11)?).await?;
    assert_eq!(stale, Saved::Superseded);
    assert!(drafts::read(&mut *app.acquire().await?, &aisha, id).await?.is_none(), "le texte envoyé ne revient pas");
    let fresh = drafts::save(&app, &aisha, id, &body("Autre chose")?, Version::new(1)?, None, at(12)?).await?;
    assert_eq!(fresh, Saved::Written(at(12)?));
    assert_eq!(
        drafts::read(&mut *app.acquire().await?, &aisha, id).await?.map(|d| d.body),
        Some("Autre chose".to_owned())
    );
    Ok(())
}

/// Un brouillon non touché depuis `DRAFT_KEEP` est oublié ; un plus récent reste.
#[tokio::test]
async fn ac_p1_t12_draft_purged_after_keep() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = agent(&pool, AISHA).await?;
    let bilal = agent(&pool, BILAL).await?;
    let id = conversation(&pool).await?;
    let app = app_pool(&pool).await?;
    let keep = i64::try_from(limits::DRAFT_KEEP.as_secs())?;
    drafts::save(&app, &aisha, id, &body("Ancien")?, Version::new(0)?, None, at(0)?).await?;
    drafts::save(&app, &bilal, id, &body("Récent")?, Version::new(0)?, None, at(1)?).await?;
    assert_eq!(drafts::purge(&app, at(keep)?).await?, 0, "pile à la limite : gardé");
    assert_eq!(drafts::purge(&app, at(keep + 1)?).await?, 1);
    assert!(drafts::read(&mut *app.acquire().await?, &aisha, id).await?.is_none());
    assert!(drafts::read(&mut *app.acquire().await?, &bilal, id).await?.is_some());
    Ok(())
}

/// Audit du 22 déc. 2026 (E2) : un enregistrement dit quel brouillon l'onglet connaît (`seen`). Si un autre onglet ou un
/// autre poste a écrit depuis, rien n'est remplacé ni effacé, et le plus récent est rendu ; le connaître permet d'écrire.
#[tokio::test]
async fn ac_p1_t12_newer_draft_never_overwritten() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = agent(&pool, AISHA).await?;
    let id = conversation(&pool).await?;
    let app = app_pool(&pool).await?;
    let v = Version::new(0)?;
    assert_eq!(drafts::save(&app, &aisha, id, &body("vieux")?, v, None, at(0)?).await?, Saved::Written(at(0)?));
    assert_eq!(
        drafts::save(&app, &aisha, id, &body("complet")?, v, Some(at(0)?), at(1)?).await?,
        Saved::Written(at(1)?)
    );
    let newer = Saved::Newer(drafts::Draft { body: "complet".to_owned(), base_version: v, updated_at: at(1)? });
    for seen in [None, Some(at(0)?)] {
        assert_eq!(drafts::save(&app, &aisha, id, &body("vieux, suite")?, v, seen, at(2)?).await?, newer);
        assert_eq!(drafts::clear(&app, &aisha, id, seen).await?, newer);
    }
    let kept = drafts::read(&mut *app.acquire().await?, &aisha, id).await?;
    assert_eq!(kept.map(|d| d.body).as_deref(), Some("complet"));
    assert_eq!(
        drafts::save(&app, &aisha, id, &body("choisi")?, v, Some(at(1)?), at(3)?).await?,
        Saved::Written(at(3)?)
    );
    assert_eq!(drafts::clear(&app, &aisha, id, Some(at(3)?)).await?, Saved::Cleared);
    assert!(drafts::read(&mut *app.acquire().await?, &aisha, id).await?.is_none());
    Ok(())
}

/// Attend que `count` connexions de la base soient arrêtées sur un verrou.
async fn blocked(pool: &PgPool, count: i64) -> R {
    for _ in 0..300 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting == count {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(format!("{count} attentes de verrou jamais vues").into())
}

/// Audit du 22 déc. 2026 (B10) : le premier enregistrement d'un brouillon pendant l'envoi du même agent. L'envoi prend la
/// demande puis le brouillon ; l'enregistrement suit le même ordre : les deux aboutissent, sans interblocage.
#[tokio::test]
async fn ac_p1_t12_first_draft_during_a_send_never_deadlocks() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let aisha = agent(&pool, AISHA).await?;
    let id = conversation(&pool).await?;
    let app = app_pool(&pool).await?;
    let state = State::Opened(Box::new(PgRepo::new(app.clone()).load(id).await?.ok_or("absente")?));
    let State::Opened(c) = &state else { return Err("absente".into()) };
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AISHA)?, Role::Agent)?)?;
    let command = Command::SendPublicReply { cap, expected: c.version(), message: new_message_id(&app).await? };
    let decided = decide(&state, command, at(10)?)?;
    // La boîte tenue ailleurs arrête l'envoi quand il a déjà pris la demande.
    let mut mailbox = pool.begin().await?;
    sqlx::query("SELECT 1 FROM mailboxes FOR UPDATE").execute(&mut *mailbox).await?;
    let (sender, text, now) = (app.clone(), body("Salam")?, at(10)?);
    let sending = tokio::spawn(async move {
        let actions = MacroActions::none();
        let cancel = domain::reply::CancelWindow::default();
        let reply = QueuedReply { decided: &decided, body: &text, now, cancel, actions: &actions, files: &[] };
        queue_public_reply(&sender, reply).await
    });
    blocked(&pool, 1).await?;
    let (saver, text, seen, now) = (app.clone(), body("Salam")?, Version::new(0)?, at(10)?);
    let saving = tokio::spawn(async move { drafts::save(&saver, &aisha, id, &text, seen, None, now).await });
    blocked(&pool, 2).await?;
    mailbox.rollback().await?;
    sending.await??;
    assert_eq!(saving.await??, Saved::Superseded, "l'envoi est passé d'abord");
    Ok(())
}
