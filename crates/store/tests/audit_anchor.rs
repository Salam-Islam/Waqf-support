//! P2-T18 : l'empreinte de tête du journal d'audit, relevée pour partir hors du serveur, et le contrôle des empreintes
//! déjà parties. Le journal ne se lit qu'en `app_ro` ; le relevé des envois s'écrit en `app_rw`, sans retouche possible.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::audit_anchor::{self, Head, Verification};
use store::conversation::RepoError;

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
#[tokio::test]
async fn ac_p2_t18_head_is_the_last_audit_line() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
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
#[tokio::test]
async fn ac_p2_t18_sent_anchors_are_checked_against_the_log() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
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

/// La fin du journal retirée ne casse pas la chaîne : seules les empreintes déjà parties le disent, au relevé comme à la
/// vérification d'un email reçu, même quand le journal a repris depuis.
#[tokio::test]
async fn ac_p2_t18_removed_tail_is_noticed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    append(&rw, "agent.login").await?;
    let last = append(&rw, "agent.logout").await?;
    let sent = audit_anchor::head(&ro).await?.ok_or("tête attendue")?;
    audit_anchor::record(&rw, &sent, at(0)?).await?;
    assert_eq!(audit_anchor::missing(&ro).await?, 0);
    sqlx::query("ALTER TABLE audit.audit_log DISABLE TRIGGER no_update_delete").execute(&pool).await?;
    sqlx::query("DELETE FROM audit.audit_log WHERE seq = $1").bind(last).execute(&pool).await?;
    append(&rw, "agent.login").await?;
    let broken: Option<i64> = sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(&ro).await?;
    assert_eq!(broken, None, "la chaîne seule n'en sait rien");
    assert_eq!(audit_anchor::missing(&ro).await?, 1);
    assert_eq!(audit_anchor::verify(&ro, &sent).await?, Verification::LineDiffers);
    Ok(())
}

/// Le contrôle ne relit que les empreintes les plus récentes (`AUDIT_ANCHORS_CHECKED`) : une ligne fausse finit par
/// sortir de la fenêtre au lieu de sonner pour toujours.
#[tokio::test]
async fn ac_p2_t18_only_the_latest_anchors_are_checked() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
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
#[tokio::test]
async fn ac_p2_t18_anchor_dated_in_the_future_is_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let rw = role(&pool, "app_rw").await?;
    let now_us: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM now()) * 1000000)::bigint").fetch_one(&pool).await?;
    let day = 86_400_000_000_i64;
    let head = Head { seq: 1, hash: [1; 32] };
    audit_anchor::record(&rw, &head, Timestamp::from_unix_micros(now_us + day / 2)?).await?;
    let refused = audit_anchor::record(&rw, &head, Timestamp::from_unix_micros(now_us + 2 * day)?).await;
    assert!(matches!(&refused, Err(RepoError::Database { sqlstate: Some(c) }) if c == CHECK_VIOLATION), "{refused:?}");
    Ok(())
}

/// Le relevé ne se retouche pas : l'application ajoute, elle ne modifie ni ne supprime ; les rapports le lisent.
#[tokio::test]
async fn ac_p2_t18_app_cannot_rewrite_sent_anchors() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    audit_anchor::record(&rw, &Head { seq: 1, hash: [1; 32] }, at(0)?).await?;
    for statement in [
        "UPDATE audit_anchors SET hash = decode(repeat('02', 32), 'hex')",
        "UPDATE audit_anchors SET seq = 2",
        "UPDATE audit_anchors SET sent_at = now()",
        "DELETE FROM audit_anchors",
        "TRUNCATE audit_anchors",
    ] {
        let refused = as_role(&mut *pool.acquire().await?, "app_rw", statement).await?;
        assert_eq!(refused.as_deref(), Some(INSUFFICIENT_PRIVILEGE), "{statement}");
    }
    for (role, insert, code) in [
        ("app_rw", "INSERT INTO audit_anchors (seq, hash, sent_at) VALUES (1, '\\x00', now())", CHECK_VIOLATION),
        ("app_rw", "INSERT INTO audit_anchors (seq, hash, sent_at) VALUES (0, sha256('a'), now())", CHECK_VIOLATION),
        (
            "app_ro",
            "INSERT INTO audit_anchors (seq, hash, sent_at) VALUES (1, sha256('a'), now())",
            INSUFFICIENT_PRIVILEGE,
        ),
    ] {
        assert_eq!(as_role(&mut *pool.acquire().await?, role, insert).await?.as_deref(), Some(code), "{role} {insert}");
    }
    let read: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_anchors").fetch_one(&ro).await?;
    assert_eq!(read, 1);
    Ok(())
}

/// Vérification d'un email reçu : le numéro et l'empreinte qu'il porte se relisent, et la base dit si le journal en
/// service porte encore cette ligne à l'identique. Une saisie mal formée est refusée, jamais devinée.
#[tokio::test]
async fn ac_p2_t18_received_anchor_is_checked_against_the_log() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    append(&rw, "agent.login").await?;
    let head = audit_anchor::head(&ro).await?.ok_or("tête attendue")?;
    let hex: String = sqlx::query_scalar("SELECT encode(hash, 'hex') FROM audit.audit_log WHERE seq = $1")
        .bind(head.seq)
        .fetch_one(&pool)
        .await?;
    let typed = Head::parse(&head.seq.to_string(), &hex).ok_or("saisie valide attendue")?;
    assert_eq!(typed, head);
    assert_eq!(Head::parse(&head.seq.to_string(), &hex.to_uppercase()), Some(head.clone()), "majuscules admises");
    assert!(audit_anchor::holds(&ro, &typed).await?);
    assert!(!audit_anchor::holds(&ro, &Head { seq: head.seq, hash: [3; 32] }).await?, "empreinte différente");
    assert!(!audit_anchor::holds(&ro, &Head { seq: head.seq + 1, hash: head.hash }).await?, "ligne absente");
    for (seq, hash) in [("0", hex.as_str()), ("-4", hex.as_str()), ("x", hex.as_str()), ("1", "abcd"), ("1", "zz")] {
        assert_eq!(Head::parse(seq, hash), None, "{seq} {hash}");
    }
    let (short, long) = (hex.get(2..).unwrap_or_default(), format!("{hex}00"));
    assert_eq!((Head::parse("1", short), Head::parse("1", &long)), (None, None));
    Ok(())
}

/// La vérification d'un email reçu ne se contente pas de l'empreinte gardée : la base recalcule la chaîne. Un contenu
/// modifié sous une empreinte laissée en place est vu, s'il est à cette ligne ou avant ; après elle, l'email n'en dit rien.
#[tokio::test]
async fn ac_p2_t18_verification_recomputes_the_chain() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let first = append(&rw, "agent.login").await?;
    append(&rw, "agent.logout").await?;
    let second = audit_anchor::head(&ro).await?.ok_or("tête attendue")?;
    let third = append(&rw, "audit.exported").await?;
    assert_eq!(audit_anchor::verify(&ro, &second).await?, Verification::Conforms);
    assert_eq!(audit_anchor::verify(&ro, &Head { seq: second.seq, hash: [3; 32] }).await?, Verification::LineDiffers);
    // Un superutilisateur coupe le garde-fou et réécrit un contenu sans toucher aux empreintes.
    sqlx::query("ALTER TABLE audit.audit_log DISABLE TRIGGER no_update_delete").execute(&pool).await?;
    let rewrite = "UPDATE audit.audit_log SET action = 'agent.invited' WHERE seq = $1";
    sqlx::query(rewrite).bind(third).execute(&pool).await?;
    assert_eq!(audit_anchor::verify(&ro, &second).await?, Verification::Conforms, "retouche après la ligne vérifiée");
    sqlx::query(rewrite).bind(second.seq).execute(&pool).await?;
    assert_eq!(audit_anchor::verify(&ro, &second).await?, Verification::ChainBrokenAt(second.seq));
    sqlx::query(rewrite).bind(first).execute(&pool).await?;
    assert_eq!(audit_anchor::verify(&ro, &second).await?, Verification::ChainBrokenAt(first));
    Ok(())
}
