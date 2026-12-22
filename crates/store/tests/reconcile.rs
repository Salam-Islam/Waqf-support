//! P2-T10b : rapprochement de chaque boîte avec le registre des emails reçus (`store::reconcile`), sous le rôle de
//! l'application. Données synthétiques, domaines `example.*`.

use domain::MailboxId;
use domain::mailbox::{ImapUid, MailFolder, UidValidity};
use domain::reconcile::Listing;
use domain::timestamp::Timestamp;
use sqlx::PgPool;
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

async fn app_pool(pool: &PgPool) -> R<PgPool> {
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    Ok(sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

/// Une boîte activée, relevée jusqu'à l'UID `last_uid` de sa réception (UIDVALIDITY 7).
async fn mailbox(pool: &PgPool, name: &str, last_uid: i64) -> R<MailboxId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, uid_validity, last_uid)
         VALUES ($1 || '@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-' || $1, 7, $2) RETURNING id::text",
    )
    .bind(name)
    .bind(last_uid)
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
        emails: emails.iter().map(|(u, id)| Ok((uid(*u)?, id.map(str::to_owned)))).collect::<R<Vec<_>>>()?,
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

/// Une copie déplacée d'un dossier à l'autre (brut identique, donc sans ligne sous son UID) n'est pas un écart : son
/// `Message-ID` est celui d'un email déjà reçu.
#[tokio::test]
async fn ac_p2_t10_known_message_id_is_not_missing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mailbox = mailbox(&pool, "support", 2).await?;
    sqlx::raw_sql(
        "INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO conversations (id, contact_id, channel, subject, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'Horaires', 'open', now());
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
    let gaps = reconcile::registry_gaps(&app, mailbox, at(0)?).await?;
    assert_eq!(gaps.unprocessed, (1, vec![stuck]));
    let mut expected = vec![rejected, refused, failed];
    expected.sort();
    let mut got = gaps.refused.1.clone();
    got.sort();
    assert_eq!((gaps.refused.0, got), (3, expected));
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
    assert_eq!(reconcile::latest(&app, at(1)?).await?, Latest { with_gaps: 1, failed: 1 });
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
    };
    assert_eq!(found.gaps(), 9);
    Ok(())
}
