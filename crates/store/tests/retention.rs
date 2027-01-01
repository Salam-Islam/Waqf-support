//! P2-T8b4 (F-GDPR-1, migration 0095) : durées de conservation du brut des emails et des fichiers envoyés. Les lectures et
//! écritures de l'application tournent sous `app_rw` : les gardes de la base s'appliquent. Données inventées
//! (`testkit::erasure`) : 101 (Nadia) et 104 (Karim) traités, 102 refusé ; `f1` part avec la réponse de Nadia.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::attachment::Shown;
use domain::authz::{can_erase_person, can_open_attachment};
use domain::ports::RawSha256;
use domain::{AgentId, ContactId, Role, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::RepoError;
use store::erasure::{self, Erased, ErasureError, ErasureReauth, Links};
use store::retention::{Due, RawCursor, due_raws, due_sent_files, purge_raws, purge_sent_files};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use testkit::erasure::{ADMIN, ADMIN_SESSION, ERASE_TOKEN, NADIA, reauthenticate_admin, seed};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DAY_US: i64 = 86_400_000_000;
const REPLY: &str = "0190a8f0-0000-7000-8000-0000000002f1";

async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
    let options = (*pool.connect_options()).clone();
    let setup = PgPoolOptions::new()
        .after_connect(|conn, _| Box::pin(async move { sqlx::query("SET ROLE app_rw").execute(conn).await.map(drop) }));
    Ok(setup.connect_with(options).await?)
}

/// L'instant d'il y a `days` jours (les gardes de la base lisent son horloge).
fn ago(days: i64) -> TestResult<Timestamp> {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_micros();
    Ok(Timestamp::from_unix_micros(i64::try_from(micros)? - days * DAY_US)?)
}

async fn texts(pool: &PgPool, sql: &'static str) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// Tout le jeu a 100 jours. En plus : `05` en échec, `06` en attente, `07` doublon, `08` sonde du canari, `09` d'hier.
async fn aged(pool: &PgPool) -> TestResult {
    seed(pool).await?;
    sqlx::raw_sql(
        "INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
           SELECT ('0190a8f0-0000-7000-8000-00000000010' || n)::uuid, '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, n,
                  'stored', decode(repeat('0' || n, 32), 'hex'), 100 FROM generate_series(5, 9) AS n;
         INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES
           ('0190a8f0-0000-7000-8000-000000000105', 'failed'), ('0190a8f0-0000-7000-8000-000000000107', 'duplicate'),
           ('0190a8f0-0000-7000-8000-000000000108', 'canary'), ('0190a8f0-0000-7000-8000-000000000109', 'duplicate');
         UPDATE inbound_emails SET received_at = now() - interval '100 days';
         UPDATE inbound_emails SET received_at = now() - interval '1 day' WHERE uid = 9;",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Ferme la demande de Nadia il y a `days` jours.
async fn close(pool: &PgPool, status: &str, days: i32) -> TestResult {
    sqlx::query(
        "UPDATE conversations SET status = $1::conv_status, status_since = now() - $2 * interval '1 day',
                status_by_kind = CASE WHEN $1 IN ('resolved', 'spam') THEN 'system' END
         WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'",
    )
    .bind(status)
    .bind(days)
    .execute(pool)
    .await?;
    Ok(())
}

const QUEUED: &str = "SELECT left(encode(blob_sha256, 'hex'), 2) FROM erasure_blobs ORDER BY 1";
const PURGED: &str = "SELECT concat_ws('|', right(inbound_id::text, 3), reason) FROM inbound_purges ORDER BY 1";

/// Seuls les emails traités et assez vieux partent ; le refusé, l'échec, l'attente et le récent restent. La ligne du
/// registre garde son empreinte, et le contenu attend sa suppression.
#[tokio::test]
async fn ac_p2_t8b_raw_retention_spares_unprocessed_and_recent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(due_raws(&app, ago(90)?).await?, Due { items: 4, bytes: 400 });
    assert_eq!(due_raws(&app, ago(101)?).await?, Due::default());
    assert_eq!(purge_raws(&app, ago(101)?, ago(0)?, &mut RawCursor::default()).await?, 0, "durée pas encore passée");
    assert_eq!(texts(&pool, QUEUED).await?, Vec::<String>::new());
    assert_eq!(purge_raws(&app, ago(90)?, ago(0)?, &mut RawCursor::default()).await?, 4);
    assert_eq!(texts(&pool, PURGED).await?, ["101|retention", "104|retention", "107|retention", "108|retention"]);
    assert_eq!(texts(&pool, QUEUED).await?, ["01", "04", "07", "08"]);
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM inbound_emails WHERE raw_sha256 IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(kept, 8);
    assert_eq!(due_raws(&app, ago(90)?).await?, Due::default());
    assert_eq!(purge_raws(&app, ago(90)?, ago(0)?, &mut RawCursor::default()).await?, 0, "une seule fois");
    Ok(())
}

/// Un lot est borné, le suivant reprend après le précédent, à dates égales aussi.
#[tokio::test]
async fn ac_p2_t8b_raw_retention_runs_in_bounded_batches() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "WITH e AS (
           INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
             SELECT '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 2, n, 'stored', sha256(n::text::bytea), 1,
                    now() - interval '100 days' FROM generate_series(1, 45) AS n RETURNING id)
         INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'duplicate' FROM e",
    )
    .execute(&pool)
    .await?;
    let (app, mut after) = (app_pool(&pool).await?, RawCursor::default());
    let mut batches = Vec::new();
    for _ in 0..3 {
        batches.push(purge_raws(&app, ago(90)?, ago(0)?, &mut after).await?);
    }
    assert_eq!(batches, [usize::from(limits::RETENTION_BATCH_MAX), 5, 0]);
    Ok(())
}

/// La base tient la règle sans faire confiance à l'application : ni brut récent ou pas traité, ni fichier d'une demande
/// pas fermée depuis longtemps, ni retour en arrière.
#[tokio::test]
async fn ac_p2_t8b_app_rw_cannot_purge_what_must_be_kept() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_owned());
    for sql in [
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000102', 'retention')",
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000105', 'retention')",
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000106', 'retention')",
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000109', 'retention')",
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000101', 'erasure')",
        "UPDATE inbound_emails SET received_at = now() - interval '1 year'",
        "UPDATE reply_files SET purged_at = now()",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "app_rw : {sql}");
    }
    const PURGE_FILE: &str = "UPDATE reply_files SET purged_at = now()";
    for (status, days) in [("resolved", 400), ("closed", 88)] {
        close(&pool, status, days).await?;
        assert_eq!(as_role(&mut conn, "app_rw", PURGE_FILE).await?, denied, "{status} depuis {days} jours");
    }
    close(&pool, "closed", 91).await?;
    assert_eq!(as_role(&mut conn, "app_rw", PURGE_FILE).await?, None);
    for sql in [PURGE_FILE, "UPDATE reply_files SET purged_at = NULL"] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "app_rw : {sql}");
    }
    let detached = "UPDATE reply_files SET message_id = NULL";
    assert_eq!(as_role(&mut conn, "app_rw", detached).await?, Some(CHECK_VIOLATION.to_owned()), "jamais un brouillon");
    Ok(())
}

/// Fichiers envoyés : la clôture compte, pas la date d'envoi. Active, résolue ou fermée depuis peu : rien ne part. Une
/// réponse au résultat inconnu garde ses fichiers. Après la purge, le nom et la taille restent, dits « expirés ».
#[tokio::test]
async fn ac_p2_t8b_sent_files_kept_until_long_after_closing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    sqlx::raw_sql("UPDATE reply_files SET created_at = now() - interval '900 days'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    for (status, days) in [("open", 900), ("pending", 900), ("resolved", 900), ("spam", 900), ("closed", 364)] {
        close(&pool, status, days).await?;
        assert_eq!(due_sent_files(&app, ago(365)?).await?, Due::default(), "{status} depuis {days} jours");
        assert_eq!(purge_sent_files(&app, ago(365)?, ago(0)?).await?, 0, "{status} depuis {days} jours");
    }
    close(&pool, "closed", 366).await?;
    sqlx::raw_sql("UPDATE outbox SET sent_at = NULL, dead_at = now()").execute(&pool).await?;
    assert_eq!(due_sent_files(&app, ago(365)?).await?, Due::default(), "envoi pas confirmé");
    assert_eq!(purge_sent_files(&app, ago(365)?, ago(0)?).await?, 0, "envoi pas confirmé");
    sqlx::raw_sql("UPDATE outbox SET sent_at = now(), dead_at = NULL").execute(&pool).await?;

    // Une autre ligne sur la même réponse, jamais partie, ne retient pas le fichier : seul l'envoi au contact compte.
    sqlx::raw_sql(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, dead_at)
           SELECT 'webhook', 'webhook:f1', '{}', message_id, now() FROM outbox WHERE idempotency_key = 'send_email:f1'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(due_sent_files(&app, ago(365)?).await?, Due { items: 1, bytes: 10 });
    assert_eq!(purge_sent_files(&app, ago(365)?, ago(0)?).await?, 1);
    assert_eq!(texts(&pool, QUEUED).await?, ["f1"]);
    assert_eq!(purge_sent_files(&app, ago(365)?, ago(0)?).await?, 0, "une seule fois");
    assert_eq!(due_sent_files(&app, ago(365)?).await?, Due::default());

    let cap = can_open_attachment(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let mut conn = app.acquire().await?;
    let page = store::attachments::for_messages(&mut conn, &cap, &[REPLY.to_owned()], ago(0)?).await?;
    let shown: Vec<_> = page.files.iter().map(|f| (f.name.as_str(), f.size, f.shown)).collect();
    assert_eq!(shown, [("nadia-facture.pdf", 10, Shown::Expired)]);
    Ok(())
}

async fn cleaned(pool: &PgPool, sha: u8) -> TestResult<bool> {
    let mut deleted = false;
    erasure::clean_blob(pool, RawSha256::from_bytes([sha; 32]), async |_| {
        deleted = true;
        Ok::<_, RepoError>(())
    })
    .await?;
    Ok(deleted)
}

/// Un même contenu sert ailleurs : il reste, et part avec son dernier usage. Ici le brut de Karim (`04`) est aussi une
/// pièce jointe reçue et un fichier envoyé.
#[tokio::test]
async fn ac_p2_t8b_shared_content_leaves_with_its_last_use() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    close(&pool, "closed", 366).await?;
    sqlx::raw_sql(
        "UPDATE reply_files SET blob_sha256 = decode(repeat('04', 32), 'hex');
         UPDATE attachments SET blob_sha256 = decode(repeat('04', 32), 'hex') WHERE filename = 'karim-commun.pdf'",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    purge_sent_files(&app, ago(365)?, ago(0)?).await?;
    assert!(!cleaned(&app, 4).await?, "brut et pièce jointe encore gardés");
    purge_raws(&app, ago(90)?, ago(0)?, &mut RawCursor::default()).await?;
    assert!(!cleaned(&app, 4).await?, "pièce jointe encore gardée");
    // Dernier usage : la pièce reçue expire ; ni le brut purgé ni le fichier envoyé purgé ne retiennent le contenu.
    let after = ago(-91)?;
    let mut removed = 0;
    for file in store::attachments::due(&app, after, 10).await? {
        let karim = file.sha == RawSha256::from_bytes([4; 32]);
        store::attachments::purge_rendered_one(&app, &file, after, async || Ok::<_, RepoError>(())).await?;
        store::attachments::purge_one(&app, &file, after, async || {
            removed += usize::from(karim);
            Ok::<_, RepoError>(())
        })
        .await?;
    }
    assert_eq!(removed, 1);
    Ok(())
}

/// Même règle pour une copie d'image et pour un contenu à vérifier (`reply_file_cleanups`) : un brut purgé, un fichier
/// envoyé purgé, ne retiennent plus rien ; gardés, ils retiennent.
#[tokio::test]
async fn ac_p2_t8b_purged_uses_no_longer_hold_other_contents() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    close(&pool, "closed", 366).await?;
    sqlx::raw_sql(
        "UPDATE attachments SET rendered_sha256 = decode(repeat('01', 32), 'hex') WHERE filename = 'nadia-photo.png';
         INSERT INTO reply_file_cleanups (blob_sha256, not_before) VALUES (decode(repeat('04', 32), 'hex'), '-infinity'),
           (decode(repeat('f1', 32), 'hex'), '-infinity')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let check = async |keep: bool| -> TestResult {
        for cleanup in store::reply_files::due_cleanups(&app, ago(0)?).await? {
            let mut deleted = false;
            let kept = store::reply_files::clean_one(&app, &cleanup, async |_| {
                deleted = true;
                // En échec : la vérification reste due pour l'étape suivante.
                if keep { Ok(()) } else { Err(RepoError::Corrupt) }
            })
            .await;
            assert_eq!((deleted, kept.is_ok()), (!keep, keep), "contenu {:?}", cleanup.sha);
        }
        Ok(())
    };
    check(true).await?;
    sqlx::raw_sql(
        "INSERT INTO reply_file_cleanups (blob_sha256, not_before) VALUES (decode(repeat('04', 32), 'hex'), '-infinity'),
           (decode(repeat('f1', 32), 'hex'), '-infinity')",
    )
    .execute(&pool)
    .await?;
    purge_raws(&app, ago(90)?, ago(0)?, &mut RawCursor::default()).await?;
    purge_sent_files(&app, ago(365)?, ago(0)?).await?;
    check(false).await?;
    let mut removed = 0;
    for file in store::attachments::due(&app, ago(-91)?, 10).await?.iter().filter(|f| f.rendered.is_some()) {
        store::attachments::purge_rendered_one(&app, file, ago(-91)?, async || {
            removed += 1;
            Ok::<_, RepoError>(())
        })
        .await?;
    }
    assert_eq!(removed, 1, "la copie identique au brut purgé part");
    Ok(())
}

/// Un contenu gardé pour un seul usage ne part par aucun des quatre chemins qui suppriment : pièce reçue échue, copie
/// échue, fichier de réponse retiré, effacement. Un correspondant peut renvoyer la copie reconstruite qu'il a reçue : la
/// copie de l'un est alors la pièce de l'autre.
#[tokio::test]
async fn ac_p2_t8b_content_in_use_survives_every_purge() -> TestResult {
    let uses = [
        ("pièce reçue", "UPDATE attachments SET blob_sha256 = X WHERE filename = 'karim-commun.pdf'", 0),
        ("copie", "UPDATE attachments SET rendered_sha256 = X WHERE filename = 'karim-commun.pdf'", 0),
        ("fichier envoyé", "UPDATE reply_files SET blob_sha256 = X", 0),
        ("brut", "UPDATE inbound_emails SET raw_sha256 = X WHERE uid = 2", 0),
        ("aucun", "SELECT 1", 3),
    ];
    // La pièce échue porte le contenu `07` elle-même, ou par sa copie.
    for (due, own, copy) in [("pièce échue", "X", "NULL"), ("copie échue", "sha256('autre')", "X")] {
        for (usage, change, removals) in uses {
            let (pool, _db) = testkit::db::fresh().await?;
            seed(&pool).await?;
            let sql = format!(
                "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at, rendered_sha256)
                   VALUES ('0190a8f0-0000-7000-8000-0000000002e1', {own}, 'vieille.png', 'image/png', 10, 'clean', 'epoch', {copy});
                 INSERT INTO reply_file_cleanups (blob_sha256, not_before) VALUES (X, '-infinity'); {change}"
            );
            let sql = sql.replace('X', "decode(repeat('07', 32), 'hex')");
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
            let app = app_pool(&pool).await?;
            let mut removed = 0;
            let old = store::attachments::due(&app, ago(0)?, 10).await?;
            let [old] = old.as_slice() else { return Err("une seule pièce échue".into()) };
            let remove = async || {
                removed += 1;
                Ok::<_, RepoError>(())
            };
            if old.rendered.is_some() {
                store::attachments::purge_rendered_one(&app, old, ago(0)?, remove).await?;
            } else {
                store::attachments::purge_one(&app, old, ago(0)?, remove).await?;
            }
            assert_eq!(removed, i32::from(removals > 0), "{due}, contenu gardé par : {usage}");
            let checks = store::reply_files::due_cleanups(&app, ago(0)?).await?;
            store::reply_files::clean_one(&app, checks.first().ok_or("vérification absente")?, async |_| {
                removed += 1;
                Ok::<_, RepoError>(())
            })
            .await?;
            removed += i32::from(cleaned(&app, 7).await?);
            assert_eq!(removed, removals, "fichier retiré ou effacement ({due}), contenu gardé par : {usage}");
        }
    }
    Ok(())
}

/// Le brut d'un message absent du registre de réception (0095, `raw_in_use`) sert encore : un fichier joint au même
/// contenu ne l'emporte pas en partant. Inscrit au registre puis purgé, il ne retient plus rien.
#[tokio::test]
async fn ac_p2_t8b_raw_outside_the_register_still_holds_its_content() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    sqlx::raw_sql(
        "UPDATE messages SET raw_blob_sha256 = decode(repeat('0c', 32), 'hex') WHERE body_text = 'karim-texte';
         INSERT INTO reply_file_cleanups (blob_sha256, not_before) VALUES (decode(repeat('0c', 32), 'hex'), '-infinity')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let removed = async || -> TestResult<Vec<bool>> {
        let mut seen = Vec::new();
        for cleanup in store::reply_files::due_cleanups(&app, ago(0)?).await? {
            let mut deleted = false;
            store::reply_files::clean_one(&app, &cleanup, async |_| {
                deleted = true;
                Ok::<_, RepoError>(())
            })
            .await?;
            seen.push(deleted);
        }
        Ok(seen)
    };
    assert_eq!(removed().await?, [false], "seul le message connaît ce brut");
    assert!(!cleaned(&app, 0x0c).await?, "l'effacement d'une autre personne non plus");
    // Le message d'une personne effacée ne retient rien.
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(
        "SET LOCAL session_replication_role = replica;
         UPDATE contacts SET erased_at = now(), display_name = NULL, notes = NULL, mosque_ref = NULL, unverified_email = NULL
          WHERE id IN (SELECT author_contact_id FROM messages WHERE body_text = 'karim-texte')",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    assert!(cleaned(&app, 0x0c).await?, "message d'une personne effacée");
    let mut tx = pool.begin().await?;
    sqlx::raw_sql("SET LOCAL session_replication_role = replica; UPDATE contacts SET erased_at = NULL")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    sqlx::raw_sql(
        "UPDATE inbound_emails SET raw_sha256 = decode(repeat('0c', 32), 'hex') WHERE uid = 8;
         INSERT INTO inbound_purges (inbound_id, reason) SELECT id, 'retention' FROM inbound_emails WHERE uid = 8;
         INSERT INTO reply_file_cleanups (blob_sha256, not_before) VALUES (decode(repeat('0c', 32), 'hex'), '-infinity')",
    )
    .execute(&pool)
    .await?;
    assert_eq!(removed().await?, [true]);
    Ok(())
}

/// Un brut purgé pour rétention, puis son contact effacé : l'effacement aboutit, l'empreinte reste au registre (l'email
/// est encore reconnu si la boîte est relue) et le brut n'est pas marqué deux fois.
#[tokio::test]
async fn ac_p2_t8b_contact_erased_after_retention() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    close(&pool, "closed", 366).await?;
    sqlx::raw_sql(
        "INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES ('0190a8f0-0000-7000-8000-000000000106', 'duplicate')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    purge_raws(&app, ago(90)?, ago(0)?, &mut RawCursor::default()).await?;
    purge_sent_files(&app, ago(365)?, ago(0)?).await?;
    assert_eq!(erase_nadia(&pool, &app).await??, Erased::Now(Links::default()));
    let nadia = texts(
        &pool,
        "SELECT concat_ws('|', p.reason, left(encode(i.raw_sha256, 'hex'), 2)) FROM inbound_purges p
           JOIN inbound_emails i ON i.id = p.inbound_id WHERE right(i.id::text, 3) IN ('101', '102') ORDER BY 1",
    )
    .await?;
    assert_eq!(nadia, ["erasure|02", "retention|01"]);
    assert_eq!(texts(&pool, ERASED).await?, ["01", "02"], "les deux empreintes sont connues de l'effacement");
    assert_eq!(texts(&pool, QUEUED).await?, ["01", "02", "04", "06", "07", "08", "a1", "a2", "a3", "f1"]);
    // Effacé avant 0095 : la migration reprend l'empreinte (son `INSERT … SELECT`, rejoué ici). Karim n'y est pas.
    sqlx::raw_sql("DELETE FROM erased_raws").execute(&pool).await?;
    let migration = include_str!("../migrations/0095_retention.sql");
    let start = migration.find("INSERT INTO public.erased_raws (raw_sha256)\n  SELECT i.").ok_or("reprise absente")?;
    let backfill: &'static str = migration[start..].split_inclusive(';').next().ok_or("reprise")?;
    sqlx::raw_sql(backfill).execute(&pool).await?;
    assert_eq!(texts(&pool, ERASED).await?, ["01"]);
    Ok(())
}

const ERASED: &str = "SELECT left(encode(raw_sha256, 'hex'), 2) FROM erased_raws ORDER BY 1";

/// L'administrateur efface Nadia, sous `app_rw`.
async fn erase_nadia(pool: &PgPool, app: &PgPool) -> TestResult<Result<Erased, ErasureError>> {
    let now = ago(0)?;
    reauthenticate_admin(pool, now.as_unix_micros()).await?;
    let cap = can_erase_person(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let (session, token) =
        (SessionHash::of_token(&ADMIN_SESSION), ReauthTokenHash::of(&ERASE_TOKEN, ReauthPurpose::ErasePerson));
    let reauth = Some(ErasureReauth { session: &session, token: &token, apart: &[], merged: &[] });
    let mut conn = app.acquire().await?;
    Ok(erasure::erase(&mut conn, &cap, reauth, ContactId::parse(NADIA)?, now).await)
}

/// Attend qu'une requête de cette base soit bloquée par une autre.
async fn wait_for_a_waiter(pool: &PgPool) -> TestResult {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting > 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Err("aucune requête en attente".into())
}

/// Deux écrivains marquent le même brut au même instant (rétention d'abord, pas encore validée) : l'effacement attend,
/// puis aboutit, et l'empreinte lui est connue. De même pour le balayage de la tâche `effacement`.
#[tokio::test]
async fn ac_p2_t8b_erasure_and_retention_mark_the_same_raw() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_pool(&pool).await?;
    let mark = "INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'retention')";
    let mut other = pool.begin().await?;
    sqlx::query(mark).bind("0190a8f0-0000-7000-8000-000000000101").execute(&mut *other).await?;
    let (erased, freed) = tokio::join!(erase_nadia(&pool, &app), async {
        wait_for_a_waiter(&pool).await?;
        other.commit().await?;
        TestResult::Ok(())
    });
    freed?;
    assert_eq!(erased??, Erased::Now(Links::default()));
    assert_eq!(texts(&pool, PURGED).await?, ["101|retention", "102|erasure"]);
    assert_eq!(texts(&pool, ERASED).await?, ["01", "02"]);

    // Une empreinte inscrite après l'email (liste rejouée) : le balayage la trouve pendant que la rétention la marque.
    sqlx::raw_sql("INSERT INTO erased_raws (raw_sha256) VALUES (decode(repeat('04', 32), 'hex'))")
        .execute(&pool)
        .await?;
    let mut other = pool.begin().await?;
    sqlx::query(mark).bind("0190a8f0-0000-7000-8000-000000000104").execute(&mut *other).await?;
    let now = ago(0)?;
    let (swept, freed) = tokio::join!(erasure::sweep_raws(&app, now), async {
        wait_for_a_waiter(&pool).await?;
        other.commit().await?;
        TestResult::Ok(())
    });
    freed?;
    swept?;
    assert!(texts(&pool, QUEUED).await?.contains(&"04".to_owned()), "son fichier part quand même");
    Ok(())
}

/// Un même contenu arrive pendant qu'une purge le regarde : l'arrivée tient le verrou de son empreinte, sa ligne n'est pas
/// encore validée. Chacun des quatre chemins qui suppriment attend, voit la ligne, et laisse le fichier.
#[tokio::test]
async fn ac_p2_t8b_purge_waits_for_a_file_being_received() -> TestResult {
    for path in ["pièce échue", "copie échue", "fichier retiré", "effacement"] {
        let (pool, _db) = testkit::db::fresh().await?;
        seed(&pool).await?;
        sqlx::raw_sql(
            "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at, rendered_sha256)
               SELECT '0190a8f0-0000-7000-8000-0000000002e1', b, 'vieille.png', 'image/png', 10, 'clean', 'epoch', r
                 FROM (VALUES (decode(repeat('07', 32), 'hex'), NULL), (sha256('autre'), decode(repeat('08', 32), 'hex'))) AS due (b, r);
             INSERT INTO reply_file_cleanups (blob_sha256, not_before) VALUES (decode(repeat('09', 32), 'hex'), '-infinity')",
        )
        .execute(&pool)
        .await?;
        let app = app_pool(&pool).await?;
        let now = ago(0)?;
        let mut arriving = pool.begin().await?;
        for n in ["07", "08", "09", "0a"] {
            sqlx::query(
                "SELECT pg_advisory_xact_lock(('x' || encode(substr(decode(repeat($1, 32), 'hex'), 1, 8), 'hex'))::bit(64)::bigint)",
            )
            .bind(n)
            .execute(&mut *arriving)
            .await?;
            sqlx::query(
                "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at)
                   VALUES ('0190a8f0-0000-7000-8000-0000000002e4', decode(repeat($1, 32), 'hex'), 'neuve.png', 'image/png', 10,
                           'clean', now() + interval '90 days')",
            )
            .bind(n)
            .execute(&mut *arriving)
            .await?;
        }
        let mut removed = false;
        let purge = async {
            let mut remove = async || {
                removed = true;
                Ok::<_, RepoError>(())
            };
            let due = store::attachments::due(&app, now, 10).await?;
            let copied = path == "copie échue";
            let old = due.iter().find(|file| file.rendered.is_some() == copied).ok_or("pièce échue absente")?;
            match path {
                "pièce échue" => store::attachments::purge_one(&app, old, now, remove).await?,
                "copie échue" => store::attachments::purge_rendered_one(&app, old, now, remove).await?,
                "fichier retiré" => {
                    let checks = store::reply_files::due_cleanups(&app, now).await?;
                    let check = checks.first().ok_or("vérification absente")?;
                    store::reply_files::clean_one(&app, check, async |_| remove().await).await?;
                }
                _ => erasure::clean_blob(&app, RawSha256::from_bytes([10; 32]), async |_| remove().await).await?,
            }
            TestResult::Ok(())
        };
        let (purged, arrived) = tokio::join!(purge, async {
            wait_for_a_waiter(&pool).await?;
            arriving.commit().await?;
            TestResult::Ok(())
        });
        purged?;
        assert!(!removed, "{path} : contenu supprimé sous une pièce qui arrive");
        arrived?;
    }
    Ok(())
}

/// Joue `sql` sous `app_rw` dans une transaction annulée, après `setup` joué par le superutilisateur : `now()` y est le
/// même, les bornes se vérifient à la microseconde.
async fn denied_after(pool: &PgPool, setup: &'static str, sql: &'static str) -> TestResult<bool> {
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(setup).execute(&mut *tx).await?;
    sqlx::raw_sql("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
    match common::sqlstate(sqlx::query(sql).execute(&mut *tx).await)?.as_deref() {
        None => Ok(false),
        Some(INSUFFICIENT_PRIVILEGE) => Ok(true),
        Some(other) => Err(format!("refus inattendu : {other}").into()),
    }
}

/// Bornes des gardes de la base, à la microseconde, en heures écoulées comme elles : 44 jours depuis la réception, 89
/// depuis la clôture ; et la réponse partie (`sent_at`), que l'envoi soit en file, annulé ou au résultat inconnu.
#[tokio::test]
async fn ac_p2_t8b_database_guards_hold_at_their_exact_bounds() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let raw =
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000101', 'retention')";
    let file = "UPDATE reply_files SET purged_at = now()";
    for (setup, sql, denied) in [
        ("UPDATE inbound_emails SET received_at = now() - interval '1056 hours'", raw, true),
        ("UPDATE inbound_emails SET received_at = now() - interval '1056 hours 1 microsecond'", raw, false),
        ("UPDATE conversations SET status = 'closed', status_since = now() - interval '2136 hours'", file, true),
        (
            "UPDATE conversations SET status = 'closed', status_since = now() - interval '2136 hours 1 microsecond'",
            file,
            false,
        ),
        (
            "UPDATE conversations SET status = 'closed', status_since = now() - interval '900 days';
             UPDATE outbox SET sent_at = NULL",
            file,
            true,
        ),
        (
            "UPDATE conversations SET status = 'closed', status_since = now() - interval '900 days';
             UPDATE outbox SET sent_at = NULL, cancelled_at = now()",
            file,
            true,
        ),
        (
            "UPDATE conversations SET status = 'closed', status_since = now() - interval '900 days';
             UPDATE outbox SET sent_at = NULL, dead_at = now()",
            file,
            true,
        ),
    ] {
        assert_eq!(denied_after(&pool, setup, sql).await?, denied, "{setup}");
    }
    Ok(())
}

/// La file de traitement (0093) et la rétention. Un email encore en file n'est ni compté, ni marqué, ni marquable, même
/// s'il a une issue ; un rejeu pas encore validé gagne contre une purge partie avant lui ; et le contrôle quotidien ne
/// remet jamais en file un brut purgé, même si son issue a disparu.
#[tokio::test]
async fn ac_p2_t8b_retention_spares_the_processing_queue() -> TestResult {
    const QUEUE: &str = "SELECT right(inbound_id::text, 3) FROM inbound_queue ORDER BY 1";
    let (pool, _db) = testkit::db::fresh().await?;
    aged(&pool).await?;
    let app = app_pool(&pool).await?;
    let before = texts(&pool, QUEUE).await?;
    assert!(before.contains(&"106".to_owned()), "{before:?}");
    // Le doublon 107 est resté en file (décalage) : il attend, le lot passe quand même.
    let stuck = "INSERT INTO inbound_queue SELECT id, mailbox_id, received_at FROM inbound_emails WHERE uid = 7";
    sqlx::query(stuck).execute(&pool).await?;
    let due = due_raws(&app, ago(90)?).await?.items;
    let mark = "INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'retention')";
    let denied = sqlx::query(mark).bind("0190a8f0-0000-7000-8000-000000000107").execute(&app).await;
    assert_eq!(common::sqlstate(denied)?.as_deref(), Some(INSUFFICIENT_PRIVILEGE));

    // Rejeu à la main de la sonde 108, ligne du registre verrouillée d'abord (OPERATIONS §3) : la purge attend, puis cède.
    let mut replay = pool.begin().await?;
    sqlx::query("SELECT 1 FROM inbound_emails WHERE uid = 8 FOR UPDATE").execute(&mut *replay).await?;
    let probe = "0190a8f0-0000-7000-8000-000000000108";
    sqlx::query("DELETE FROM inbound_outcomes WHERE inbound_id = $1::uuid").bind(probe).execute(&mut *replay).await?;
    let racing = tokio::spawn({
        let app = app.clone();
        async move { sqlx::query(mark).bind(probe).execute(&app).await }
    });
    wait_for_a_waiter(&pool).await?;
    replay.commit().await?;
    assert_eq!(common::sqlstate(racing.await?)?.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    assert!(texts(&pool, QUEUE).await?.contains(&"108".to_owned()), "le rejeu demandé n'est pas perdu");

    let purged = purge_raws(&app, ago(90)?, ago(0)?, &mut RawCursor::default()).await?;
    assert_eq!(i64::try_from(purged)?, due - 1, "l'essai comptait 108, remis en file depuis");
    let marked = texts(&pool, PURGED).await?;
    assert!(!marked.iter().any(|m| ["106", "107", "108"].iter().any(|id| m.starts_with(id))), "{marked:?}");

    // Issue d'un brut purgé supprimée : ni le rejeu ni le contrôle quotidien ne le remettent en file.
    let queue = texts(&pool, QUEUE).await?;
    sqlx::query("DELETE FROM inbound_outcomes WHERE inbound_id IN (SELECT inbound_id FROM inbound_purges)")
        .execute(&pool)
        .await?;
    assert_eq!(store::ingest::requeue_lost(&app, ago(0)?, 100).await?, 0, "aucune alerte");
    assert_eq!(texts(&pool, QUEUE).await?, queue);
    Ok(())
}
