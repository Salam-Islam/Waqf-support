//! P1-T16b (SPEC F-CONTACT-3) : fusion de deux fiches contact, sous le rôle de l'application (`app_rw`). Les demandes et les
//! adresses passent à la fiche gardée ; l'adresse de réponse de chaque demande, l'auteur des messages, l'effacement et
//! l'export suivent. Données inventées (`testkit::erasure`).

use domain::authz::{CanMergeContacts, can_erase_person, can_merge_contacts};
use domain::{AgentId, ContactId, ConversationNumber, EmailAddress, Role, Timestamp, limits};
use sqlx::{PgConnection, PgPool};
use store::contact_merge::{Card, MergeError, Wanted, card, check, merge};
use store::erasure::{self, Erased, ErasureReauth, Links};
use store::sessions::SessionHash;
use testkit::erasure::{
    ADMIN, ADMIN_SESSION, ERASE_TOKEN, KARIM, KARIM_CONV, NADIA, NADIA_CONV, personal_data_left, reauthenticate_admin,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;
const THIRD: &str = "0190a8f0-0000-7000-8000-0000000000c3";

fn cap() -> TestResult<CanMergeContacts> {
    Ok(can_merge_contacts(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Agent)?)?)
}

fn now() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

/// Nadia sans l'adresse jamais confirmée de sa fiche : une fiche ordinaire.
async fn seeded() -> TestResult<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    sqlx::query("UPDATE contacts SET unverified_email = NULL").execute(&pool).await?;
    Ok((pool, db))
}

async fn app(pool: &PgPool) -> TestResult<PgConnection> {
    let mut conn = pool.acquire().await?.detach();
    sqlx::query("SET ROLE app_rw").execute(&mut conn).await?;
    Ok(conn)
}

async fn by_email(pool: &PgPool, email: &str) -> TestResult<Result<Card, MergeError>> {
    Ok(card(&mut app(pool).await?, &cap()?, &Wanted::Email(EmailAddress::parse(email)?)).await)
}

/// Range `other` dans `kept`, avec le nombre d'adresses que la page aurait montré.
async fn merged(pool: &PgPool, kept: &str, other: &str) -> TestResult<Result<u64, MergeError>> {
    let mut seen = Vec::new();
    for id in [kept, other] {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM contact_emails WHERE contact_id = $1::uuid")
            .bind(id)
            .fetch_one(pool)
            .await?;
        seen.push((ContactId::parse(id)?, usize::try_from(count)?));
    }
    let [kept, other] = <[_; 2]>::try_from(seen).map_err(|_| "deux fiches")?;
    Ok(merge(&mut app(pool).await?, &cap()?, kept, other, now()?).await)
}

/// Une troisième fiche, avec une adresse et sans demande.
async fn third(pool: &PgPool) -> TestResult {
    sqlx::query(
        "WITH k AS (INSERT INTO contacts (id, display_name) VALUES ($1::uuid, 'troisieme') RETURNING id)
         INSERT INTO contact_emails (email, contact_id) SELECT 'troisieme@example.net', id FROM k",
    )
    .bind(THIRD)
    .execute(pool)
    .await?;
    Ok(())
}

async fn number_of(pool: &PgPool, conversation: &str) -> TestResult<ConversationNumber> {
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(conversation)
        .fetch_one(pool)
        .await?;
    Ok(ConversationNumber::new(u64::try_from(number)?)?)
}

async fn text(pool: &PgPool, sql: &'static str) -> TestResult<String> {
    Ok(sqlx::query_scalar::<_, Option<String>>(sql).fetch_one(pool).await?.unwrap_or_default())
}

async fn sends_to(pool: &PgPool, conversation: &str) -> TestResult<Option<String>> {
    Ok(store::recipient::primary(&mut app(pool).await?, conversation).await?.map(|r| r.email))
}

const ALL: &str = "SELECT concat((SELECT jsonb_agg(to_jsonb(k) ORDER BY k.id) FROM contacts k),
    (SELECT jsonb_agg(to_jsonb(e) ORDER BY e.email) FROM contact_emails e),
    (SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM conversations c), (SELECT count(*) FROM audit.audit_log))";

/// Karim est rangé dans Nadia : ses adresses, ses demandes et ce qui manquait à la fiche ; ses messages restent les siens.
#[tokio::test]
async fn ac_p1_t16_merge_moves_addresses_and_requests() -> TestResult {
    let (pool, _db) = seeded().await?;
    sqlx::query("UPDATE contacts SET mosque_ref = 'karim-mosquee', locale = 'ar' WHERE display_name = 'karim-nom'")
        .execute(&pool)
        .await?;
    let authors = "SELECT string_agg(concat(id, author_contact_id), ',' ORDER BY id) FROM messages";
    let before = text(&pool, authors).await?;
    assert_eq!(merged(&pool, NADIA, KARIM).await??, 1);

    let cards = "SELECT string_agg(concat_ws('|', display_name, notes, mosque_ref, locale, merged_into), E'\\n--\\n' ORDER BY id) FROM contacts";
    assert_eq!(
        text(&pool, cards).await?,
        format!("nadia-nom|nadia-note\nkarim-note|nadia-mosquee|ar\n--\nkarim-nom|karim-mosquee|ar|{NADIA}")
    );
    let owners = "SELECT concat((SELECT string_agg(DISTINCT contact_id::text, ',') FROM contact_emails), ' ',
                                (SELECT string_agg(DISTINCT contact_id::text, ',') FROM conversations))";
    assert_eq!(text(&pool, owners).await?, format!("{NADIA} {NADIA}"));
    assert_eq!(text(&pool, authors).await?, before);

    let audit = "SELECT string_agg(concat_ws('|', actor_id, action, target, details), ',') FROM audit.audit_log";
    assert_eq!(text(&pool, audit).await?, format!("{ADMIN}|contact.merged|contact:{KARIM}|{{\"into\": \"{NADIA}\"}}"));

    // Dans l'autre sens, une fiche sans nom prend celui de la fiche rangée.
    let (pool, _db) = seeded().await?;
    sqlx::query("UPDATE contacts SET display_name = ' ', notes = NULL WHERE display_name = 'karim-nom'")
        .execute(&pool)
        .await?;
    merged(&pool, KARIM, NADIA).await??;
    let kept = "SELECT concat_ws('|', display_name, notes) FROM contacts WHERE merged_into IS NULL";
    assert_eq!(text(&pool, kept).await?, "nadia-nom|nadia-note");
    Ok(())
}

/// Chaque demande garde l'adresse où l'on répondait ; retirée, on revient à la plus ancienne qui marche.
#[tokio::test]
async fn ac_p1_t16_merge_keeps_where_each_request_is_answered() -> TestResult {
    let (pool, _db) = seeded().await?;
    sqlx::raw_sql(
        "UPDATE conversations SET confirmed_email = NULL;
         UPDATE contact_emails SET created_at = now() - interval '9 days' WHERE email = 'nadia-perso@example.net';
         INSERT INTO contact_emails (email, contact_id, created_at, status, bounced_at)
           SELECT 'karim-vieux@example.net', id, now() - interval '20 days', 'bouncing', now() FROM contacts WHERE display_name = 'karim-nom'",
    )
    .execute(&pool)
    .await?;
    let expected = [Some("nadia-perso@example.net".to_owned()), Some("karim-perso@example.net".to_owned())];
    let answers = async || TestResult::Ok([sends_to(&pool, NADIA_CONV).await?, sends_to(&pool, KARIM_CONV).await?]);
    assert_eq!(answers().await?, expected);
    merged(&pool, NADIA, KARIM).await??;
    assert_eq!(answers().await?, expected);

    // L'ancienne adresse de Karim remarche : elle ne prend pas la place de celle qui servait.
    sqlx::query("UPDATE contact_emails SET status = 'unverified', bounced_at = NULL").execute(&pool).await?;
    assert_eq!(answers().await?, expected);
    sqlx::query("DELETE FROM contact_emails WHERE email = 'karim-perso@example.net'").execute(&pool).await?;
    assert_eq!(sends_to(&pool, KARIM_CONV).await?.as_deref(), Some("karim-vieux@example.net"));
    Ok(())
}

/// La liste, la page, la recherche et la réponse groupée montrent l'adresse de l'envoi : la confirmée d'abord, puis celle de la
/// demande, puis la plus ancienne qui marche. Une nouvelle fusion retient celle qui servait, même après un échec.
#[tokio::test]
async fn ac_p1_t16_merge_shows_the_address_replies_go_to() -> TestResult {
    let (pool, _db) = seeded().await?;
    sqlx::raw_sql(
        "INSERT INTO contact_emails (email, contact_id, created_at)
           SELECT 'nadia-' || n || '@example.net', '0190a8f0-0000-7000-8000-0000000000c1', now() + n * interval '1 day'
           FROM generate_series(1, 3) AS n;
         UPDATE conversations SET confirmed_email = 'nadia-3@example.net', reply_email = 'nadia-2@example.net'
           WHERE id = '0190a8f0-0000-7000-8000-0000000000d1';
         WITH b AS (INSERT INTO bulletins (severity, created_by, created_at) SELECT 1, id, now() FROM agents RETURNING id),
              t AS (INSERT INTO bulletin_texts SELECT id, 'fr', 'Panne', 'Message', NULL FROM b)
         UPDATE conversations SET bulletin_id = b.id FROM b",
    )
    .execute(&pool)
    .await?;
    let number = number_of(&pool, NADIA_CONV).await?;
    let sla = store::inbox::SlaClock {
        policy: domain::sla::SlaPolicy::default(),
        soon: domain::service_settings::Reminders::default().soon(),
        now: domain::Timestamp::EPOCH,
    };
    let filter = store::inbox::ListFilter::default();
    let query = domain::search::SearchText::parse("from:nadia-perso@example.net")?.ok_or("vide")?;
    let query = domain::search::Query::parse(&query)?;
    let shown = async || {
        let mut conn = app(&pool).await?;
        let sent = sends_to(&pool, NADIA_CONV).await?.unwrap_or_default();
        let head = store::inbox::conversation(&mut conn, number, None).await?.ok_or("demande")?.head;
        let view = domain::inbox::InboxView::Open;
        let list = store::inbox::list(&mut conn, view, AgentId::parse(ADMIN)?, None, filter.clone(), sla).await?;
        let listed = list.rows.into_iter().find(|row| row.subject == "nadia-sujet").and_then(|row| row.contact_email);
        let found = store::search::find(&mut conn, &query, None).await?.rows.into_iter();
        let found = found.filter(|row| row.subject == "nadia-sujet").find_map(|row| row.contact_email);
        let grouped: Option<String> = sqlx::query_scalar("SELECT email FROM bulletin_waiting WHERE id = $1::uuid")
            .bind(NADIA_CONV)
            .fetch_one(&pool)
            .await?;
        for other in [head.contact_email, listed, found, grouped] {
            assert_eq!(other.as_deref(), Some(sent.as_str()));
        }
        TestResult::Ok(sent)
    };
    for (failing, expected) in [
        ("", "nadia-3@example.net"),
        ("nadia-3@example.net", "nadia-2@example.net"),
        ("nadia-2@example.net", "nadia-perso@example.net"),
        ("nadia-perso@example.net", "nadia-1@example.net"),
    ] {
        sqlx::query("UPDATE contact_emails SET status = 'bouncing', bounced_at = now() WHERE email = $1::citext")
            .bind(failing)
            .execute(&pool)
            .await?;
        assert_eq!(shown().await?, expected);
    }
    merged(&pool, KARIM, NADIA).await??;
    assert_eq!(shown().await?, "nadia-1@example.net", "karim-perso, plus ancienne, ne la remplace pas");
    Ok(())
}

/// Une demande qui s'ouvre au nom d'une fiche pendant qu'on la range attend, puis est refusée : l'email est repris et trouve
/// la fiche gardée.
#[tokio::test]
async fn ac_p1_t16_request_opened_during_a_merge_is_refused() -> TestResult {
    let (pool, _db) = seeded().await?;
    let mut merging = pool.begin().await?;
    sqlx::query("SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE").bind(KARIM).execute(&mut *merging).await?;
    sqlx::query("UPDATE contacts SET merged_into = $2::uuid WHERE id = $1::uuid")
        .bind(KARIM)
        .bind(NADIA)
        .execute(&mut *merging)
        .await?;
    let mut conn = app(&pool).await?;
    let opening = sqlx::query(
        "INSERT INTO conversations (contact_id, channel, status, status_since) VALUES ($1::uuid, 'email', 'open', now())",
    )
    .bind(KARIM)
    .execute(&mut conn);
    let (opened, _) = tokio::join!(opening, async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        merging.commit().await
    });
    let code = opened.err().ok_or("ouverte")?.as_database_error().and_then(|e| e.code().map(|c| c.into_owned()));
    assert_eq!(code.as_deref(), Some("55000"));
    Ok(())
}

/// Les fiches déjà rangées suivent : un seul saut, jamais une chaîne ; une fiche rangée ne reçoit plus de demande.
#[tokio::test]
async fn ac_p1_t16_merge_again_leaves_one_hop() -> TestResult {
    let (pool, _db) = seeded().await?;
    third(&pool).await?;
    merged(&pool, NADIA, KARIM).await??;
    assert_eq!(merged(&pool, THIRD, NADIA).await??, 2);
    let links =
        "SELECT string_agg(DISTINCT merged_into::text, ',') || count(*) FROM contacts WHERE merged_into IS NOT NULL";
    assert_eq!(text(&pool, links).await?, format!("{THIRD}2"));

    let attach = "UPDATE conversations SET contact_id = '0190a8f0-0000-7000-8000-0000000000c2'";
    let refused = sqlx::query(attach).execute(&mut app(&pool).await?).await.err().ok_or("rangée")?;
    assert_eq!(refused.as_database_error().and_then(|e| e.code()).as_deref(), Some("55000"));
    let itself = sqlx::query("UPDATE contacts SET merged_into = id").execute(&mut app(&pool).await?).await.err();
    assert_eq!(itself.ok_or("elle-même")?.as_database_error().and_then(|e| e.code()).as_deref(), Some("23514"));
    Ok(())
}

/// Chaque refus a son mot, et n'écrit rien.
#[tokio::test]
async fn ac_p1_t16_merge_refusals_write_nothing() -> TestResult {
    type Case = (&'static str, fn(&MergeError) -> bool);
    let cases: [Case; 6] = [
        // Un email que DMARC contredit ouvre une fiche sans adresse : peut-être une autre personne.
        ("DELETE FROM contact_emails WHERE email = 'karim-perso@example.net'", |e| matches!(e, MergeError::Unconfirmed)),
        ("UPDATE contacts SET unverified_email = 'x@example.net' WHERE display_name = 'karim-nom'", |e| {
            matches!(e, MergeError::Unconfirmed)
        }),
        ("INSERT INTO erasure_followups (contact_id, queued_at) SELECT id, now() FROM contacts WHERE display_name = 'karim-nom'", |e| {
            matches!(e, MergeError::Erased)
        }),
        ("SELECT erase_contact(id, now()) FROM contacts WHERE display_name = 'karim-nom'", |e| {
            matches!(e, MergeError::Erased)
        }),
        ("UPDATE contacts SET merged_into = '0190a8f0-0000-7000-8000-0000000000c3' WHERE display_name = 'karim-nom'", |e| {
            matches!(e, MergeError::Stale)
        }),
        (
            "INSERT INTO contact_emails (email, contact_id) SELECT 'x' || n || '@example.net', '0190a8f0-0000-7000-8000-0000000000c2'
             FROM generate_series(1, 19) AS n",
            |e| matches!(e, MergeError::TooLarge),
        ),
    ];
    for (change, expected) in cases {
        let (pool, _db) = seeded().await?;
        third(&pool).await?;
        sqlx::query(change).execute(&pool).await?;
        let before = text(&pool, ALL).await?;
        for (kept, other) in [(NADIA, KARIM), (KARIM, NADIA)] {
            let refused = merged(&pool, kept, other).await?.err().ok_or(change)?;
            assert!(expected(&refused), "{change} : {refused:?}");
        }
        assert_eq!(text(&pool, ALL).await?, before, "{change}");
    }

    let (pool, _db) = seeded().await?;
    let before = text(&pool, ALL).await?;
    let (nadia, karim) = (ContactId::parse(NADIA)?, ContactId::parse(KARIM)?);
    let mut conn = app(&pool).await?;
    for (kept, other) in [((nadia, 1), (karim, 0)), ((nadia, 2), (karim, 1))] {
        assert!(matches!(merge(&mut conn, &cap()?, kept, other, now()?).await, Err(MergeError::Stale)), "page périmée");
    }
    assert!(matches!(merge(&mut conn, &cap()?, (nadia, 1), (nadia, 1), now()?).await, Err(MergeError::Same)));
    let unknown = ContactId::parse(THIRD)?;
    assert!(matches!(merge(&mut conn, &cap()?, (nadia, 1), (unknown, 0), now()?).await, Err(MergeError::NotFound)));
    assert_eq!(text(&pool, ALL).await?, before);
    Ok(())
}

/// La fiche se désigne par une adresse ou par une demande ; la page montre ce qu'elle contient.
#[tokio::test]
async fn ac_p1_t16_merge_finds_the_other_card() -> TestResult {
    let (pool, _db) = seeded().await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(KARIM_CONV)
        .fetch_one(&pool)
        .await?;
    let seen = by_email(&pool, "KARIM-perso@example.net").await??;
    let expected = Card {
        contact: ContactId::parse(KARIM)?,
        name: Some("karim-nom".to_owned()),
        addresses: vec!["karim-perso@example.net".to_owned()],
        conversations: 1,
        last: Some((number, "karim-sujet".to_owned())),
    };
    assert_eq!(seen, expected);
    let wanted = Wanted::Request(ConversationNumber::new(u64::try_from(number)?)?);
    let mut conn = app(&pool).await?;
    assert_eq!(card(&mut conn, &cap()?, &wanted).await?, expected);
    let unknown = Wanted::Request(ConversationNumber::new(999_999)?);
    assert!(matches!(card(&mut conn, &cap()?, &unknown).await, Err(MergeError::NotFound)));
    assert!(matches!(by_email(&pool, "inconnue@example.net").await?, Err(MergeError::NotFound)));
    Ok(())
}

/// Les bornes sont exactes.
#[test]
fn ac_p1_t16_merge_bounds() -> TestResult {
    let sized = |id: &str, addresses: usize, conversations: i64| {
        let addresses = vec!["a@example.net".to_owned(); addresses];
        TestResult::Ok(Card { contact: ContactId::parse(id)?, name: None, addresses, conversations, last: None })
    };
    let max = i64::from(limits::CONTACT_MERGE_MAX_CONVERSATIONS);
    let addresses = limits::CONTACT_MERGE_MAX_ADDRESSES;
    assert!(check(&sized(NADIA, addresses - 1, max - 1)?, &sized(KARIM, 1, 1)?).is_ok());
    for (more_addresses, more) in [(2, 1), (1, 2)] {
        let refused = check(&sized(NADIA, addresses - 1, max - 1)?, &sized(KARIM, more_addresses, more)?);
        assert!(matches!(refused, Err(MergeError::TooLarge)), "{more_addresses} {more}");
    }
    Ok(())
}

/// Un verrou tenu ailleurs (réponse, effacement) : refus après deux secondes, jamais une attente sans fin.
#[tokio::test]
async fn ac_p1_t16_merge_busy_when_a_card_is_locked() -> TestResult {
    let (pool, _db) = seeded().await?;
    let mut other = pool.begin().await?;
    sqlx::query("SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE").bind(KARIM).execute(&mut *other).await?;
    assert!(matches!(merged(&pool, NADIA, KARIM).await?, Err(MergeError::Busy)));
    other.rollback().await?;
    assert_eq!(merged(&pool, NADIA, KARIM).await??, 1);
    Ok(())
}

/// Une adresse ajoutée à la fiche pendant la fusion attend sa fin ou la fait refuser : jamais perdue sur la fiche rangée.
#[tokio::test]
async fn ac_p1_t16_merge_sees_an_address_added_meanwhile() -> TestResult {
    let (pool, _db) = seeded().await?;
    let mut other = pool.begin().await?;
    sqlx::query("INSERT INTO contact_emails (email, contact_id) VALUES ('karim-neuf@example.net', $1::uuid)")
        .bind(KARIM)
        .execute(&mut *other)
        .await?;
    let (merging, _) = tokio::join!(merged(&pool, NADIA, KARIM), async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        other.commit().await
    });
    assert!(matches!(merging?, Err(MergeError::Stale)));
    Ok(())
}

/// AC-CONTACT-1 après une fusion : effacer la fiche gardée n'en laisse rien, ni de la fiche rangée, ni de ses messages. La
/// page d'effacement compte les deux comme une seule personne.
#[tokio::test]
async fn ac_p1_t16_erasing_the_kept_card_erases_the_merged_one() -> TestResult {
    let (pool, _db) = seeded().await?;
    let principal = testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?;
    let erase_cap = can_erase_person(&principal)?;
    sqlx::query("UPDATE conversations SET bot_version = 7, bot_from = '1.4.0.b'").execute(&pool).await?;
    merged(&pool, NADIA, KARIM).await??;
    // Fiche du formulaire vidée par le lien de suivi (`tracking::confirm`) : un nom, plus d'adresse, aucun email.
    sqlx::query("INSERT INTO contacts (id, display_name, merged_into) VALUES ($1::uuid, 'nadia-formulaire', $2::uuid)")
        .bind(THIRD)
        .bind(NADIA)
        .execute(&pool)
        .await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(NADIA_CONV)
        .fetch_one(&pool)
        .await?;
    let number = ConversationNumber::new(u64::try_from(number)?)?;
    let mut conn = app(&pool).await?;
    let seen = erasure::preview(&mut conn, &erase_cap, number).await?.ok_or("demande")?;
    assert_eq!((seen.conversations, seen.by_others, seen.elsewhere, seen.following), (2, 0, 0, 0));
    assert!(seen.apart.is_empty(), "{:?}", seen.apart);
    let addresses: Vec<&str> = seen.addresses.iter().map(|(address, _)| address.as_str()).collect();
    assert_eq!(addresses, ["karim-perso@example.net", "nadia-perso@example.net"]);

    let (shell, karim) = (ContactId::parse(THIRD)?, ContactId::parse(KARIM)?);
    assert_eq!(seen.merged, [karim, shell]);

    let session = SessionHash::of_token(&ADMIN_SESSION);
    let now = domain::Timestamp::from_unix_micros(NOW)?;
    // Une fiche rangée depuis la page, ou que la page n'a pas montrée comme telle : rien n'est effacé.
    let before = text(&pool, ALL).await?;
    for (contact, merged) in [(NADIA, &[][..]), (NADIA, &[karim]), (KARIM, &[])] {
        reauthenticate_admin(&pool, contact, NOW).await?;
        let reauth = ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged };
        let refused =
            erasure::erase(&mut app(&pool).await?, &erase_cap, Some(reauth), ContactId::parse(contact)?, now).await;
        assert!(matches!(refused, Err(erasure::ErasureError::Linked(_))), "{contact} {merged:?}");
    }
    assert_eq!(text(&pool, ALL).await?, before);
    reauthenticate_admin(&pool, NADIA, NOW).await?;
    let reauth = ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged: &seen.merged };
    let done = erasure::erase(&mut conn, &erase_cap, Some(reauth), ContactId::parse(NADIA)?, now).await?;
    assert_eq!(done, Erased::Now(Links { following: 2, kept: 0 }));
    for id in erasure::followups(&pool).await? {
        erasure::erase_followup(&mut conn, &testkit::erasure::replay_capability(), id, now).await?;
    }
    for marker in ["nadia-", "karim-"] {
        assert_eq!(personal_data_left(&pool, None, marker).await?, Vec::<String>::new(), "{marker}");
    }
    assert_eq!(text(&pool, "SELECT count(bot_from)::text FROM conversations").await?, "0", "ni l'étape du bot");
    Ok(())
}

/// Seul un blocage entre deux écritures se dit « occupée » : l'agent peut réessayer. Toute autre panne reste une panne.
#[tokio::test]
async fn ac_p1_t16_merge_busy_only_for_a_conflict() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    for (state, busy) in [("55P03", true), ("40P01", true), ("40001", true), ("22012", false), ("55000", false)] {
        let raise = format!("DO $$ BEGIN RAISE EXCEPTION 'essai' USING ERRCODE = '{state}'; END $$");
        let error = sqlx::raw_sql(sqlx::AssertSqlSafe(raise)).execute(&pool).await.err().ok_or("erreur attendue")?;
        assert_eq!(matches!(MergeError::from(error), MergeError::Busy), busy, "{state}");
    }
    Ok(())
}

/// Le droit de traiter les demandes est relu dans la transaction (AC-RBAC-6-4) : un retrait en cours est attendu, puis vu.
#[tokio::test]
async fn ac_p2_t39_merge_rechecks_the_right() -> TestResult {
    let (pool, _db) = seeded().await?;
    let before = text(&pool, ALL).await?;
    for lose in ["UPDATE agents SET disabled_at = now()", "UPDATE agents SET disabled_at = NULL, role = 'viewer'"] {
        sqlx::query(lose).execute(&pool).await?;
        let refused = merged(&pool, NADIA, KARIM).await?;
        assert!(matches!(refused, Err(MergeError::Denied)), "{lose} : {refused:?}");
    }
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    let mut removal = pool.begin().await?;
    sqlx::query("UPDATE agents SET disabled_at = now()").execute(&mut *removal).await?;
    let (refused, committed) = tokio::join!(merged(&pool, NADIA, KARIM), release(&pool, removal));
    committed?;
    assert!(matches!(refused?, Err(MergeError::Denied)));
    assert_eq!(text(&pool, ALL).await?, before);

    // Compte tenu trop longtemps : occupé, pas une panne.
    sqlx::query("UPDATE agents SET disabled_at = NULL").execute(&pool).await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM agents FOR UPDATE").execute(&mut *held).await?;
    let refused = merged(&pool, NADIA, KARIM).await?;
    assert!(matches!(refused, Err(MergeError::Busy)), "{refused:?}");
    held.rollback().await?;
    sqlx::query("ALTER TABLE agent_grants RENAME TO agent_grants_x").execute(&pool).await?;
    let refused = merged(&pool, NADIA, KARIM).await?;
    assert!(matches!(refused, Err(MergeError::Store(_))), "une panne reste une panne : {refused:?}");
    sqlx::query("ALTER TABLE agent_grants_x RENAME TO agent_grants").execute(&pool).await?;
    assert_eq!(merged(&pool, NADIA, KARIM).await??, 1);
    Ok(())
}

/// Valide `removal` quand le geste l'attend, et pas avant : la base montre l'attente.
async fn release(pool: &PgPool, removal: sqlx::Transaction<'static, sqlx::Postgres>) -> TestResult {
    testkit::db::wait_for_locks(pool, 1).await?;
    Ok(removal.commit().await?)
}
