//! P3-T3 : page de suivi d'une demande du formulaire (F-WIDGET-4b et 5, AC-WIDGET-6). Ouvrir le lien ne change rien ;
//! le confirmer rattache la demande à la fiche de l'adresse. En `app_rw` comme l'application, données inventées.

use std::time::Duration;

use domain::contact_form::ContactMessage;
use domain::inbox::InboxView;
use domain::service_settings::Kept;
use domain::sla::SlaPolicy;
use domain::tracking::TrackingToken;
use domain::{AgentId, ConversationNumber, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::inbox;
use store::tracking::{Replied, Tracked, confirm, disown, read, reply};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TYPED: &str = "nadia@example.net";
const NOW: i64 = 1_798_000_000_000_000;
const US: Duration = Duration::from_micros(1);

fn now() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn after(delay: Duration) -> TestResult<Timestamp> {
    Ok(now()?.checked_add(delay)?)
}

fn token(n: u8) -> TrackingToken {
    TrackingToken::from_bytes([n; 16])
}

async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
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

/// Demande du formulaire et son lien `n`, écrits à `now()`, au nom d'une fiche provisoire neuve ; rend son identifiant.
async fn request(admin: &PgPool, n: u8) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now),
              k AS (INSERT INTO contacts (unverified_email) VALUES ('Nadia@example.net') RETURNING id),
              c AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT k.id, 'widget', 'open', t.now FROM k, t RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                    SELECT c.id, 'inbound', k.id, 'Bonjour ' || $2, t.now FROM c, k, t),
              j AS (INSERT INTO tracking_tokens (token_hash, conversation_id, created_at, expires_at)
                    SELECT sha256(decode(repeat(lpad(to_hex($2), 2, '0'), 16), 'hex')), c.id, t.now,
                           t.now + $3::bigint * interval '1 second' FROM c, t)
         SELECT id::text FROM c",
    )
    .bind(NOW)
    .bind(i32::from(n))
    .bind(i64::try_from(limits::TRACKING_TOKEN_VALIDITY.as_secs())?)
    .fetch_one(admin)
    .await?)
}

/// Fiche à deux adresses : la plus ancienne, puis celle tapée dans le formulaire.
async fn card(admin: &PgPool) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id, created_at)
                    SELECT x.email, k.id, x.at::timestamptz FROM k,
                           (VALUES ('ancienne@example.net', '2026-01-01'), ('nadia@example.net', '2026-02-01')) x (email, at))
         SELECT id::text FROM k",
    )
    .fetch_one(admin)
    .await?)
}

async fn text(admin: &PgPool, sql: &'static str) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(sql).fetch_one(admin).await?)
}

/// Tout ce que la confirmation peut changer, ligne à ligne.
const STATE: &str = "SELECT concat_ws(' ', (SELECT string_agg(k::text, ' ' ORDER BY k.id) FROM contacts k),
    (SELECT string_agg(e::text, ' ' ORDER BY e.email) FROM contact_emails e), (SELECT string_agg(c::text, ' ' ORDER BY c.id) FROM conversations c),
    (SELECT string_agg(m::text, ' ' ORDER BY m.id) FROM messages m), (SELECT string_agg(j::text, ' ') FROM tracking_tokens j),
    (SELECT count(*) FROM audit.audit_log))";

fn shown(tracked: Option<Tracked>) -> TestResult<Vec<(bool, String)>> {
    Ok(tracked.ok_or("lien refusé")?.messages.into_iter().map(|m| (m.ours, m.body)).collect())
}

/// Lire deux fois n'écrit rien (les antivirus ouvrent les liens) et ne montre que les échanges publics de cette personne.
#[tokio::test]
async fn ac_p3_t3_open_link_changes_nothing() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = request(&admin, 1).await?;
    request(&admin, 2).await?;
    sqlx::query(
        "WITH a AS (INSERT INTO agents (id, email, display_name, role)
                    VALUES ('0190a8f0-0000-7000-8000-000000000001', 'aicha@example.org', 'Aïcha', 'agent') RETURNING id),
              o AS (INSERT INTO contacts (display_name) VALUES ('Collègue') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_agent_id, author_contact_id, body_text, body_new_text, delivery, created_at)
         SELECT $1::uuid, x.kind::message_kind, CASE WHEN x.who = 'agent' THEN a.id END, CASE WHEN x.who = 'autre' THEN o.id END,
                x.body, x.new, x.delivery::message_delivery,
                'epoch'::timestamptz + $2::bigint * interval '1 microsecond' + x.n * interval '1 minute'
         FROM a, o, (VALUES (1, 'public_reply', 'agent', 'Réponse partie', NULL, 'sent'),
                            (2, 'public_reply', 'agent', 'Réponse en file', NULL, 'queued'),
                            (3, 'public_reply', 'agent', 'Réponse annulée', NULL, 'cancelled'),
                            (4, 'internal_note', 'agent', 'Note', NULL, 'none'),
                            (5, 'inbound', 'autre', 'Email d''un collègue', NULL, 'none'),
                            (6, 'inbound', 'autre', 'Ma réponse par email', 'Ma réponse', 'none'),
                            (7, 'inbound', 'autre', 'Usurpé', NULL, 'none')) x (n, kind, who, body, new, delivery)",
    )
    .bind(&id)
    .bind(NOW)
    .execute(&admin)
    .await?;
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, category, auth_results, attached_unverified)
         SELECT id, sha256(id::text::bytea), sha256(('r' || id::text)::bytea), CASE WHEN body_text LIKE 'Email%' THEN 'karim@example.net' ELSE 'nadia@example.net' END,
                'human', '{}', body_text = 'Usurpé' FROM messages WHERE body_text IN ('Email d''un collègue', 'Ma réponse par email', 'Usurpé')",
    )
    .execute(&admin)
    .await?;
    let before = text(&admin, STATE).await?;
    for _ in 0..2 {
        let tracked = read(&pool, &token(1), now()?).await?;
        assert_eq!(tracked.as_ref().map(|t| t.confirmed), Some(false));
        assert_eq!(
            shown(tracked)?,
            [(false, "Bonjour 1".to_owned()), (true, "Réponse partie".to_owned()), (false, "Ma réponse".to_owned())]
        );
    }
    assert_eq!(text(&admin, STATE).await?, before);
    Ok(())
}

/// Un lien vaut 90 jours après le dernier échange public, puis plus rien ; ni inconnu, ni révoqué, ni en spam.
#[tokio::test]
async fn ac_p3_t3_link_lives_ninety_days_after_last_exchange() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = request(&admin, 1).await?;
    let validity = limits::TRACKING_TOKEN_VALIDITY;
    assert!(read(&pool, &token(9), now()?).await?.is_none(), "inconnu");
    assert!(read(&pool, &token(1), after(validity - US)?).await?.is_some());
    assert!(read(&pool, &token(1), after(validity)?).await?.is_none(), "échu");
    assert!(!confirm(&pool, &token(1), after(validity)?).await?);
    // Un message de la personne, trente jours plus tard, prolonge le lien et le garde de la purge.
    let later = Duration::from_hours(30 * 24);
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT id, 'inbound', contact_id, 'Encore', 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'
         FROM conversations WHERE id = $1::uuid",
    )
    .bind(&id)
    .bind(after(later)?.as_unix_micros())
    .execute(&admin)
    .await?;
    let end = later + validity;
    assert!(read(&pool, &token(1), after(end - US)?).await?.is_some());
    assert!(read(&pool, &token(1), after(end)?).await?.is_none());
    // Une note de l'équipe n'est pas un échange avec la personne : elle ne prolonge rien.
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('note@example.org', 'X', 'agent') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, created_at)
         SELECT $1::uuid, 'internal_note', a.id, 'Note', 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' FROM a",
    )
    .bind(&id)
    .bind(after(end)?.as_unix_micros())
    .execute(&admin)
    .await?;
    assert!(read(&pool, &token(1), after(end)?).await?.is_none(), "une note ne rouvre pas le lien");
    let keep = limits::ACCESS_TRACE_KEEP;
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), after(end + keep)?).await?, 0);
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), after(end + keep + US)?).await?, 1);
    for (n, change) in [
        (2, "UPDATE conversations SET status = 'spam', status_by_kind = 'system'"),
        (3, "UPDATE tracking_tokens SET revoked_at = created_at"),
    ] {
        request(&admin, n).await?;
        assert!(read(&pool, &token(n), now()?).await?.is_some());
        sqlx::query(change).execute(&admin).await?;
        assert!(read(&pool, &token(n), now()?).await?.is_none(), "{change}");
        assert!(!confirm(&pool, &token(n), now()?).await?, "{change}");
    }
    Ok(())
}

/// AC-WIDGET-6 : la demande rejoint la fiche de l'adresse à la confirmation seulement. On répond toujours à l'adresse tapée, même
/// si la fiche en a une plus ancienne ; confirmer deux fois ne change plus rien.
#[tokio::test]
async fn ac_p3_t3_confirm_links_provisional_contact() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let card = card(&admin).await?;
    let id = request(&admin, 1).await?;
    let other = request(&admin, 2).await?;
    let contact = |id: String| {
        let admin = admin.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT contact_id::text FROM conversations WHERE id = $1::uuid")
                .bind(id)
                .fetch_one(&admin)
                .await
        }
    };
    let provisional = contact(id.clone()).await?;
    // Ce que l'équipe a écrit sur la fiche provisoire suit (P1-T16d), sans rien remplacer.
    sqlx::query("UPDATE contacts SET notes = 'imam', locale = 'ar', mosque_ref = 'lilas' WHERE id = $1::uuid")
        .bind(&provisional)
        .execute(&admin)
        .await?;
    sqlx::query("UPDATE contacts SET notes = 'le soir', locale = 'fr' WHERE id = $1::uuid")
        .bind(&card)
        .execute(&admin)
        .await?;
    assert!(confirm(&pool, &token(1), now()?).await?);
    assert_eq!(contact(id.clone()).await?, card);
    assert_ne!(contact(other).await?, card, "l'autre demande attend son propre lien");
    let left: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT unverified_email::text, merged_into::text FROM contacts WHERE id = $1::uuid")
            .bind(&provisional)
            .fetch_one(&admin)
            .await?;
    assert_eq!(left, (None, Some(card.clone())));
    let kept: (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as("SELECT notes, locale, mosque_ref FROM contacts WHERE id = $1::uuid")
            .bind(&card)
            .fetch_one(&admin)
            .await?;
    let double: Option<String> = sqlx::query_scalar("SELECT notes FROM contacts WHERE id = $1::uuid")
        .bind(&provisional)
        .fetch_one(&admin)
        .await?;
    assert_eq!(double, None, "les notes ne sont qu'à un endroit");
    assert_eq!(kept, (Some("le soir\nimam".into()), Some("fr".into()), Some("lilas".into())));
    let tracked = read(&pool, &token(1), now()?).await?;
    assert_eq!(tracked.as_ref().map(|t| t.confirmed), Some(true));
    assert_eq!(shown(tracked)?, [(false, "Bonjour 1".to_owned())], "son message la suit");

    let mut conn = pool.acquire().await?;
    let number: i64 =
        sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid").bind(&id).fetch_one(&admin).await?;
    let head = inbox::conversation(&mut conn, ConversationNumber::new(u64::try_from(number)?)?, None)
        .await?
        .ok_or("absente")?
        .head;
    assert_eq!((head.contact_email.as_deref(), head.contact_email_confirmed), (Some(TYPED), true));
    let shown = inbox::conversation(&mut conn, ConversationNumber::new(u64::try_from(number)?)?, None).await?;
    let author = shown.and_then(|c| c.messages.into_iter().next()).and_then(|m| m.author_name);
    assert_eq!(author.as_deref(), Some("Nadia"), "le nom de la fiche rejointe");
    let sla = inbox::SlaClock {
        policy: SlaPolicy::default(),
        soon: domain::service_settings::Reminders::default().soon(),
        now: now()?,
    };
    let me = AgentId::parse("0190a8f0-0000-7000-8000-000000000001")?;
    let list = inbox::list(&mut conn, InboxView::Open, me, None, inbox::ListFilter::default(), sla).await?;
    let row = list.rows.iter().find(|r| r.number == number).ok_or("hors liste")?;
    assert_eq!(row.contact_email.as_deref(), Some(TYPED));
    let query = domain::search::SearchText::parse("from:ancienne@example.net")?.ok_or("vide")?;
    let found = store::search::find(&mut conn, &domain::search::Query::parse(&query)?, None).await?;
    assert_eq!(found.rows.iter().map(|r| r.contact_email.as_deref()).collect::<Vec<_>>(), [Some(TYPED)]);
    assert_eq!(found.rows.first().and_then(|r| r.preview.as_deref()), Some("Bonjour 1"));
    let traced = "SELECT string_agg(concat_ws(' ', actor_kind, action, split_part(target, ':', 1), details), ',') FROM audit.audit_log";
    let once = text(&admin, STATE).await?;
    assert!(confirm(&pool, &token(1), now()?).await?);
    assert_eq!(text(&admin, STATE).await?, once);
    assert_eq!(text(&admin, traced).await?.as_deref(), Some("system tracking.confirmed conversation {}"));

    // Un email de cette adresse sans preuve remet le doute : il peut venir d'un autre.
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, 'Changez mes horaires' FROM conversations WHERE id = $1::uuid RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         SELECT id, sha256('m'), sha256('r'), 'nadia@example.net', '{}', 'human' FROM m",
    )
    .bind(&id)
    .execute(&admin)
    .await?;
    assert!(!store::recipient::proven(&mut conn, &id, TYPED).await?);
    Ok(())
}

/// Le nom écrit par un agent sur la fiche provisoire (P1-T16d) complète une fiche qui n'en a pas.
#[tokio::test]
async fn ac_p1_t16_card_name_follows_the_tracking_link() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let card = card(&admin).await?;
    let id = request(&admin, 1).await?;
    sqlx::query("UPDATE contacts SET display_name = ' ' WHERE id = $1::uuid").bind(&card).execute(&admin).await?;
    sqlx::query("UPDATE contacts SET display_name = 'Samia' WHERE id = (SELECT contact_id FROM conversations WHERE id = $1::uuid)")
        .bind(&id)
        .execute(&admin)
        .await?;
    assert!(confirm(&pool, &token(1), now()?).await?);
    let name: Option<String> = sqlx::query_scalar("SELECT display_name FROM contacts WHERE id = $1::uuid")
        .bind(&card)
        .fetch_one(&admin)
        .await?;
    assert_eq!(name.as_deref(), Some("Samia"));
    Ok(())
}

/// Adresse inconnue : la fiche provisoire devient la fiche. Deux demandes confirmées en même temps n'en font qu'une.
#[tokio::test]
async fn ac_p3_t3_confirm_without_card_becomes_the_card() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    for n in 1..=2 {
        request(&admin, n).await?;
    }
    // Ce que l'équipe a noté sur chaque fiche provisoire (P1-T16d) finit sur celle qui reste, et nulle part ailleurs.
    sqlx::query(
        "UPDATE contacts k SET notes = 'note ' || r.n FROM (SELECT id, row_number() OVER (ORDER BY id) AS n FROM contacts) r WHERE r.id = k.id",
    )
    .execute(&admin)
    .await?;
    let (first, second) = (token(1), token(2));
    let both = tokio::join!(confirm(&pool, &first, now()?), confirm(&pool, &second, now()?));
    assert!(both.0? && both.1?);
    let one = "SELECT concat_ws('|', (SELECT count(DISTINCT contact_id) FROM conversations), (SELECT count(*) FROM contact_emails),
                 (SELECT count(*) FROM contacts WHERE merged_into IS NOT NULL), (SELECT count(*) FROM contacts WHERE unverified_email IS NOT NULL),
                 (SELECT bool_and(c.contact_id = e.contact_id AND c.confirmed_email = e.email AND e.status = 'unverified')
                  FROM conversations c, contact_emails e))";
    assert_eq!(text(&admin, one).await?.as_deref(), Some("1|1|1|0|t"));
    let notes = text(&admin, "SELECT string_agg((merged_into IS NULL) || ':' || notes, '|') FROM contacts").await?;
    assert!(matches!(notes.as_deref(), Some("true:note 1\nnote 2" | "true:note 2\nnote 1")), "{notes:?}");
    // L'adresse retirée de la fiche s'oublie aussi dans la demande.
    sqlx::query("DELETE FROM contact_emails").execute(&admin).await?;
    assert_eq!(text(&admin, "SELECT string_agg(confirmed_email::text, '') FROM conversations").await?, None);
    Ok(())
}

/// La confirmation attend un email de la même adresse en cours de rangement (même verrou, casse comprise) : sa fiche sert.
#[tokio::test]
async fn ac_p3_t3_confirm_waits_for_an_email_of_the_address() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = request(&admin, 1).await?;
    let mut email = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('nadia@example.net', 0))").execute(&mut *email).await?;
    let link = token(1);
    let mut confirming = Box::pin(confirm(&pool, &link, now()?));
    assert!(tokio::time::timeout(Duration::from_millis(300), &mut confirming).await.is_err(), "elle attend");
    let card: String = sqlx::query_scalar(
        "WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO contact_emails (email, contact_id, status, bounced_at, bounced_was_verified)
         SELECT 'nadia@example.net', id, 'bouncing', now(), true FROM k RETURNING contact_id::text",
    )
    .fetch_one(&mut *email)
    .await?;
    email.commit().await?;
    assert!(confirming.await?);
    let linked: (String, Option<String>) = sqlx::query_as(
        "SELECT c.contact_id::text, (SELECT string_agg(status::text, ',') FROM contact_emails) FROM conversations c WHERE id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&admin)
    .await?;
    assert_eq!(linked, (card, Some("verified".to_owned())), "le lien reçu, l'adresse redevient ce qu'elle était");
    let mut conn = pool.acquire().await?;
    assert_eq!(store::recipient::primary(&mut conn, &id).await?.map(|r| r.email).as_deref(), Some(TYPED));
    Ok(())
}

/// Statut, auteur du statut et événements d'une demande.
async fn life(admin: &PgPool, id: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "SELECT concat_ws(' ', status, status_by_kind, (SELECT string_agg(type, ',' ORDER BY id) FROM conversation_events e
                                                        WHERE e.conversation_id = c.id)) FROM conversations c WHERE id = $1::uuid",
    )
    .bind(id)
    .fetch_one(admin)
    .await?)
}

/// F-WIDGET-5 : une réponse écrite depuis la page entre dans la même demande et la rend à l'équipe. Adresse d'abord confirmée ;
/// un double clic n'écrit qu'une fois ; une demande fermée ou un lien révoqué n'accepte rien.
#[tokio::test]
async fn ac_p3_t3_reply_joins_the_same_request() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = request(&admin, 1).await?;
    let hello = ContactMessage::parse("Bonjour, voici la photo demandée, merci beaucoup pour votre aide")?;
    assert_eq!(reply(&pool, &token(9), &hello, now()?).await?, Replied::Gone);
    let before = text(&admin, STATE).await?;
    assert_eq!(reply(&pool, &token(1), &hello, now()?).await?, Replied::Unconfirmed);
    assert_eq!(text(&admin, STATE).await?, before);
    assert!(confirm(&pool, &token(1), now()?).await?);
    sqlx::query("UPDATE conversations SET status = 'resolved', status_by_kind = 'system'").execute(&admin).await?;
    let minute = after(Duration::from_mins(1))?;
    assert_eq!(reply(&pool, &token(1), &hello, minute).await?, Replied::Received);
    assert_eq!(life(&admin, &id).await?, "open MessageReceived,StatusChanged,LanguageChanged");
    let written: (String, bool, Option<String>) = sqlx::query_as(
        "SELECT m.body_text, m.author_contact_id = c.contact_id, m.language FROM messages m JOIN conversations c ON c.id = m.conversation_id
         ORDER BY m.created_at DESC LIMIT 1",
    )
    .fetch_one(&admin)
    .await?;
    assert_eq!(written, (hello.as_str().to_owned(), true, Some("fr".to_owned())));
    let shown_twice = shown(read(&pool, &token(1), minute).await?)?;
    assert_eq!(shown_twice, [(false, "Bonjour 1".to_owned()), (false, hello.as_str().to_owned())]);
    // Même texte : une seule fois pendant la fenêtre, puis de nouveau.
    let window = limits::TRACKING_REPEAT_WINDOW;
    let once = text(&admin, STATE).await?;
    assert_eq!(reply(&pool, &token(1), &hello, minute.checked_add(window - US)?).await?, Replied::Received);
    assert_eq!(text(&admin, STATE).await?, once);
    // Une réponse de l'équipe entre-temps : le même texte (« Oui ») répond à autre chose, il est gardé.
    let asked = minute.checked_add(Duration::from_mins(1))?;
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
         SELECT $1::uuid, 'public_reply', id, 'Et demain ?', 'sent', 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' FROM a",
    )
    .bind(&id)
    .bind(asked.as_unix_micros())
    .execute(&admin)
    .await?;
    assert_eq!(reply(&pool, &token(1), &hello, asked.checked_add(US)?).await?, Replied::Received);
    assert_eq!(shown(read(&pool, &token(1), asked.checked_add(US)?).await?)?.len(), 4);
    let again = asked.checked_add(US)?.checked_add(window)?;
    assert_eq!(reply(&pool, &token(1), &hello, again).await?, Replied::Received);
    assert_eq!(shown(read(&pool, &token(1), again).await?)?.len(), 5);

    sqlx::query("UPDATE conversations SET status = 'closed', status_by_kind = NULL").execute(&admin).await?;
    let closed = text(&admin, STATE).await?;
    let other = ContactMessage::parse("Autre chose")?;
    assert_eq!(reply(&pool, &token(1), &other, again).await?, Replied::Closed);
    assert_eq!(text(&admin, STATE).await?, closed);
    assert_eq!(read(&pool, &token(1), again).await?.map(|t| t.closed), Some(true));
    Ok(())
}

/// Au plus `TRACKING_REPLIES_PER_HOUR` messages de la page par heure ; un email reçu entre-temps ne compte pas.
#[tokio::test]
async fn ac_p3_t3_replies_are_bounded_per_hour() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = request(&admin, 1).await?;
    assert!(confirm(&pool, &token(1), now()?).await?);
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                    SELECT id, 'inbound', contact_id, 'Par email', 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'
                    FROM conversations WHERE id = $1::uuid RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         SELECT id, sha256('m'), sha256('r'), 'nadia@example.net', '{}', 'human' FROM m",
    )
    .bind(&id)
    .bind(NOW)
    .execute(&admin)
    .await?;
    // Le message du formulaire, écrit la même heure, ne compte pas.
    let start = after(US)?;
    for n in 0..limits::TRACKING_REPLIES_PER_HOUR {
        let message = ContactMessage::parse(&format!("Message {n}"))?;
        assert_eq!(reply(&pool, &token(1), &message, start).await?, Replied::Received, "{n}");
    }
    let more = ContactMessage::parse("Un de trop")?;
    let hour = start.checked_add(Duration::from_hours(1))?;
    assert_eq!(reply(&pool, &token(1), &more, hour.checked_sub(US)?).await?, Replied::TooMany);
    assert_eq!(reply(&pool, &token(1), &more, hour).await?, Replied::Received);
    Ok(())
}

/// Langue de la demande : fixée par le premier message de la page qui la dit, comme par un email, puis gardée.
#[tokio::test]
async fn ac_p3_t3_reply_sets_an_unknown_language_once() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    request(&admin, 1).await?;
    assert!(confirm(&pool, &token(1), now()?).await?);
    for (text_sent, known) in [
        ("?", None),
        ("السلام عليكم، أوقات الصلاة في مسجدنا غير صحيحة منذ أسبوع", Some("ar")),
        ("Bonjour, voici la photo demandée, merci beaucoup pour votre aide", Some("ar")),
    ] {
        assert_eq!(reply(&pool, &token(1), &ContactMessage::parse(text_sent)?, now()?).await?, Replied::Received);
        assert_eq!(text(&admin, "SELECT language FROM conversations").await?.as_deref(), known, "{text_sent}");
    }
    Ok(())
}

/// L'agent lit « reniée » tant que rien ne prouve l'adresse ; une adresse prouvée l'emporte, et le silence ne renie rien.
#[tokio::test]
async fn ac_p3_t3_disowned_shown_until_the_address_is_proven() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = request(&admin, 1).await?;
    let number: i64 =
        sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid").bind(&id).fetch_one(&admin).await?;
    let number = ConversationNumber::new(u64::try_from(number)?)?;
    let mut conn = pool.acquire().await?;
    const DENY: &str = "UPDATE conversations SET disowned_at = now()";
    let mut told = Vec::new();
    for step in 0..3 {
        match step {
            1 => assert_eq!(sqlx::query(DENY).execute(&admin).await?.rows_affected(), 1),
            2 => assert!(confirm(&pool, &token(1), now()?).await?),
            _ => {}
        }
        let head = inbox::conversation(&mut conn, number, None).await?.ok_or("absente")?.head;
        told.push((head.disowned, head.contact_email_confirmed));
    }
    assert_eq!(told, [(false, false), (true, false), (false, true)]);
    Ok(())
}

/// « Ce n'est pas moi » : la demande passe en indésirable au nom du système et le lien ne vaut plus. Refusé une fois l'adresse
/// confirmée ; une demande fermée le reste.
#[tokio::test]
async fn ac_p3_t3_disown_moves_to_spam_and_revokes_the_link() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let (id, kept, closed) = (request(&admin, 1).await?, request(&admin, 2).await?, request(&admin, 3).await?);
    assert!(disown(&pool, &token(1), now()?).await?);
    assert_eq!(life(&admin, &id).await?, "spam system StatusChanged");
    assert!(read(&pool, &token(1), now()?).await?.is_none());
    assert!(!disown(&pool, &token(1), now()?).await?, "déjà fait");
    // Même sortie des indésirables par l'équipe, le lien reste révoqué.
    sqlx::query("UPDATE conversations SET status = 'open', status_by_kind = NULL WHERE id = $1::uuid")
        .bind(&id)
        .execute(&admin)
        .await?;
    assert!(read(&pool, &token(1), now()?).await?.is_none());

    assert!(confirm(&pool, &token(2), now()?).await?);
    assert!(!disown(&pool, &token(2), now()?).await?, "c'était bien sa demande");
    assert_eq!(life(&admin, &kept).await?, "open");
    assert!(read(&pool, &token(2), now()?).await?.is_some());

    sqlx::query("UPDATE conversations SET status = 'closed' WHERE id = $1::uuid").bind(&closed).execute(&admin).await?;
    assert!(disown(&pool, &token(3), now()?).await?);
    assert_eq!(life(&admin, &closed).await?, "closed");
    assert!(read(&pool, &token(3), now()?).await?.is_none());
    let denied = "SELECT string_agg((disowned_at IS NOT NULL)::text, ',' ORDER BY number) FROM conversations";
    assert_eq!(text(&admin, denied).await?.as_deref(), Some("true,false,true"));
    let traced = "SELECT string_agg(action, ',' ORDER BY seq) FROM audit.audit_log";
    assert_eq!(text(&admin, traced).await?.as_deref(), Some("tracking.disowned,tracking.confirmed,tracking.disowned"));
    Ok(())
}
