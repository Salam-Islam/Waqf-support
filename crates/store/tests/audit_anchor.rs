//! P2-T18 : l'empreinte de tête du journal d'audit, relevée pour partir hors du serveur, et le contrôle des empreintes
//! déjà parties. Le journal ne se lit qu'en `app_ro` ; le relevé des envois s'écrit en `app_rw`, sans retouche possible.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::audit_anchor::{self, Head};

type R<T> = Result<T, Box<dyn std::error::Error>>;

async fn role(pool: &PgPool, role: &str) -> R<PgPool> {
    let options = pool.connect_options().as_ref().clone().options([("role", role)]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

async fn append(rw: &PgPool, action: &'static str) -> R<i64> {
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static(action)?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    let mut tx = rw.begin().await?;
    let seq = store::audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(seq)
}

fn at(seconds: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_764_583_200_000_000 + seconds * 1_000_000)?)
}

/// La tête est la dernière ligne du journal (numéro et empreinte), absente tant que le journal est vide.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t18_head_is_the_last_audit_line(pool: PgPool) -> R<()> {
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    assert_eq!(audit_anchor::head(&ro).await?, None);
    append(&rw, "agent.login").await?;
    let last = append(&rw, "audit.exported").await?;
    let hash: Vec<u8> =
        sqlx::query_scalar("SELECT hash FROM audit.audit_log WHERE seq = $1").bind(last).fetch_one(&pool).await?;
    let head = audit_anchor::head(&ro).await?.ok_or("tête attendue")?;
    assert_eq!((head.seq, head.hash.as_slice()), (last, hash.as_slice()));
    assert!(audit_anchor::head(&rw).await.is_err(), "l'application ne lit pas le journal avec son rôle d'écriture");
    Ok(())
}

/// Le relevé garde chaque empreinte partie et l'heure du dernier envoi ; tant que le journal porte encore ces lignes à
/// l'identique, rien ne manque. Une empreinte partie que le journal ne porte plus (ligne disparue ou réécrite) est comptée.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t18_sent_anchors_are_checked_against_the_log(pool: PgPool) -> R<()> {
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    assert_eq!(audit_anchor::last_sent(&rw, at(0)?).await?, None);
    assert_eq!(audit_anchor::missing(&ro).await?, 0);
    append(&rw, "agent.login").await?;
    let first = audit_anchor::head(&ro).await?.ok_or("tête attendue")?;
    audit_anchor::record(&rw, &first, at(0)?).await?;
    append(&rw, "agent.logout").await?;
    let second = audit_anchor::head(&ro).await?.ok_or("tête attendue")?;
    audit_anchor::record(&rw, &second, at(86_400)?).await?;
    assert_eq!(audit_anchor::last_sent(&rw, at(86_400)?).await?, Some(at(86_400)?));
    assert_eq!(audit_anchor::missing(&ro).await?, 0);
    // Une empreinte partie qui ne correspond à aucune ligne : même numéro, autre empreinte ; puis numéro inconnu.
    audit_anchor::record(&rw, &Head { seq: second.seq, hash: [7; 32] }, at(90_000)?).await?;
    assert_eq!(audit_anchor::missing(&ro).await?, 1);
    audit_anchor::record(&rw, &Head { seq: second.seq + 50, hash: second.hash }, at(90_001)?).await?;
    assert_eq!(audit_anchor::missing(&ro).await?, 2);
    // Une ligne datée après « maintenant » ne compte pas comme le dernier envoi : elle retarderait les suivants.
    assert_eq!(audit_anchor::last_sent(&rw, at(86_399)?).await?, Some(at(0)?));
    assert_eq!(audit_anchor::last_sent(&rw, at(-1)?).await?, None);
    Ok(())
}

/// Le contrôle ne relit que les empreintes les plus récentes (`AUDIT_ANCHORS_CHECKED`) : une ligne fausse finit par
/// sortir de la fenêtre au lieu de sonner pour toujours.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t18_only_the_latest_anchors_are_checked(pool: PgPool) -> R<()> {
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    append(&rw, "agent.login").await?;
    let head = audit_anchor::head(&ro).await?.ok_or("tête attendue")?;
    audit_anchor::record(&rw, &Head { seq: head.seq, hash: [7; 32] }, at(0)?).await?;
    let checked = i64::from(domain::limits::AUDIT_ANCHORS_CHECKED);
    for n in 1..checked {
        audit_anchor::record(&rw, &head, at(n)?).await?;
    }
    assert_eq!(audit_anchor::missing(&ro).await?, 1, "la ligne fausse est encore dans la fenêtre");
    audit_anchor::record(&rw, &head, at(checked)?).await?;
    assert_eq!(audit_anchor::missing(&ro).await?, 0, "sortie de la fenêtre");
    Ok(())
}

/// La base refuse une empreinte datée de plus d'un jour après son horloge : elle ferait croire à un envoi récent.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t18_anchor_dated_in_the_future_is_refused(pool: PgPool) -> R<()> {
    let rw = role(&pool, "app_rw").await?;
    let now_us: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM now()) * 1000000)::bigint").fetch_one(&pool).await?;
    let day = 86_400_000_000_i64;
    let head = Head { seq: 1, hash: [1; 32] };
    audit_anchor::record(&rw, &head, Timestamp::from_unix_micros(now_us + day / 2)?).await?;
    assert!(audit_anchor::record(&rw, &head, Timestamp::from_unix_micros(now_us + 2 * day)?).await.is_err());
    Ok(())
}

/// Le relevé ne se retouche pas : l'application ajoute, elle ne modifie ni ne supprime ; les rapports le lisent.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t18_app_cannot_rewrite_sent_anchors(pool: PgPool) -> R<()> {
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    audit_anchor::record(&rw, &Head { seq: 1, hash: [1; 32] }, at(0)?).await?;
    for statement in [
        "UPDATE audit_anchors SET hash = decode(repeat('02', 32), 'hex')",
        "UPDATE audit_anchors SET seq = 2",
        "UPDATE audit_anchors SET sent_at = now()",
        "DELETE FROM audit_anchors",
        "TRUNCATE audit_anchors",
    ] {
        assert!(sqlx::query(statement).execute(&rw).await.is_err(), "{statement}");
    }
    assert!(
        sqlx::query("INSERT INTO audit_anchors (seq, hash, sent_at) VALUES (1, '\\x00', now())")
            .execute(&rw)
            .await
            .is_err()
    );
    assert!(
        sqlx::query(
            "INSERT INTO audit_anchors (seq, hash, sent_at) VALUES (0, decode(repeat('02', 32), 'hex'), now())"
        )
        .execute(&rw)
        .await
        .is_err()
    );
    assert!(
        sqlx::query(
            "INSERT INTO audit_anchors (seq, hash, sent_at) VALUES (1, decode(repeat('02', 32), 'hex'), now())"
        )
        .execute(&ro)
        .await
        .is_err()
    );
    let read: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_anchors").fetch_one(&ro).await?;
    assert_eq!(read, 1);
    Ok(())
}
