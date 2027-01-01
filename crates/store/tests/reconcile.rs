//! P2-T10b : rapprochement de chaque boîte avec le registre des emails reçus (`store::reconcile`), sous le rôle de
//! l'application. Données synthétiques, domaines `example.*`.

use domain::MailboxId;
use domain::mailbox::{ImapUid, MailFolder, UidValidity};
use domain::ports::RawSha256;
use domain::reconcile::{Listing, PendingMark};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::inbound::{self, Outcome, Recorded};
use store::reconcile::{self, Found, Latest, RegistryGaps};

type R<T> = Result<T, Box<dyn std::error::Error>>;
/// Une ligne de `reconcile_gaps` : sorte, dossier, UIDVALIDITY, UID, ligne du registre.
type GapRow = (String, Option<String>, Option<i64>, Option<i64>, Option<String>);

const T0: i64 = 1_800_000_000;

fn at(seconds: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros((T0 + seconds) * 1_000_000)?)
}

fn uid(value: u32) -> R<ImapUid> {
    Ok(ImapUid::new(value).ok_or("UID nul")?)
}

fn validity(value: u32) -> R<UidValidity> {
    Ok(UidValidity::new(value).ok_or("UIDVALIDITY nulle")?)
}

/// Repère d'emails pas encore relevés de la réception (UIDVALIDITY 7) : plus grand UID, arrivée du plus ancien.
fn mark(last_uid: u32, arrived: i64) -> R<PendingMark> {
    Ok(PendingMark { uid_validity: validity(7)?, last_uid: uid(last_uid)?, since: at(arrived)? })
}

async fn app_pool(pool: &PgPool) -> R<PgPool> {
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    Ok(sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

/// Une boîte activée, créée une heure avant T0 (l'identifiant uuidv7 porte cette date : jamais « en retard » sans le
/// vouloir), relevée jusqu'à l'UID `last_uid` de sa réception (UIDVALIDITY 7).
async fn mailbox(pool: &PgPool, name: &str, last_uid: i64) -> R<MailboxId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, uid_validity, last_uid)
         VALUES (uuidv7(to_timestamp($3::bigint - 3600) - now()), $1 || '@example.org', 'example.org', 'imap', 993, 'smtp', 465,
                 'mailbox-' || $1, 7, $2) RETURNING id::text",
    )
    .bind(name)
    .bind(last_uid)
    .bind(T0)
    .fetch_one(pool)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

/// Une ligne du registre (réception, UIDVALIDITY 7), reçue `ago` secondes avant T0 ; rend son identifiant.
async fn inbound(pool: &PgPool, mailbox: MailboxId, uid: i64, status: &str, ago: i64) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, raw_sha256, size_bytes, received_at)
         VALUES ($1::uuid, 'inbox', 7, $2, $3, CASE WHEN $3 = 'rejected' THEN 'too_large' END,
                 CASE WHEN $3 = 'stored' THEN sha256(convert_to($1::text || $2::text, 'UTF8')) END, 2048,
                 to_timestamp($4::bigint - $5::bigint))
         RETURNING id::text",
    )
    .bind(mailbox.to_string())
    .bind(uid)
    .bind(status)
    .bind(T0)
    .bind(ago)
    .fetch_one(pool)
    .await?)
}

async fn outcome(pool: &PgPool, inbound: &str, outcome: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason) VALUES ($1::uuid, $2, CASE WHEN $2 = 'refused' THEN 'unparsable' END)",
    )
    .bind(inbound)
    .bind(outcome)
    .execute(pool)
    .await?;
    Ok(())
}

fn listing(emails: &[(u32, Option<&str>)]) -> R<Listing> {
    Ok(Listing {
        uid_validity: validity(7)?,
        last_uid: None,
        emails: emails.iter().map(|(u, id)| Ok((uid(*u)?, id.map(str::to_owned), None))).collect::<R<Vec<_>>>()?,
    })
}

/// Un email de la boîte que la relève a dépassé sans l'inscrire est un écart ; l'email inscrit n'en est pas un, celui
/// qui n'est pas encore relevé non plus (compté à part).
#[tokio::test]
async fn ac_p2_t10_missing_message_is_reported() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 2).await?;
    inbound(&pool, mailbox, 1, "stored", 600).await?;
    let app = app_pool(&pool).await?;
    let listed = listing(&[(1, Some("a@example.net")), (2, Some("b@example.net")), (3, None)])?;
    let compared = reconcile::compare_folder(&app, mailbox, MailFolder::Inbox, &listed).await?;
    assert_eq!((compared.missing, compared.pending), (vec![uid(2)?], 1));
    Ok(())
}

/// Les UID se répètent d'un dossier, d'une numérotation et d'une boîte à l'autre : un email inscrit sous le même UID ailleurs
/// (ligne du registre ou copie connue) ne cache pas l'email perdu ici.
#[tokio::test]
async fn ac_p2_t10_same_uid_elsewhere_does_not_hide_a_missing_message() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let support = mailbox(&pool, "support", 2).await?;
    let other = mailbox_other(&pool).await?;
    let app = app_pool(&pool).await?;
    for (elsewhere, folder, numbering) in [(support, "junk", 7), (support, "inbox", 6), (other, "inbox", 7)] {
        for table in [
            "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
             VALUES ($1::uuid, $2, $3, 2, 'stored', sha256(convert_to($1 || $2 || $3::bigint::text, 'UTF8')), 2048)",
            "INSERT INTO inbound_copies (mailbox_id, folder, uid_validity, uid, inbound_id)
             SELECT $1::uuid, $2, $3::bigint, 2, id FROM inbound_emails ORDER BY id DESC LIMIT 1",
        ] {
            sqlx::query(table)
                .bind(elsewhere.to_string())
                .bind(folder)
                .bind(i64::from(numbering))
                .execute(&pool)
                .await?;
        }
    }
    let listed = listing(&[(2, Some("perdu@example.net"))])?;
    let compared = reconcile::compare_folder(&app, support, MailFolder::Inbox, &listed).await?;
    assert_eq!(compared.missing, vec![uid(2)?]);
    Ok(())
}

/// Une copie déplacée d'un dossier à l'autre (brut identique, donc sans ligne sous son UID) n'est pas un écart : son
/// `Message-ID` est celui d'un email déjà reçu.
#[tokio::test]
async fn ac_p2_t10_known_message_id_is_not_missing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 2).await?;
    sqlx::raw_sql(
        "INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   (SELECT id FROM mailboxes WHERE address = 'support@example.org'), 'email', 'Horaires', 'open', now());
         INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'inbound', '0190a8f0-0000-7000-8000-0000000000d1', 'Salam');
         INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, from_address, auth_results, category)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', 'moved@example.net', sha256('k'), sha256('r'), 'nadia@example.net', '{}', 'human');",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let listed = listing(&[(2, Some("moved@example.net"))])?;
    let compared = reconcile::compare_folder(&app, mailbox, MailFolder::Inbox, &listed).await?;
    assert_eq!((compared.missing, compared.pending), (vec![], 0));
    Ok(())
}

/// Côté registre, sur les dernières 24 h : stocké sans issue depuis plus d'une heure (pas moins), rejeté à la relève,
/// refusé ou en échec au traitement. Un email traité, ou plus vieux que la période, n'est pas un écart.
#[tokio::test]
async fn ac_p2_t10_registry_gaps_are_unprocessed_or_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 10).await?;
    let stuck = inbound(&pool, mailbox, 1, "stored", 7_200).await?;
    inbound(&pool, mailbox, 2, "stored", 600).await?;
    let rejected = inbound(&pool, mailbox, 3, "rejected", 600).await?;
    let refused = inbound(&pool, mailbox, 4, "stored", 600).await?;
    outcome(&pool, &refused, "refused").await?;
    let failed = inbound(&pool, mailbox, 5, "stored", 600).await?;
    outcome(&pool, &failed, "failed").await?;
    let ingested = inbound(&pool, mailbox, 6, "stored", 7_200).await?;
    outcome(&pool, &ingested, "duplicate").await?;
    inbound(&pool, mailbox, 7, "stored", 90_000).await?;
    let app = app_pool(&pool).await?;
    let gaps = reconcile::registry_gaps(&app, mailbox, at(-86_400)?, at(0)?).await?;
    assert_eq!(gaps.unprocessed, (1, vec![stuck]));
    let mut expected = vec![rejected, refused, failed];
    expected.sort();
    let mut got = gaps.refused.1.clone();
    got.sort();
    assert_eq!((gaps.refused.0, got), (3, expected));
    Ok(())
}

/// Un email effacé puis relu de la boîte est purgé dès son enregistrement, sans issue à venir : ni lui ni un email en
/// échec purgé ensuite n'est un écart, sinon `/tasksz` répondrait 503 pour une personne effacée. Un autre compte encore.
#[tokio::test]
async fn ac_p2_t8b_erased_raw_is_no_registry_gap() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 10).await?;
    let stuck = inbound(&pool, mailbox, 1, "stored", 7_200).await?;
    let reread = inbound(&pool, mailbox, 2, "stored", 7_200).await?;
    let failed = inbound(&pool, mailbox, 3, "stored", 7_200).await?;
    outcome(&pool, &failed, "failed").await?;
    for purged in [&reread, &failed] {
        sqlx::query("INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'erasure')")
            .bind(purged)
            .execute(&pool)
            .await?;
    }
    let app = app_pool(&pool).await?;
    let gaps = reconcile::registry_gaps(&app, mailbox, at(-86_400)?, at(0)?).await?;
    assert_eq!((gaps.unprocessed, gaps.refused), ((1, vec![stuck]), (0, vec![])));
    Ok(())
}

/// Le rapport et ses écarts ne portent que des nombres, des UID et des identifiants internes : ni adresse, ni sujet, ni
/// `Message-ID` (les colonnes des deux tables sont celles-ci et rien d'autre).
#[tokio::test]
async fn ac_p2_t10_report_carries_no_address_or_subject() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 2).await?;
    let stuck = inbound(&pool, mailbox, 1, "stored", 7_200).await?;
    let app = app_pool(&pool).await?;
    let mut found = Found { listed: 3, pending: 1, ..Found::default() };
    found.missing.push((MailFolder::Junk, validity(9)?, uid(4)?));
    found.registry.unprocessed = (1, vec![stuck.clone()]);
    reconcile::record(&app, mailbox, at(0)?, &Ok(found)).await?;
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text FROM information_schema.columns
         WHERE table_name IN ('reconcile_reports', 'reconcile_gaps') ORDER BY table_name, ordinal_position",
    )
    .fetch_all(&pool)
    .await?;
    let names: Vec<String> = columns.iter().map(|(t, c)| format!("{t}.{c}")).collect();
    assert_eq!(
        names,
        [
            "reconcile_gaps.id",
            "reconcile_gaps.report_id",
            "reconcile_gaps.kind",
            "reconcile_gaps.folder",
            "reconcile_gaps.uid_validity",
            "reconcile_gaps.uid",
            "reconcile_gaps.inbound_id",
            "reconcile_reports.id",
            "reconcile_reports.mailbox_id",
            "reconcile_reports.ran_at",
            "reconcile_reports.outcome",
            "reconcile_reports.failure",
            "reconcile_reports.listed",
            "reconcile_reports.pending",
            "reconcile_reports.missing",
            "reconcile_reports.unprocessed",
            "reconcile_reports.refused",
            "reconcile_reports.covered_from",
            "reconcile_reports.partial",
            "reconcile_reports.open_since",
        ]
    );
    let report: (String, i32, i32, i32, i32, i32) =
        sqlx::query_as("SELECT outcome, listed, pending, missing, unprocessed, refused FROM reconcile_reports")
            .fetch_one(&pool)
            .await?;
    assert_eq!(report, ("done".into(), 3, 1, 1, 1, 0));
    let gaps: Vec<GapRow> =
        sqlx::query_as("SELECT kind, folder, uid_validity, uid, inbound_id::text FROM reconcile_gaps ORDER BY kind")
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        gaps,
        [
            ("missing".into(), Some("junk".into()), Some(9), Some(4), None),
            ("unprocessed".into(), None, None, None, Some(stuck)),
        ]
    );
    Ok(())
}

/// Un rapport impossible est inscrit avec son code, sans nombres ; il compte comme une panne au verdict. Le dernier
/// rapport de chaque boîte décide : un rapport propre efface l'écart de la veille.
#[tokio::test]
async fn ac_p2_t10_latest_report_of_each_mailbox_decides() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let b = mailbox(&pool, "b", 2).await?;
    let app = app_pool(&pool).await?;
    let mut gap = Found::default();
    gap.missing.push((MailFolder::Inbox, validity(7)?, uid(2)?));
    reconcile::record(&app, a, at(0)?, &Ok(gap)).await?;
    reconcile::record(&app, b, at(0)?, &Err("unavailable")).await?;
    assert_eq!(
        reconcile::latest(&app, at(1)?).await?,
        Latest { with_gaps: 1, failed: 1, partial: 0, waiting: 0, overdue: 0 }
    );
    reconcile::record(&app, a, at(86_400)?, &Ok(Found::default())).await?;
    reconcile::record(&app, b, at(86_400)?, &Ok(Found::default())).await?;
    assert_eq!(reconcile::latest(&app, at(86_401)?).await?, Latest::default());
    let failure: Option<String> =
        sqlx::query_scalar("SELECT failure FROM reconcile_reports WHERE outcome = 'failed'").fetch_one(&pool).await?;
    assert_eq!(failure.as_deref(), Some("unavailable"));
    Ok(())
}

/// Un rapport par boîte et par période : une boîte déjà rapprochée depuis moins de 24 h n'est pas due ; un rapport
/// impossible ne compte pas (retenté au passage suivant) ; une boîte désactivée n'est jamais due.
#[tokio::test]
async fn ac_p2_t10_report_due_once_per_period() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let b = mailbox(&pool, "b", 2).await?;
    let off = mailbox(&pool, "off", 2).await?;
    sqlx::query("UPDATE mailboxes SET enabled = false WHERE id = $1::uuid")
        .bind(off.to_string())
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    reconcile::record(&app, a, at(0)?, &Ok(Found::default())).await?;
    reconcile::record(&app, b, at(0)?, &Err("auth_failed")).await?;
    assert_eq!(reconcile::due(&app, at(3_600)?).await?, [b]);
    let mut both = reconcile::due(&app, at(86_400)?).await?;
    both.sort_by_key(ToString::to_string);
    let mut expected = vec![a, b];
    expected.sort_by_key(ToString::to_string);
    assert_eq!(both, expected);
    Ok(())
}

/// Les rapports de plus de 90 jours sont supprimés avec leurs écarts ; les autres restent. Le rôle de l'application ne
/// modifie jamais un rapport.
#[tokio::test]
async fn ac_p2_t10_old_reports_are_purged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    let mut gap = Found::default();
    gap.missing.push((MailFolder::Inbox, validity(7)?, uid(2)?));
    reconcile::record(&app, a, at(0)?, &Ok(gap)).await?;
    reconcile::record(&app, a, at(86_400)?, &Ok(Found::default())).await?;
    assert_eq!(reconcile::purge(&app, at(90 * 86_400)?).await?, 0);
    assert_eq!(reconcile::purge(&app, at(90 * 86_400 + 1)?).await?, 1);
    let left: (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM reconcile_reports), (SELECT count(*) FROM reconcile_gaps)")
            .fetch_one(&pool)
            .await?;
    assert_eq!(left, (1, 0));
    let update = sqlx::query("UPDATE reconcile_reports SET missing = 0").execute(&app).await;
    assert!(update.is_err(), "app_rw ne modifie pas un rapport : {update:?}");
    Ok(())
}

/// Le nombre d'écarts d'un rapport additionne les trois sortes : absents de la boîte, non traités, refusés (les nombres
/// exacts, pas seulement les identifiants gardés).
#[test]
fn ac_p2_t10_found_counts_every_kind_of_gap() -> R<()> {
    assert_eq!(Found::default().gaps(), 0);
    let found = Found {
        listed: 9,
        pending: 4,
        missing: vec![(MailFolder::Inbox, validity(7)?, uid(2)?)],
        registry: RegistryGaps { unprocessed: (3, Vec::new()), refused: (5, vec!["x".into()]) },
        ..Found::default()
    };
    assert_eq!(found.gaps(), 9);
    Ok(())
}

/// Relève d'un brut sous un UID, comme le job de réception (une transaction, curseur compris).
async fn relève(app: &PgPool, mailbox: MailboxId, folder: MailFolder, v: u32, u: u32, seed: u8) -> R<()> {
    let mut tx = app.begin().await?;
    let record = Recorded { uid: uid(u)?, size: 2048, outcome: Outcome::Stored(RawSha256::from_bytes([seed; 32])) };
    inbound::record_batch(&mut tx, mailbox, folder, validity(v)?, &[record]).await?;
    tx.commit().await?;
    Ok(())
}

/// Une sonde du canari n'a pas d'email reçu (`email_meta`) : après une renumérotation du dossier, la relève la revoit
/// sous un nouvel UID, l'ignore (brut connu) et l'inscrit comme copie ; le rapprochement ne la prend pas pour un écart.
#[tokio::test]
async fn ac_p2_t10_renumbered_canary_probe_is_not_missing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 0).await?;
    sqlx::query("UPDATE mailboxes SET uid_validity = NULL, last_uid = NULL").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    relève(&app, mailbox, MailFolder::Inbox, 7, 1, 1).await?;
    sqlx::query("INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'canary' FROM inbound_emails")
        .execute(&pool)
        .await?;
    relève(&app, mailbox, MailFolder::Inbox, 8, 1, 1).await?;
    let listed = Listing {
        uid_validity: validity(8)?,
        last_uid: None,
        emails: vec![(uid(1)?, Some("probe@example.org".into()), None)],
    };
    let compared = reconcile::compare_folder(&app, mailbox, MailFolder::Inbox, &listed).await?;
    assert_eq!((compared.missing, compared.pending), (vec![], 0));
    Ok(())
}

/// Un email sans `Message-ID` copié dans les indésirables (brut identique) n'est pas un écart non plus.
#[tokio::test]
async fn ac_p2_t10_copy_without_message_id_is_not_missing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 0).await?;
    sqlx::query("UPDATE mailboxes SET uid_validity = NULL, last_uid = NULL").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    relève(&app, mailbox, MailFolder::Inbox, 7, 1, 2).await?;
    relève(&app, mailbox, MailFolder::Junk, 3, 5, 2).await?;
    let listed = Listing { uid_validity: validity(3)?, last_uid: None, emails: vec![(uid(5)?, None, None)] };
    let compared = reconcile::compare_folder(&app, mailbox, MailFolder::Junk, &listed).await?;
    assert_eq!((compared.missing, compared.pending), (vec![], 0));
    Ok(())
}

/// Un `Message-ID` reçu par une autre boîte ne couvre pas un email perdu de celle-ci.
#[tokio::test]
async fn ac_p2_t10_message_id_of_another_mailbox_does_not_count() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 2).await?;
    mailbox_other(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   (SELECT id FROM mailboxes WHERE address = 'other@example.org'), 'email', 'Horaires', 'open', now());
         INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'inbound', '0190a8f0-0000-7000-8000-0000000000d1', 'Salam');
         INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, from_address, auth_results, category)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', 'shared@example.net', sha256('k'), sha256('r'), 'nadia@example.net', '{}', 'human');",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let listed = listing(&[(2, Some("shared@example.net"))])?;
    let compared = reconcile::compare_folder(&app, mailbox, MailFolder::Inbox, &listed).await?;
    assert_eq!(compared.missing, vec![uid(2)?]);
    Ok(())
}

async fn mailbox_other(pool: &PgPool) -> R<MailboxId> {
    mailbox(pool, "other", 0).await
}

/// Début de la période d'un rapport : le dernier rapport abouti ; à défaut, le premier rapport (une boîte en panne
/// depuis le début) ; aucun pour une boîte jamais rapprochée.
#[tokio::test]
async fn ac_p2_t10_report_starts_from_the_last_done_report() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(reconcile::start(&app, a).await?, None);
    reconcile::record(&app, a, at(0)?, &Err("unavailable")).await?;
    reconcile::record(&app, a, at(3_600)?, &Err("unavailable")).await?;
    assert_eq!(reconcile::start(&app, a).await?, Some(at(0)?));
    reconcile::record(&app, a, at(7_200)?, &Ok(Found::default())).await?;
    reconcile::record(&app, a, at(90_000)?, &Err("unavailable")).await?;
    assert_eq!(reconcile::start(&app, a).await?, Some(at(7_200)?));
    Ok(())
}

/// Deux passages concurrents (deux instances) : le second rapport abouti d'une même période n'est pas inscrit.
#[tokio::test]
async fn ac_p2_t10_second_report_of_a_period_is_dropped() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    assert!(reconcile::record(&app, a, at(0)?, &Ok(Found::default())).await?);
    assert!(!reconcile::record(&app, a, at(60)?, &Ok(Found::default())).await?);
    assert!(!reconcile::record(&app, a, at(60)?, &Err("unavailable")).await?);
    assert!(reconcile::record(&app, a, at(86_400)?, &Ok(Found::default())).await?);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM reconcile_reports").fetch_one(&pool).await?;
    assert_eq!(count, 2);
    Ok(())
}

/// Le rapport garde le début de sa période et dit s'il est partiel ; le dernier rapport partiel compte au verdict.
#[tokio::test]
async fn ac_p2_t10_partial_report_is_recorded_and_counted() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    let found = Found { covered_from: at(-259_200)?, partial: true, ..Found::default() };
    reconcile::record(&app, a, at(0)?, &Ok(found)).await?;
    let row: (i64, bool) =
        sqlx::query_as("SELECT extract(epoch FROM covered_from)::bigint, partial FROM reconcile_reports")
            .fetch_one(&pool)
            .await?;
    assert_eq!(row, (T0 - 259_200, true));
    assert_eq!(
        reconcile::latest(&app, at(1)?).await?,
        Latest { with_gaps: 0, failed: 0, partial: 1, waiting: 0, overdue: 0 }
    );
    Ok(())
}

/// Le même brut livré à deux boîtes : la relève de la seconde l'ignore (empreinte unique), mais ce n'est pas une copie
/// connue de cette boîte-là ; le rapprochement de la seconde le dit absent.
#[tokio::test]
async fn ac_p2_t10_copy_from_another_mailbox_does_not_count() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 0).await?;
    let b = mailbox(&pool, "b", 0).await?;
    sqlx::query("UPDATE mailboxes SET uid_validity = NULL, last_uid = NULL").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    relève(&app, a, MailFolder::Inbox, 7, 1, 3).await?;
    relève(&app, b, MailFolder::Inbox, 9, 4, 3).await?;
    let listed = Listing { uid_validity: validity(9)?, last_uid: None, emails: vec![(uid(4)?, None, None)] };
    let compared = reconcile::compare_folder(&app, b, MailFolder::Inbox, &listed).await?;
    assert_eq!(compared.missing, vec![uid(4)?]);
    Ok(())
}

/// Un email pas encore relevé au dernier rapport retient le début du suivant à son arrivée.
#[tokio::test]
async fn ac_p2_t10_start_waits_for_the_oldest_pending() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    let found = Found { covered_from: at(-86_400)?, open_since: Some(at(-18_000)?), ..Found::default() };
    reconcile::record(&app, a, at(0)?, &Ok(found)).await?;
    assert_eq!(reconcile::start(&app, a).await?, Some(at(-18_000)?));
    Ok(())
}

/// Le rapport plus récent d'une autre instance (horloge en avance) est vu : le second rapport n'est pas inscrit.
#[tokio::test]
async fn ac_p2_t10_newer_report_of_another_instance_is_seen() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    assert!(reconcile::record(&app, a, at(60)?, &Ok(Found::default())).await?);
    assert!(!reconcile::record(&app, a, at(0)?, &Ok(Found::default())).await?);
    Ok(())
}

/// Les boîtes dues viennent dans l'ordre : sans rapport abouti d'abord (la moins tentée en tête), puis le rapport
/// abouti le plus ancien ; une boîte toujours en panne ne passe pas toujours devant.
#[tokio::test]
async fn ac_p2_t10_due_starts_with_the_oldest_report() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let b = mailbox(&pool, "b", 2).await?;
    let c = mailbox(&pool, "c", 2).await?;
    let d = mailbox(&pool, "d", 2).await?;
    let app = app_pool(&pool).await?;
    reconcile::record(&app, a, at(0)?, &Err("unavailable")).await?;
    reconcile::record(&app, c, at(-90_000)?, &Ok(Found::default())).await?;
    reconcile::record(&app, d, at(-100_000)?, &Ok(Found::default())).await?;
    assert_eq!(reconcile::due(&app, at(3_600)?).await?, [b, a, d, c]);
    Ok(())
}

/// Une boîte activée sans rapport abouti depuis plus de 26 h est en retard, qu'elle ait des rapports impossibles ou
/// aucun ; une boîte créée depuis moins longtemps ne l'est pas encore.
#[tokio::test]
async fn ac_p2_t10_mailbox_without_recent_report_is_overdue() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let created = |name: &str| {
        sqlx::query_scalar::<_, String>(
            "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
             VALUES (uuidv7(to_timestamp($2::bigint) - now()), $1 || '@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-' || $1)
             RETURNING id::text",
        )
        .bind(name.to_owned())
    };
    let old = MailboxId::parse(&created("old").bind(T0 - 200_000).fetch_one(&pool).await?)?;
    created("never").bind(T0 - 200_000).fetch_one(&pool).await?;
    created("new").bind(T0 - 3_600).fetch_one(&pool).await?;
    let recent = MailboxId::parse(&created("recent").bind(T0 - 200_000).fetch_one(&pool).await?)?;
    created("off").bind(T0 - 200_000).fetch_one(&pool).await?;
    sqlx::query("UPDATE mailboxes SET enabled = false WHERE address = 'off@example.org'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    reconcile::record(&app, old, at(-100_000)?, &Ok(Found::default())).await?;
    reconcile::record(&app, old, at(-3_600)?, &Err("unavailable")).await?;
    // Un rapport abouti récent éteint l'alerte ; une boîte désactivée ne compte pas.
    reconcile::record(&app, recent, at(-3_600)?, &Ok(Found::default())).await?;
    assert_eq!(reconcile::latest(&app, at(0)?).await?.overdue, 2);
    Ok(())
}

/// Un email pas encore relevé au rapport précédent l'est toujours : alerte (la relève est bloquée, ou le dossier a été
/// renuméroté). Un email arrivé après le rapport précédent ne compte pas.
#[tokio::test]
async fn ac_p2_t10_pending_left_from_last_report_is_an_alert() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let b = mailbox(&pool, "b", 2).await?;
    let app = app_pool(&pool).await?;
    for mailbox in [a, b] {
        reconcile::record(&app, mailbox, at(0)?, &Ok(Found::default())).await?;
    }
    let stuck =
        Found { open_since: Some(at(-60)?), marks: vec![(MailFolder::Inbox, mark(3, -60)?)], ..Found::default() };
    reconcile::record(&app, a, at(86_400)?, &Ok(stuck)).await?;
    let fresh =
        Found { open_since: Some(at(86_000)?), marks: vec![(MailFolder::Inbox, mark(3, 86_000)?)], ..Found::default() };
    reconcile::record(&app, b, at(86_400)?, &Ok(fresh)).await?;
    assert_eq!(reconcile::latest(&app, at(86_401)?).await?.waiting, 1);
    // Un rapport propre (plus rien en attente) éteint l'alerte.
    reconcile::record(&app, a, at(172_800)?, &Ok(Found::default())).await?;
    assert_eq!(reconcile::latest(&app, at(172_801)?).await?.waiting, 0);
    Ok(())
}

/// La date d'arrivée d'un email pas encore relevé est la sienne (lue par son UID), pas celle d'un autre email listé.
#[tokio::test]
async fn ac_p2_t10_pending_arrival_is_read_by_uid() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 2).await?;
    let app = app_pool(&pool).await?;
    let listed = Listing {
        uid_validity: validity(7)?,
        last_uid: None,
        emails: vec![(uid(1)?, None, Some(at(-600)?)), (uid(3)?, None, Some(at(-60)?))],
    };
    let compared = reconcile::compare_folder(&app, mailbox, MailFolder::Inbox, &listed).await?;
    assert_eq!((compared.pending, compared.mark.map(|mark| mark.since)), (1, Some(at(-60)?)));
    Ok(())
}

/// Le repère du dernier rapport abouti est rendu tant que la relève ne l'a pas dépassé (même UIDVALIDITY, dernier UID
/// au moins le sien), puis plus ; seul celui du dernier rapport abouti compte.
#[tokio::test]
async fn ac_p2_t10_held_mark_lasts_until_the_releve_passes_it() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    let marks = vec![(MailFolder::Inbox, mark(3, -60)?), (MailFolder::Junk, mark(5, -30)?)];
    reconcile::record(&app, a, at(0)?, &Ok(Found { marks: marks.clone(), ..Found::default() })).await?;
    reconcile::record(&app, a, at(3_600)?, &Err("unavailable")).await?;
    assert_eq!(reconcile::held(&app, a).await?, marks);
    sqlx::query("UPDATE mailboxes SET junk_uid_validity = 7, junk_last_uid = 5").execute(&pool).await?;
    assert_eq!(reconcile::held(&app, a).await?, [(MailFolder::Inbox, mark(3, -60)?)]);
    sqlx::query("UPDATE mailboxes SET uid_validity = 8, last_uid = 9").execute(&pool).await?;
    assert_eq!(reconcile::held(&app, a).await?, [(MailFolder::Inbox, mark(3, -60)?)]);
    sqlx::query("UPDATE mailboxes SET uid_validity = 7, last_uid = 3").execute(&pool).await?;
    assert_eq!(reconcile::held(&app, a).await?, []);
    sqlx::query("UPDATE mailboxes SET last_uid = 2").execute(&pool).await?;
    reconcile::record(&app, a, at(86_400)?, &Ok(Found::default())).await?;
    assert_eq!(reconcile::held(&app, a).await?, []);
    Ok(())
}

/// La purge d'un vieux rapport emporte son repère (cascade), sous le rôle de l'application.
#[tokio::test]
async fn ac_p2_t10_purge_takes_the_pending_mark() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    let found = Found { marks: vec![(MailFolder::Inbox, mark(3, -60)?)], ..Found::default() };
    reconcile::record(&app, a, at(0)?, &Ok(found)).await?;
    reconcile::record(&app, a, at(86_400)?, &Ok(Found::default())).await?;
    assert_eq!(reconcile::purge(&app, at(90 * 86_400 + 1)?).await?, 1);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM reconcile_pending").fetch_one(&pool).await?;
    assert_eq!(left, 0);
    Ok(())
}

/// Le repère lu par la comparaison est celui du même instantané que le curseur : une relève qui a dépassé l'email
/// entre-temps le fait tomber.
#[tokio::test]
async fn ac_p2_t10_compare_reads_the_mark_with_the_cursor() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    let found = Found { marks: vec![(MailFolder::Inbox, mark(3, -60)?)], ..Found::default() };
    reconcile::record(&app, a, at(0)?, &Ok(found)).await?;
    let listed = listing(&[])?;
    let compared = reconcile::compare_folder(&app, a, MailFolder::Inbox, &listed).await?;
    assert_eq!(compared.mark, Some(mark(3, -60)?));
    sqlx::query("UPDATE mailboxes SET last_uid = 3").execute(&pool).await?;
    let compared = reconcile::compare_folder(&app, a, MailFolder::Inbox, &listed).await?;
    assert_eq!(compared.mark, None);
    Ok(())
}

/// La relève a adopté la nouvelle numérotation et tout relevé avant le rapport : le repère rattaché tombe tout de
/// suite (lu avec le curseur), sans fausse alerte d'un jour.
#[tokio::test]
async fn ac_p2_t10_renumbered_mark_falls_when_the_releve_is_done() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let a = mailbox(&pool, "a", 2).await?;
    let app = app_pool(&pool).await?;
    let found = Found { marks: vec![(MailFolder::Inbox, mark(3, -60)?)], ..Found::default() };
    reconcile::record(&app, a, at(0)?, &Ok(found)).await?;
    let listed = Listing { uid_validity: validity(8)?, last_uid: Some(uid(400)?), emails: Vec::new() };
    sqlx::query("UPDATE mailboxes SET uid_validity = 8, last_uid = 20").execute(&pool).await?;
    let compared = reconcile::compare_folder(&app, a, MailFolder::Inbox, &listed).await?;
    assert_eq!(compared.mark.map(|mark| mark.last_uid), Some(uid(400)?));
    sqlx::query("UPDATE mailboxes SET last_uid = 400").execute(&pool).await?;
    let compared = reconcile::compare_folder(&app, a, MailFolder::Inbox, &listed).await?;
    assert_eq!(compared.mark, None);
    Ok(())
}
