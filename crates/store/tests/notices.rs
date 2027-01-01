//! P5-T14e1 : file des annonces d'équipe par email (SECURITY §4 G5). Une annonce se réserve à bail pour la personne
//! qui la lit (son adresse, sa langue, et si l'annonce parle d'elle) ; seules les annonces de la liste fermée
//! `domain::notice` sont prises ; une annonce trop ancienne est abandonnée, une annonce dont l'issue s'est perdue
//! n'est jamais renvoyée. Données inventées, domaines `example.*`.

use std::time::Duration;

use domain::authz::{CanRecordSend, can_manage_team};
use domain::notice::{Notice, Reader};
use domain::{AgentId, DisplayName, EmailAddress, Role, Timestamp, limits};
use sqlx::PgPool;
use store::invitations::{self, TokenHash};
use store::notices::{self, ClaimedNotice, Swept};
use store::team;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000b";
const OWNER: &str = "0190a8f0-0000-7000-8000-00000000000c";
const VIEWER: &str = "0190a8f0-0000-7000-8000-00000000000e";
const NOW: i64 = 1_796_000_000_000_000;
const HOUR: i64 = 3_600_000_000;

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn id(text: &str) -> R<AgentId> {
    Ok(AgentId::parse(text)?)
}

fn cap() -> CanRecordSend {
    testkit::send_worker_capability()
}

async fn seed(pool: &PgPool) -> R {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role, locale) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'agent@example.org', 'Agent', 'agent', 'ar'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'admin@example.org', 'Admin', 'admin', 'en'),
           ('0190a8f0-0000-7000-8000-00000000000c', 'owner@example.org', 'Owner', 'owner', 'fr'),
           ('0190a8f0-0000-7000-8000-00000000000e', 'viewer@example.org', 'Viewer', 'viewer', 'fr');",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Les connexions de l'application agissent en `app_rw`.
async fn app(pool: &PgPool) -> R<sqlx::pool::PoolConnection<sqlx::Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    Ok(conn)
}

/// Tout ce qui se réserve maintenant, dans l'ordre.
async fn drain(pool: &PgPool, now: i64) -> R<Vec<ClaimedNotice>> {
    let mut all = Vec::new();
    while let Some(claimed) = notices::claim(pool, &cap(), at(now)?).await? {
        all.push(claimed);
        if all.len() > 20 {
            return Err("file sans fin".into());
        }
    }
    Ok(all)
}

async fn templates_to(pool: &PgPool, template: &str) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = $1 ORDER BY 1",
    )
    .bind(template)
    .fetch_all(pool)
    .await?)
}

/// Une annonce se réserve pour celui qui la lit : son adresse, sa langue, et si elle parle de lui. Une annonce d'un
/// autre lot (connexion) reste en file sans être touchée. Une réservation en cours n'est pas reprise.
#[tokio::test]
async fn ac_p5_t14_notice_claimed_for_its_reader() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         VALUES ('notify_agent', 'agent_login:1', jsonb_build_object('template', 'agent_login', 'agent_id', $1::text))",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let manager = can_manage_team(&testkit::active_principal(id(ADMIN)?, Role::Admin)?)?;
    team::set_role(&mut *app(&pool).await?, &manager, id(AGENT)?, Role::Viewer, at(NOW)?).await?;

    let claimed = drain(&pool, NOW + 1).await?;
    let mut seen: Vec<(String, String, Reader)> =
        claimed.iter().map(|c| (c.to.clone(), c.locale.clone(), c.reader)).collect();
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        seen,
        [
            ("admin@example.org".to_owned(), "en".to_owned(), Reader::Team),
            ("agent@example.org".to_owned(), "ar".to_owned(), Reader::Concerned),
            ("owner@example.org".to_owned(), "fr".to_owned(), Reader::Team),
        ]
    );
    assert!(claimed.iter().all(|c| c.notice == Notice::RoleChanged && c.attempts == 1));
    for notice in &claimed {
        notices::finish_sent(&pool, &cap(), notice, at(NOW + 2)?).await?;
    }
    let (sent, untouched): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE sent_at IS NOT NULL AND lease_until IS NULL),
                count(*) FILTER (WHERE payload->>'template' = 'agent_login' AND attempts = 0 AND sent_at IS NULL)
         FROM outbox",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((sent, untouched), (3, 1));
    assert!(drain(&pool, NOW + 3).await?.is_empty());
    Ok(())
}

/// La boîte d'envoi des annonces est la première boîte activée (comme l'empreinte d'audit) ; aucune : rien ne part.
#[tokio::test]
async fn ac_p5_t14_notice_sender_is_first_enabled_mailbox() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    assert!(notices::sender(&pool).await?.is_none());
    sqlx::raw_sql(
        "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled) VALUES
           ('0190a8f0-0000-7000-8000-0000000000b1', 'old@example.org', 'r1.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-old', false),
           ('0190a8f0-0000-7000-8000-0000000000b2', 'support@example.org', 'r2.example.org', 'imap.example.org', 993, 'smtp.example.org', 465, 'mailbox-support', true),
           ('0190a8f0-0000-7000-8000-0000000000b3', 'other@example.org', 'r3.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-other', true);",
    )
    .execute(&pool)
    .await?;
    let sender = notices::sender(&pool).await?.ok_or("aucune boîte")?;
    assert_eq!(
        (sender.address.as_str(), sender.reply_domain.as_str(), sender.port),
        ("support@example.org", "r2.example.org", 465)
    );
    Ok(())
}

/// G5 et demande du propriétaire (19 déc.) : nommer un administrateur a son annonce à part ; une personne invitée qui
/// crée son compte est annoncée aux administrateurs et propriétaires actifs (pas à elle-même), sans son adresse.
#[tokio::test]
async fn ac_p5_t14_admin_named_and_member_joined_announced() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(VIEWER).execute(&pool).await?;
    let owner = can_manage_team(&testkit::active_principal(id(OWNER)?, Role::Owner)?)?;
    team::set_role(&mut *app(&pool).await?, &owner, id(AGENT)?, Role::Admin, at(NOW)?).await?;
    assert_eq!(templates_to(&pool, "team_admin_named").await?, [AGENT, ADMIN, OWNER]);
    assert!(templates_to(&pool, "team_role_changed").await?.is_empty());

    let mut conn = app(&pool).await?;
    let joined = [("new-agent@example.org", Role::Agent, 21_u8), ("new-admin@example.org", Role::Admin, 22_u8)];
    for (n, (email, role, seed)) in joined.into_iter().enumerate() {
        let hash = TokenHash::of_token(&[seed; 32]);
        invitations::create(&mut conn, &hash, &EmailAddress::parse(email)?, role, id(OWNER)?, at(NOW)?).await?;
        let mut tx = sqlx::Acquire::begin(&mut *conn).await?;
        let accepted = invitations::accept(&mut tx, &hash, at(NOW + 1)?).await?;
        let new = AgentId::parse(&format!("0190a8f0-0000-7000-8000-00000000010{n}"))?;
        let name = DisplayName::parse("Nouvelle personne")?;
        store::agents::create_with_passkey(&mut tx, accepted, new, &name, &[seed; 16], "{}", at(NOW + 1)?).await?;
        tx.commit().await?;
    }
    // Les administrateurs et propriétaires actifs : l'agent devenu admin, l'admin, le propriétaire ; ni l'observateur
    // désactivé, ni la nouvelle personne, ni la première arrivée (simple agent) pour la seconde annonce.
    assert_eq!(templates_to(&pool, "team_member_joined").await?, [AGENT, ADMIN, OWNER]);
    assert_eq!(templates_to(&pool, "team_admin_joined").await?, [AGENT, ADMIN, OWNER]);
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox WHERE kind = 'notify_agent' AND (payload::text LIKE '%@%' OR payload->>'about' IS NULL)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(leaked, 0);
    Ok(())
}

/// Une annonce trop ancienne est abandonnée sans partir ; une annonce dont le travailleur a perdu l'issue (bail échu)
/// finit en résultat inconnu, jamais renvoyée ; un échec temporaire est repris plus tard, un échec définitif clôt.
#[tokio::test]
async fn ac_p5_t14_notice_stale_or_lost_not_resent() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let manager = can_manage_team(&testkit::active_principal(id(ADMIN)?, Role::Admin)?)?;
    team::set_role(&mut *app(&pool).await?, &manager, id(VIEWER)?, Role::Agent, at(NOW)?).await?;
    // Trois annonces (l'observateur, l'admin, le propriétaire).
    let first = notices::claim(&pool, &cap(), at(NOW)?).await?.ok_or("rien")?;
    let second = notices::claim(&pool, &cap(), at(NOW)?).await?.ok_or("rien")?;
    let third = notices::claim(&pool, &cap(), at(NOW)?).await?.ok_or("rien")?;
    let retried = Some(Duration::from_secs(60));
    assert!(notices::finish_failed(&pool, &cap(), &second, "smtp_transient:451", retried, at(NOW)?).await?);
    notices::finish_failed(&pool, &cap(), &third, "smtp_permanent:550", None, at(NOW)?).await?;
    // Avant le délai de reprise : rien ; le bail de la première n'est pas échu.
    assert!(notices::claim(&pool, &cap(), at(NOW + 30_000_000)?).await?.is_none());
    // Après six minutes : la première (bail échu, issue perdue) n'est jamais reprise ; le balayage la clôt sans renvoi,
    // et son issue tardive ne change plus rien. La deuxième est reprise.
    assert_eq!(notices::sweep(&pool, &cap(), at(NOW + 360_000_000)?).await?, Swept { lost: 1, ..Swept::default() });
    assert!(!Swept::default().alert());
    let single = [
        Swept { lost: 1, ..Swept::default() },
        Swept { exhausted: 1, ..Swept::default() },
        Swept { stale: 1, ..Swept::default() },
        Swept { ineligible: 1, ..Swept::default() },
    ];
    assert!(single.iter().all(Swept::alert));
    assert!(!notices::finish_failed(&pool, &cap(), &first, "network", None, at(NOW + 361_000_000)?).await?);
    assert!(!notices::finish_sent(&pool, &cap(), &first, at(NOW + 361_000_000)?).await?);
    let again = notices::claim(&pool, &cap(), at(NOW + 360_000_000)?).await?.ok_or("rien")?;
    assert_eq!((again.outbox_id.as_str(), again.attempts), (second.outbox_id.as_str(), 2));
    let ends: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        "SELECT id::text, send_error, dead_at IS NOT NULL FROM outbox WHERE id = ANY($1::uuid[]) ORDER BY id",
    )
    .bind([first.outbox_id.clone(), third.outbox_id.clone()])
    .fetch_all(&pool)
    .await?;
    let mut want = vec![
        (first.outbox_id.clone(), Some("unknown_result".to_owned()), true),
        (third.outbox_id.clone(), Some("smtp_permanent:550".to_owned()), true),
    ];
    want.sort();
    assert_eq!(ends, want);

    // Une annonce restée en file plus de 24 heures après le changement est abandonnée (annulée), jamais envoyée.
    team::set_role(&mut *app(&pool).await?, &manager, id(VIEWER)?, Role::Viewer, at(NOW + HOUR)?).await?;
    assert!(notices::claim(&pool, &cap(), at(NOW + 26 * HOUR)?).await?.is_none());
    let swept = notices::sweep(&pool, &cap(), at(NOW + 26 * HOUR)?).await?;
    // Les trois annonces anciennes, et la reprise restée réservée (bail échu).
    assert_eq!(swept, Swept { lost: 1, stale: 3, ..Swept::default() });
    assert!(swept.alert());
    let (cancelled, waiting): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE cancelled_at IS NOT NULL AND sent_at IS NULL AND dead_at IS NULL),
                count(*) FILTER (WHERE cancelled_at IS NULL AND sent_at IS NULL AND dead_at IS NULL)
         FROM outbox WHERE payload->>'at_us' = $1",
    )
    .bind((NOW + HOUR).to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!((cancelled, waiting), (3, 0));
    Ok(())
}

/// Relecture : un administrateur désactivé ou rétrogradé après la mise en file ne reçoit plus les annonces de
/// l'équipe (la personne concernée, elle, reste prévenue même désactivée) ; une ligne aux tentatives épuisées est
/// close ; sans `at_us`, l'âge se compte depuis la mise en file ; une annonce pour un compte inconnu est annulée ;
/// une annonce rendue sans envoi ne compte pas de tentative.
#[tokio::test]
async fn ac_p5_t14_notice_reader_rechecked() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let owner = can_manage_team(&testkit::active_principal(id(OWNER)?, Role::Owner)?)?;
    team::set_disabled(&mut *app(&pool).await?, &owner, id(AGENT)?, true, at(NOW)?).await?;
    // Annonces : l'agent (concerné, désactivé), l'admin, le propriétaire. L'admin est rétrogradé avant l'envoi.
    sqlx::query("UPDATE agents SET role = 'agent' WHERE id = $1::uuid").bind(ADMIN).execute(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO outbox (kind, idempotency_key, payload, created_at) VALUES
           ('notify_agent', 'owner_named:1:0190a8f0', jsonb_build_object('template', 'owner_named',
              'agent_id', '0190a8f0-0000-7000-8000-00000000000c', 'about', '0190a8f0-0000-7000-8000-00000000000c'),
            'epoch'::timestamptz + interval '1796000000 seconds' - interval '25 hours'),
           ('notify_agent', 'owner_named:2:0190a8f0', jsonb_build_object('template', 'owner_named',
              'agent_id', '0190a8f0-0000-7000-8000-000000000999', 'about', '0190a8f0-0000-7000-8000-00000000000c',
              'at_us', 1796000000000000), now()),
           ('notify_agent', 'owner_removed:3:0190a8f0', jsonb_build_object('template', 'owner_removed',
              'agent_id', '0190a8f0-0000-7000-8000-00000000000c', 'about', '0190a8f0-0000-7000-8000-00000000000c',
              'at_us', 1796000000000000), now());
         UPDATE outbox SET attempts = 5 WHERE idempotency_key = 'owner_removed:3:0190a8f0';",
    )
    .execute(&pool)
    .await?;
    // Une annonce rendue (boîte injoignable) ne compte pas de tentative et attend le délai donné.
    let first = notices::claim(&pool, &cap(), at(NOW + 1)?).await?.ok_or("rien")?;
    assert!(notices::release(&pool, &cap(), &first, "network", Duration::from_secs(60), None, at(NOW + 1)?).await?);
    let claimed = drain(&pool, NOW + 2).await?;
    assert_eq!(claimed.len(), 1);
    let again = notices::claim(&pool, &cap(), at(NOW + 61_000_001)?).await?.ok_or("rien")?;
    assert_eq!((again.outbox_id.as_str(), again.attempts), (first.outbox_id.as_str(), 1));
    let claimed = [claimed, vec![again]].concat();
    let mut to: Vec<&str> = claimed.iter().map(|c| c.to.as_str()).collect();
    to.sort_unstable();
    assert_eq!(to, ["agent@example.org", "owner@example.org"]);
    let swept = notices::sweep(&pool, &cap(), at(NOW + 1)?).await?;
    // L'admin rétrogradé et le compte inconnu : annulées ; l'annonce sans `at_us`, mise en file il y a 25 heures :
    // trop ancienne ; les tentatives épuisées : close.
    assert_eq!(swept, Swept { exhausted: 1, stale: 1, ineligible: 2, ..Swept::default() });
    assert!(swept.alert());
    Ok(())
}

/// P5-T14e2 : les alertes de sécurité d'un compte (connexion, clés d'accès, codes de secours, sessions) vont au compte
/// lui-même, même simple agent ; les annonces du bot vont aux administrateurs et propriétaires actifs seulement.
#[tokio::test]
async fn ac_p5_t14_security_and_bot_notices_claimed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload) VALUES
           ('notify_agent', 'agent_login:1', jsonb_build_object('template', 'agent_login', 'agent_id', $1::text, 'about', $1::text)),
           ('notify_agent', 'bot_stopped:1:a', jsonb_build_object('template', 'bot_stopped', 'agent_id', $1::text)),
           ('notify_agent', 'bot_stopped:1:b', jsonb_build_object('template', 'bot_stopped', 'agent_id', $2::text))",
    )
    .bind(AGENT)
    .bind(ADMIN)
    .execute(&pool)
    .await?;
    let claimed = drain(&pool, NOW).await?;
    let mut seen: Vec<(&str, Notice, Reader)> = claimed.iter().map(|c| (c.to.as_str(), c.notice, c.reader)).collect();
    seen.sort_by_key(|s| s.0);
    assert_eq!(
        seen,
        [
            ("admin@example.org", Notice::BotStopped, Reader::Team),
            ("agent@example.org", Notice::Login, Reader::Concerned)
        ]
    );
    // L'annonce du bot à un simple agent n'a pas de lecteur : annulée.
    assert_eq!(notices::sweep(&pool, &cap(), at(NOW)?).await?, Swept { ineligible: 1, ..Swept::default() });

    // Alertes mises en file avant `about` (lot e2) : celle d'un administrateur part, lue comme « équipe » ; celle d'un
    // simple agent n'a plus de lecteur et est annulée.
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload) VALUES
           ('notify_agent', 'agent_login:2:a', jsonb_build_object('template', 'agent_login', 'agent_id', $1::text)),
           ('notify_agent', 'agent_login:2:b', jsonb_build_object('template', 'agent_login', 'agent_id', $2::text))",
    )
    .bind(AGENT)
    .bind(ADMIN)
    .execute(&pool)
    .await?;
    assert_eq!(notices::sweep(&pool, &cap(), at(NOW)?).await?, Swept { ineligible: 1, ..Swept::default() });
    let old = drain(&pool, NOW).await?;
    let old: Vec<(&str, Notice, Reader)> = old.iter().map(|c| (c.to.as_str(), c.notice, c.reader)).collect();
    assert_eq!(old, [("admin@example.org", Notice::Login, Reader::Team)]);
    Ok(())
}

/// P4-T5 (F-KB-3) : quand un article en ligne n'a pas été relu depuis le délai réglé (182 jours sans réglage), les administrateurs et
/// propriétaires actifs reçoivent un rappel, au plus un par `KB_REVIEW_REMINDER_EVERY`.
#[tokio::test]
async fn ac_p4_t5_review_reminder_once_per_period() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let every = i64::try_from(limits::KB_REVIEW_REMINDER_EVERY.as_micros())?;
    let after = 182 * 86_400_000_000;
    let queue = async |micros: i64| {
        let now = at(micros)?;
        let due = domain::service_settings::Reminders::default().articles_due(now);
        Ok::<_, Box<dyn std::error::Error>>(notices::queue_article_reviews(&pool, now, due).await?)
    };
    // Début d'une fenêtre de rappel : les instants qui suivent restent dedans.
    let now = (NOW / every + 1) * every;
    sqlx::raw_sql(
        "INSERT INTO kb_collections (id, slug, titles, position)
           VALUES ('018f0000-0000-7000-8000-0000000000c1', 'debuter', '{\"fr\": \"Débuter\"}', 1);
         INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
           VALUES ('018f0000-0000-7000-8000-0000000000a1', '018f0000-0000-7000-8000-0000000000c1',
                   '018f0000-0000-7000-8000-0000000000a1', 'fr', 'heure', 'Heure', 'Texte',
                   '0190a8f0-0000-7000-8000-00000000000b', now());
         INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
           VALUES ('018f0000-0000-7000-8000-0000000000a1', 1, 'Heure', 'Texte', '0190a8f0-0000-7000-8000-00000000000b', now());",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE articles SET live_version = 1, last_reviewed_at = to_timestamp(0) + $1 * interval '1 microsecond'",
    )
    .bind(now - after + 1)
    .execute(&pool)
    .await?;
    // Une microseconde avant l'échéance : rien.
    assert_eq!(queue(now).await?, 0);
    assert_eq!(queue(now + 1).await?, 2);
    assert_eq!(templates_to(&pool, "kb_review_due").await?, [ADMIN, OWNER]);
    // Même fenêtre : pas de second rappel ; fenêtre suivante : un de plus.
    assert_eq!(queue(now + HOUR).await?, 0);
    let mut claimed: Vec<(String, Notice, Reader)> =
        drain(&pool, now + HOUR).await?.into_iter().map(|c| (c.to, c.notice, c.reader)).collect();
    claimed.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        claimed,
        [
            ("admin@example.org".to_owned(), Notice::ArticlesToReview, Reader::Team),
            ("owner@example.org".to_owned(), Notice::ArticlesToReview, Reader::Team)
        ]
    );
    assert_eq!(queue(now + every).await?, 2);
    // « Jamais » (P2-T40a) : plus de rappel, même s'il en reste à relire.
    let (later, never) = (at(now + 3 * every)?, None);
    assert_eq!(notices::queue_article_reviews(&pool, later, never).await?, 0);
    // Archivé : plus rien à rappeler.
    sqlx::query("UPDATE articles SET status = 'archived', live_version = NULL").execute(&pool).await?;
    assert_eq!(queue(now + 2 * every).await?, 0);
    Ok(())
}

/// P2-T38a : les annonces partent avec l'identifiant et le secret d'envoi de la boîte, sinon avec ceux de la réception.
#[tokio::test]
async fn ac_p2_t38_notices_use_the_send_login() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'r.example.org', 'imap.example.org', 993, 'smtp.example.net', 587, 'mailbox-support')",
    )
    .execute(&pool)
    .await?;
    let login = async || -> R<_> {
        let smtp = notices::sender(&pool).await?.ok_or("aucune boîte")?;
        Ok((smtp.address, smtp.user, smtp.secret_ref))
    };
    let own = |user: &str, secret: &str| ("support@example.org".to_owned(), user.to_owned(), secret.to_owned());
    assert_eq!(login().await?, own("support@example.org", "mailbox-support"));
    sqlx::query("UPDATE mailboxes SET smtp_user = 'apikey', smtp_secret_ref = 'mailbox-send'").execute(&pool).await?;
    assert_eq!(login().await?, own("apikey", "mailbox-send"));
    Ok(())
}

/// P2-T41 : l'email parle la langue du compte si elle est proposée, sinon celle par défaut de l'organisation.
#[tokio::test]
async fn ac_p2_t41_unused_language_never_in_a_notice() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE service_settings SET languages = '{ar,en}', default_language = 'en'").execute(&pool).await?;
    let manager = can_manage_team(&testkit::active_principal(id(ADMIN)?, Role::Admin)?)?;
    team::set_role(&mut *app(&pool).await?, &manager, id(AGENT)?, Role::Viewer, at(NOW)?).await?;
    let languages = |claimed: Vec<ClaimedNotice>| {
        let mut all: Vec<_> = claimed.into_iter().map(|c| (c.to, c.locale)).collect();
        all.sort();
        all.into_iter().map(|(_, locale)| locale).collect::<Vec<_>>()
    };
    assert_eq!(languages(drain(&pool, NOW + 1).await?), ["en", "ar", "en"], "admin, agent, propriétaire");

    sqlx::query("UPDATE service_settings SET languages = '{fr}', default_language = 'fr'").execute(&pool).await?;
    team::set_role(&mut *app(&pool).await?, &manager, id(AGENT)?, Role::Agent, at(NOW + 10)?).await?;
    assert_eq!(languages(drain(&pool, NOW + 11).await?), ["fr", "fr", "fr"]);
    Ok(())
}

/// Un autre travailleur est en train de réserver l'annonce, sa transaction encore ouverte : celui-ci ne la réserve pas à son
/// tour, sinon elle partirait deux fois.
#[tokio::test]
async fn ac_p5_t14_notice_being_claimed_is_never_claimed_again() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let manager = can_manage_team(&testkit::active_principal(id(ADMIN)?, Role::Admin)?)?;
    team::set_role(&mut *app(&pool).await?, &manager, id(VIEWER)?, Role::Agent, at(NOW)?).await?;
    let mut other = pool.begin().await?;
    let taken = sqlx::query(
        "UPDATE outbox SET attempts = attempts + 1, lease_until = 'epoch'::timestamptz + $1 * interval '1 microsecond'
         WHERE kind = 'notify_agent'",
    )
    .bind(NOW + 300_000_000)
    .execute(&mut *other)
    .await?;
    assert_eq!(taken.rows_affected(), 3);
    let mut second = {
        let (pool, now) = (pool.clone(), at(NOW)?);
        tokio::spawn(async move { notices::claim(&pool, &cap(), now).await })
    };
    let released = async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        other.commit().await
    };
    // Code sain : la ligne prise est sautée, sans attendre. Sinon la réservation attend l'autre, puis reprend la ligne.
    let claimed = tokio::select! {
        claimed = &mut second => claimed,
        done = released => { done?; second.await }
    };
    assert_eq!(claimed??, None, "réservée deux fois");
    Ok(())
}
