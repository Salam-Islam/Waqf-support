//! P1-T16d (SPEC F-CONTACT-1) : fiche contact corrigée par un agent, sous le rôle de l'application (`app_rw`). Données inventées
//! (`testkit::erasure`).

use domain::authz::{CanEditContact, can_edit_contact};
use domain::contact_card::{CardEdit, ContactNotes, Field, MosqueRef};
use domain::display_name::DisplayName;
use domain::{AgentId, ContactId, ConversationNumber, Locale, Role, Timestamp, limits};
use sqlx::postgres::PgListener;
use sqlx::{PgConnection, PgPool};
use store::audit::AuditStoreError;
use store::contact_card::{CardError, ContactCard, edit, read};
use testkit::erasure::{ADMIN, KARIM, KARIM_CONV, NADIA, NADIA_CONV, personal_data_left};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KEEP: CardEdit = CardEdit { name: Field::Keep, language: Field::Keep, mosque: Field::Keep, notes: Field::Keep };

fn cap() -> TestResult<CanEditContact> {
    Ok(can_edit_contact(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Agent)?)?)
}

fn now() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_796_205_600_000_000)?)
}

async fn seeded() -> TestResult<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    Ok((pool, db))
}

/// Connexion neuve à chaque appel : une transaction abandonnée ne garde pas ses verrous pour la suite.
async fn app(pool: &PgPool) -> TestResult<PgConnection> {
    let mut conn = pool.acquire().await?.detach();
    sqlx::query("SET ROLE app_rw").execute(&mut conn).await?;
    Ok(conn)
}

async fn number_of(pool: &PgPool, conversation: &str) -> TestResult<ConversationNumber> {
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(conversation)
        .fetch_one(pool)
        .await?;
    Ok(ConversationNumber::new(u64::try_from(number)?)?)
}

async fn card(pool: &PgPool, conversation: &str) -> TestResult<ContactCard> {
    Ok(read(&mut app(pool).await?, &cap()?, number_of(pool, conversation).await?).await?)
}

/// Corrige la fiche de Nadia telle qu'elle est maintenant.
async fn edited(pool: &PgPool, change: &CardEdit) -> TestResult<Result<bool, CardError>> {
    let seen = card(pool, NADIA_CONV).await?;
    let number = number_of(pool, NADIA_CONV).await?;
    Ok(edit(&mut app(pool).await?, &cap()?, number, (seen.contact, &seen.revision), change, now()?).await)
}

async fn text(pool: &PgPool, sql: &'static str) -> TestResult<String> {
    Ok(sqlx::query_scalar::<_, Option<String>>(sql).fetch_one(pool).await?.unwrap_or_default())
}

fn named(name: &str) -> TestResult<CardEdit> {
    Ok(CardEdit { name: Field::Set(DisplayName::parse(name)?), ..KEEP })
}

const CARDS: &str = "SELECT string_agg(concat_ws('|', display_name, locale, mosque_ref, notes, former_names), E'\\n--\\n' ORDER BY id) FROM contacts";
const AUDIT: &str =
    "SELECT string_agg(concat_ws('|', actor_id, action, target, details), E'\\n' ORDER BY seq) FROM audit.audit_log";

/// Les quatre champs s'écrivent, se vident ou restent ; l'audit dit lesquels ont changé, jamais leur contenu ; les pages
/// ouvertes sur les demandes de la personne se relisent.
#[tokio::test]
async fn ac_p1_t16_card_writes_each_field() -> TestResult {
    let (pool, _db) = seeded().await?;
    let mut heard = PgListener::connect_with(&pool).await?;
    heard.listen("conv_changed").await?;
    let all = CardEdit {
        name: Field::Set(DisplayName::parse("nadia-corrigee")?),
        language: Field::Set(Locale::parse("ar")?),
        mosque: Field::Set(MosqueRef::parse("nadia-lilas")?),
        notes: Field::Set(ContactNotes::parse("nadia-imam\nle soir")?),
    };
    assert!(edited(&pool, &all).await??);
    let karim = "karim-nom|karim-note|{}";
    assert_eq!(
        text(&pool, CARDS).await?,
        format!("nadia-corrigee|ar|nadia-lilas|nadia-imam\nle soir|{{nadia-nom}}\n--\n{karim}")
    );
    let note = tokio::time::timeout(std::time::Duration::from_secs(5), heard.recv()).await??;
    assert_eq!(note.payload(), NADIA_CONV);
    let first = format!(
        "{ADMIN}|contact.edited|contact:{NADIA}|{{\"name\": true, \"notes\": true, \"mosque\": true, \"language\": true}}"
    );
    assert_eq!(text(&pool, AUDIT).await?, first);

    // La même valeur, ou rien : ni écriture ni audit.
    for same in [&KEEP, &all] {
        assert!(!edited(&pool, same).await??);
    }
    assert_eq!(text(&pool, AUDIT).await?, first);

    let cleared = CardEdit { language: Field::Clear, mosque: Field::Clear, notes: Field::Clear, ..KEEP };
    assert!(edited(&pool, &cleared).await??);
    assert_eq!(text(&pool, CARDS).await?, format!("nadia-corrigee|{{nadia-nom}}\n--\n{karim}"));
    let second =
        format!("{ADMIN}|contact.edited|contact:{NADIA}|{{\"notes\": true, \"mosque\": true, \"language\": true}}");
    assert_eq!(text(&pool, AUDIT).await?, format!("{first}\n{second}"));
    Ok(())
}

/// Les noms d'avant restent, sans doublon ni vide, les plus récents seulement ; l'effacement les emporte.
#[tokio::test]
async fn ac_p1_t16_card_keeps_former_names_until_erasure() -> TestResult {
    let (pool, _db) = seeded().await?;
    let former = "SELECT former_names::text FROM contacts WHERE display_name IS DISTINCT FROM 'karim-nom'";
    assert!(edited(&pool, &CardEdit { name: Field::Clear, ..KEEP }).await??);
    assert_eq!(text(&pool, former).await?, "{nadia-nom}");
    for name in ["nadia-a", "nadia-b", "nadia-a", "nadia-b"] {
        assert!(edited(&pool, &named(name)?).await??);
    }
    assert_eq!(text(&pool, former).await?, "{nadia-nom,nadia-b,nadia-a}");
    for n in 0..limits::CONTACT_FORMER_NAMES_MAX {
        assert!(edited(&pool, &named(&format!("nadia-{n}"))?).await??);
    }
    assert_eq!(
        text(&pool, former).await?,
        "{nadia-b,nadia-0,nadia-1,nadia-2,nadia-3,nadia-4,nadia-5,nadia-6,nadia-7,nadia-8}"
    );

    assert!(personal_data_left(&pool, None, "nadia-b").await?.contains(&"public.contacts".to_owned()));
    sqlx::query("SELECT erase_contact($1::uuid, now())").bind(NADIA).execute(&pool).await?;
    assert_eq!(personal_data_left(&pool, None, "nadia-b").await?, Vec::<String>::new());
    sqlx::query("UPDATE contacts SET former_names = '{nadia-b}' WHERE id = $1::uuid")
        .bind(NADIA)
        .execute(&pool)
        .await?;
    assert_eq!(text(&pool, former).await?, "{}");
    Ok(())
}

/// Une page périmée, une autre fiche, une fiche effacée ou en cours d'effacement, une demande inconnue : rien n'est écrit.
#[tokio::test]
async fn ac_p1_t16_card_refusals_write_nothing() -> TestResult {
    let (pool, _db) = seeded().await?;
    let number = number_of(&pool, NADIA_CONV).await?;
    let seen = card(&pool, NADIA_CONV).await?;
    let karim = card(&pool, KARIM_CONV).await?;
    assert_eq!((seen.contact, karim.contact), (ContactId::parse(NADIA)?, ContactId::parse(KARIM)?));
    assert_eq!((seen.name.as_deref(), seen.mosque.as_deref()), (Some("nadia-nom"), Some("nadia-mosquee")));
    assert_eq!((seen.notes.as_deref(), seen.language.as_deref()), (Some("nadia-note"), None));
    let change = named("nadia-autre")?;
    assert!(edited(&pool, &CardEdit { notes: Field::Clear, ..KEEP }).await??);
    let before = (text(&pool, CARDS).await?, text(&pool, AUDIT).await?);
    for stale in [(seen.contact, &seen.revision), (karim.contact, &karim.revision)] {
        let refused = edit(&mut app(&pool).await?, &cap()?, number, (stale.0, stale.1), &change, now()?).await;
        assert!(matches!(refused, Err(CardError::Stale)), "{refused:?}");
    }
    let unknown = ConversationNumber::new(999_999)?;
    let refused = edit(&mut app(&pool).await?, &cap()?, unknown, (seen.contact, &seen.revision), &change, now()?).await;
    assert!(matches!(refused, Err(CardError::Gone)), "{refused:?}");
    assert_eq!((text(&pool, CARDS).await?, text(&pool, AUDIT).await?), before);

    let (now, at) = (card(&pool, NADIA_CONV).await?, now()?);
    let queued = "INSERT INTO erasure_followups (contact_id, queued_at) VALUES ($1::uuid, now())";
    sqlx::query(queued).bind(NADIA).execute(&pool).await?;
    let refused = edit(&mut app(&pool).await?, &cap()?, number, (now.contact, &now.revision), &change, at).await;
    assert!(matches!(refused, Err(CardError::Gone)), "{refused:?}");
    assert!(matches!(read(&mut app(&pool).await?, &cap()?, number).await, Err(CardError::Gone)));
    sqlx::query("DELETE FROM erasure_followups").execute(&pool).await?;
    assert_eq!((text(&pool, CARDS).await?, text(&pool, AUDIT).await?), before);
    sqlx::query("SELECT erase_contact($1::uuid, now())").bind(NADIA).execute(&pool).await?;
    let refused = edit(&mut app(&pool).await?, &cap()?, number, (now.contact, &now.revision), &change, at).await;
    assert!(matches!(refused, Err(CardError::Gone)), "{refused:?}");
    assert!(matches!(read(&mut app(&pool).await?, &cap()?, number).await, Err(CardError::Gone)));
    Ok(())
}

/// Deux agents en même temps : le second attend, relit la fiche et n'écrase pas ce que le premier vient d'écrire.
#[tokio::test]
async fn ac_p1_t16_card_second_writer_sees_the_first() -> TestResult {
    let (pool, _db) = seeded().await?;
    let (seen, number) = (card(&pool, NADIA_CONV).await?, number_of(&pool, NADIA_CONV).await?);
    let mut first = pool.begin().await?;
    sqlx::query("UPDATE contacts SET notes = 'du collègue' WHERE id = $1::uuid")
        .bind(NADIA)
        .execute(&mut *first)
        .await?;
    let (mut conn, cap, change) = (app(&pool).await?, cap()?, named("nadia-autre")?);
    let waiting = "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_stat_activity a USING (pid)
                                   WHERE NOT l.granted AND a.datname = current_database())";
    let release = async {
        while !sqlx::query_scalar::<_, bool>(waiting).fetch_one(&pool).await? {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        first.commit().await
    };
    let (refused, released) =
        tokio::join!(edit(&mut conn, &cap, number, (seen.contact, &seen.revision), &change, now()?), release);
    released?;
    assert!(matches!(refused, Err(CardError::Stale)), "{refused:?}");
    assert!(text(&pool, CARDS).await?.starts_with("nadia-nom|nadia-mosquee|du collègue|{}"));
    Ok(())
}

/// Tenue par une fusion ou un effacement : l'attente est bornée, et se dit « occupée ». Toute autre panne reste une panne.
#[tokio::test]
async fn ac_p1_t16_card_busy_only_for_a_conflict() -> TestResult {
    let (pool, _db) = seeded().await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE").bind(NADIA).execute(&mut *held).await?;
    let refused = edited(&pool, &named("nadia-autre")?).await?;
    assert!(matches!(refused, Err(CardError::Busy)), "{refused:?}");
    held.rollback().await?;
    for (state, busy) in [("55P03", true), ("40P01", true), ("40001", true), ("22012", false), ("55000", false)] {
        let raise = format!("DO $$ BEGIN RAISE EXCEPTION 'essai' USING ERRCODE = '{state}'; END $$");
        let error = sqlx::raw_sql(sqlx::AssertSqlSafe(raise)).execute(&pool).await.err().ok_or("erreur attendue")?;
        assert_eq!(matches!(CardError::from(error), CardError::Busy), busy, "{state}");
        let audit = AuditStoreError::Database { sqlstate: Some(state.to_owned()) };
        assert_eq!(matches!(CardError::from(audit), CardError::Busy), busy, "journal, {state}");
    }
    Ok(())
}

/// Le droit de traiter les demandes est relu dans la transaction (AC-RBAC-6-4) : un retrait en cours est attendu, puis vu.
#[tokio::test]
async fn ac_p2_t39_card_rechecks_the_right() -> TestResult {
    let (pool, _db) = seeded().await?;
    let (before, change) = (text(&pool, CARDS).await?, named("nadia-autre")?);
    for lose in ["UPDATE agents SET disabled_at = now()", "UPDATE agents SET disabled_at = NULL, role = 'viewer'"] {
        sqlx::query(lose).execute(&pool).await?;
        let refused = edited(&pool, &change).await?;
        assert!(matches!(refused, Err(CardError::Denied)), "{lose} : {refused:?}");
    }
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    let mut removal = pool.begin().await?;
    sqlx::query("UPDATE agents SET disabled_at = now()").execute(&mut *removal).await?;
    let (refused, committed) = tokio::join!(edited(&pool, &change), release(&pool, removal));
    committed?;
    assert!(matches!(refused?, Err(CardError::Denied)));
    assert_eq!((text(&pool, CARDS).await?, text(&pool, AUDIT).await?), (before, String::new()));

    // Compte tenu trop longtemps : occupé, pas une panne.
    sqlx::query("UPDATE agents SET disabled_at = NULL").execute(&pool).await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM agents FOR UPDATE").execute(&mut *held).await?;
    let refused = edited(&pool, &change).await?;
    assert!(matches!(refused, Err(CardError::Busy)), "{refused:?}");
    held.rollback().await?;
    sqlx::query("ALTER TABLE agent_grants RENAME TO agent_grants_x").execute(&pool).await?;
    let refused = edited(&pool, &change).await?;
    assert!(matches!(refused, Err(CardError::Store(_))), "une panne reste une panne : {refused:?}");
    sqlx::query("ALTER TABLE agent_grants_x RENAME TO agent_grants").execute(&pool).await?;
    assert!(edited(&pool, &change).await??);
    Ok(())
}

/// Valide `removal` quand le geste l'attend, et pas avant : la base montre l'attente.
async fn release(pool: &PgPool, removal: sqlx::Transaction<'static, sqlx::Postgres>) -> TestResult {
    testkit::db::wait_for_locks(pool, 1).await?;
    Ok(removal.commit().await?)
}
