//! P2-T8b5 : tâche `anonymisation` (`jobs::anonymise`). Base jetable, rôle `app_rw`. Données inventées (`testkit::erasure`).

mod support;

use std::time::Duration;

use domain::limits::{ANONYMISE_BATCH_MAX, RETENTION_BATCH_PAUSE, RETENTION_PERIOD};
use domain::service_settings::ServiceSettings;
use domain::timestamp::Timestamp;
use jobs::anonymise::{Pass, pass, run};
use jobs::erasure::{self, ErasureList};
use jobs::reception::Pause;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::blobs::FsBlobStore;
use store::erasure::ListKey;
use store::service_settings::Live;
use testkit::erasure::{personal_data_left, seed, store_files};

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const NOW: i64 = 1_796_205_600_000_000;
const BATCH: i64 = ANONYMISE_BATCH_MAX as i64;

/// S'arrête après `stop_after` attentes ; coche ou décoche l'option pendant l'une d'elles.
struct FakePause {
    asked: Vec<Duration>,
    stop_after: usize,
    then: Option<(usize, i32, PgPool)>,
}

impl FakePause {
    fn new(stop_after: usize) -> Self {
        Self { asked: Vec::new(), stop_after, then: None }
    }
}

impl Pause for FakePause {
    async fn pause(&mut self, delay: Duration) -> bool {
        self.asked.push(delay);
        if let Some((turn, months, pool)) = &self.then
            && self.asked.len() == *turn
            && choose(pool, *months).await.is_err()
        {
            return false;
        }
        self.asked.len() < self.stop_after
    }
}

async fn app_pool(pool: &PgPool) -> Result<PgPool, Error> {
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

async fn choose(pool: &PgPool, months: i32) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE service_settings SET anonymise_months = $1, auto_close_hours = 0, raw_days = 0, sent_file_days = 0",
    )
    .bind(months)
    .execute(pool)
    .await
    .map(drop)
}

/// `people` personnes dont la demande est finie depuis `days` jours.
async fn people(pool: &PgPool, people: i64, days: i32) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) SELECT 'vieux-' || n FROM generate_series(1, $1) AS n RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'closed', 'epoch'::timestamptz + $2 * interval '1 microsecond' - $3 * interval '1 day' FROM c",
    )
    .bind(people)
    .bind(NOW)
    .bind(days)
    .execute(pool)
    .await
    .map(drop)
}

async fn named(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM contacts WHERE display_name IS NOT NULL").fetch_one(pool).await
}

fn clock() -> Result<testkit::FakeClock, Error> {
    Ok(testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?))
}

/// Éteinte sans choix du propriétaire, elle ne touche à rien. Cochée, elle suit les mois choisis (24 mois font 731 jours) et vide
/// lot après lot. Décochée entre deux lots, elle s'arrête.
#[tokio::test]
async fn ac_p2_t8b_old_requests_task_follows_the_setting() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let (capture, _guard) = support::Capture::install();
    people(&pool, 2 * BATCH + 1, 732).await?;
    people(&pool, 1, 730).await?;
    let mut pause = FakePause::new(2);
    run(&app, &live, &clock()?, &mut pause).await;
    assert_eq!((pause.asked, named(&pool).await?), (vec![RETENTION_PERIOD; 2], 2 * BATCH + 2));
    assert_eq!(capture.passes(), Vec::<Vec<(String, String)>>::new());

    choose(&pool, 24).await?;
    let mut pause = FakePause { then: Some((1, 0, pool.clone())), ..FakePause::new(2) };
    run(&app, &live, &clock()?, &mut pause).await;
    assert_eq!(
        (pause.asked, named(&pool).await?),
        (vec![RETENTION_BATCH_PAUSE, RETENTION_PERIOD], BATCH + 2),
        "décochée"
    );
    let done = |items| support::pass_line("INFO", "ok", items, "anonymisation");
    assert_eq!(capture.passes(), [done(u64::from(ANONYMISE_BATCH_MAX))]);

    choose(&pool, 24).await?;
    let mut pause = FakePause::new(2);
    run(&app, &live, &clock()?, &mut pause).await;
    assert_eq!(
        (pause.asked, named(&pool).await?),
        (vec![RETENTION_BATCH_PAUSE, RETENTION_PERIOD], 1),
        "la récente reste"
    );
    assert_eq!(capture.passes(), [done(u64::from(ANONYMISE_BATCH_MAX)), done(1)]);
    Ok(())
}

/// Une personne impossible à traiter n'arrête pas les autres, une base qui s'arrête si : le passage est dit en échec, avec ce qui est fait. Base illisible :
/// nouvel essai bientôt.
#[tokio::test]
async fn ac_p2_t8b_old_requests_task_goes_past_a_failure() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    people(&pool, 3, 800).await?;
    choose(&pool, 24).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION bloque() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
           IF OLD.display_name = 'vieux-2' THEN RAISE EXCEPTION 'non' USING ERRCODE = 'check_violation'; END IF; RETURN NEW; END $$;
         CREATE TRIGGER bloque BEFORE UPDATE ON contacts FOR EACH ROW EXECUTE FUNCTION bloque()",
    )
    .execute(&pool)
    .await?;
    let (capture, _guard) = support::Capture::install();
    let mut pause = FakePause::new(1);
    run(&app, &live, &clock()?, &mut pause).await;
    assert_eq!((pause.asked, named(&pool).await?), (vec![RETENTION_PERIOD], 1));
    let lines = capture.all();
    let field = |message: &str, name: &str| {
        let line = lines.iter().find(|line| line.get("message").is_some_and(|m| m == message));
        line.and_then(|line| line.get(name)).cloned()
    };
    let refused = field("personnes impossibles à rendre anonymes, nouvel essai au prochain tour", "contacts");
    assert_eq!(refused.as_deref(), Some("1"));
    assert_eq!([field("passage", "level"), field("passage", "items")], [Some("WARN".to_owned()), Some("2".to_owned())]);

    // Base qui s'arrête au milieu du lot : tout le lot s'interrompt, sans compter la personne comme refusée.
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION bloque() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
           RAISE EXCEPTION 'arrêt' USING ERRCODE = 'admin_shutdown'; END $$",
    )
    .execute(&pool)
    .await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let mut after = None;
    assert!(pass(&app, now.checked_sub(Duration::from_hours(24 * 731))?, now, &mut after).await.is_err());
    assert_eq!((after, named(&pool).await?), (None, 1));

    sqlx::query("REVOKE SELECT ON conversations FROM app_rw").execute(&pool).await?;
    let mut pause = FakePause::new(1);
    run(&app, &live, &clock()?, &mut pause).await;
    assert_eq!(pause.asked, [RETENTION_BATCH_PAUSE]);
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "anonymisation")]);
    Ok(())
}

/// Ce qui est fini en 2020 pour les deux personnes du jeu, l'option étant cochée.
const OLD: &str = "
UPDATE conversations SET status = 'closed', status_since = '2020-01-01Z';
UPDATE messages SET created_at = '2020-01-01Z';
UPDATE inbound_emails SET received_at = '2020-01-01Z';
UPDATE drafts SET updated_at = '2020-01-01Z';
DELETE FROM bot_list_entries;
";

/// Un email attend : personne n'est touché, et le lot suivant reprend au début.
#[tokio::test]
async fn ac_p2_t8b_old_requests_wait_for_the_mail() -> TestResult {
    let now = Timestamp::from_unix_micros(NOW)?;
    let before = now.checked_sub(Duration::from_hours(24 * 731))?;
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    seed(&pool).await?;
    sqlx::raw_sql(OLD).execute(&pool).await?;
    choose(&pool, 24).await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
         VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 9, 'stored', decode(repeat('09', 32), 'hex'), 1)",
    )
    .execute(&pool)
    .await?;
    let mut after = None;
    assert_eq!(pass(&app, before, now, &mut after).await?, Pass { busy: 2, ..Pass::default() });
    assert_eq!((after, named(&pool).await?), (None, 2));
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'canary' FROM inbound_emails WHERE uid = 9",
    )
    .execute(&pool)
    .await?;
    assert_eq!(pass(&app, before, now, &mut after).await?, Pass { done: 2, ..Pass::default() });
    assert_eq!(pass(&app, before, now, &mut after).await?, Pass::default());
    Ok(())
}

/// Reportées, les personnes se disent au journal, par leur nombre et une fois par tour, même en plusieurs lots (P1-T22u).
#[tokio::test]
async fn ac_p1_t22_postponed_people_are_said_once_a_round() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    seed(&pool).await?;
    sqlx::raw_sql(OLD).execute(&pool).await?;
    people(&pool, BATCH, 800).await?;
    choose(&pool, 24).await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
         VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 9, 'stored', decode(repeat('09', 32), 'hex'), 1)",
    )
    .execute(&pool)
    .await?;
    let (capture, _guard) = support::Capture::install();
    let postponed = || {
        let lines = capture.all().into_iter();
        let said = lines.filter(|line| line.get("message").is_some_and(|text| text.contains("reportées")));
        said.map(|mut line| (line.remove("level"), line.remove("contacts"))).collect::<Vec<_>>()
    };
    // Deux tours de suite : chacun dit son nombre, pas le total depuis le démarrage.
    let mut pause = FakePause::new(4);
    run(&app, &live, &clock()?, &mut pause).await;
    assert_eq!(pause.asked, [RETENTION_BATCH_PAUSE, RETENTION_PERIOD, RETENTION_BATCH_PAUSE, RETENTION_PERIOD]);
    let once = (Some("INFO".to_owned()), Some((BATCH + 2).to_string()));
    assert_eq!(postponed(), [once.clone(), once]);

    // Option décochée entre deux lots : rien ne sera repris, donc rien n'est annoncé.
    let mut pause = FakePause { then: Some((1, 0, pool.clone())), ..FakePause::new(2) };
    run(&app, &live, &clock()?, &mut pause).await;
    assert_eq!((pause.asked, postponed()), (vec![RETENTION_BATCH_PAUSE, RETENTION_PERIOD], Vec::new()));
    choose(&pool, 24).await?;

    // Plus rien n'attend : la ligne ne revient pas.
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'canary' FROM inbound_emails WHERE uid = 9",
    )
    .execute(&pool)
    .await?;
    run(&app, &live, &clock()?, &mut FakePause::new(2)).await;
    assert_eq!((postponed(), named(&pool).await?), (Vec::new(), 0));
    Ok(())
}

/// Ses fichiers partent par la tâche `effacement`, sans que la liste hors base la reçoive. Une base et un stockage d'avant, remis en
/// place : la liste ne rejoue rien, la règle la rend anonyme de nouveau.
#[tokio::test]
async fn ac_p2_t8b_old_requests_anonymous_again_after_restore() -> TestResult {
    let now = Timestamp::from_unix_micros(NOW)?;
    let before = now.checked_sub(Duration::from_hours(24 * 731))?;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("anonymise-restore");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let blobs = FsBlobStore::open(&dir)?;
    let list = ErasureList::in_dir(&dir, Some(ListKey::derive_from_hex(&"5a".repeat(32))?));
    for state in ["en service", "restaurée"] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = app_pool(&pool).await?;
        seed(&pool).await?;
        sqlx::raw_sql(OLD).execute(&pool).await?;
        choose(&pool, 24).await?;
        store_files(&dir)?;
        let idle = erasure::pass(&pool, &blobs, &list, now).await?;
        assert_eq!((idle.replayed, idle.listed, named(&pool).await?), (0, 0, 2), "{state}");
        assert_eq!(pass(&app, before, now, &mut None).await?, Pass { done: 2, ..Pass::default() }, "{state}");
        let cleaned = erasure::pass(&pool, &blobs, &list, now).await?;
        assert_eq!((cleaned.listed, cleaned.cleaned), (0, 7), "{state}");
        for person in ["nadia", "karim"] {
            assert_eq!(personal_data_left(&pool, Some(&dir), person).await?, Vec::<String>::new(), "{state} {person}");
        }
    }
    Ok(())
}
