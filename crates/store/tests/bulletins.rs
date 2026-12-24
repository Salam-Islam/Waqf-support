//! P4-T4a : bulletins d'incident en base (SPEC F-BULLETIN, AC-BULLETIN-1).

use domain::authz::{can_edit_help_center, can_publish_help_center};
use domain::bulletin::{BulletinError, BulletinState, BulletinText, ExpectedHours, Phase, Severity};
use domain::rights::{Extra, Extras};
use domain::{AgentId, Locale, Role, Timestamp, Version};
use sqlx::PgPool;
use store::articles::ArticlesError;
use store::bulletins::{self, BulletinsError, NewBulletin, Step};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PUBLISHER: &str = "0190a8f0-0000-7000-8000-00000000000b";

fn at(hours: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_798_000_000_000_000 + hours * 3_600_000_000)?)
}

#[sqlx::test]
async fn ac_p4_t4_expired_bulletin_hidden(pool: PgPool) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'p@example.org', 'A', 'agent')")
        .bind(PUBLISHER)
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_at)
         SELECT $1::uuid, g::agent_grant, now() FROM unnest(ARRAY['kb_edit', 'kb_publish']) AS g",
    )
    .bind(PUBLISHER)
    .execute(&pool)
    .await?;
    let extras = Extras::from_list(&[Extra::EditHelpCenter, Extra::PublishHelpCenter]);
    let who = testkit::active_principal_with(AgentId::parse(PUBLISHER)?, Role::Agent, extras)?;
    let (editor, publisher) = (can_edit_help_center(&who)?, can_publish_help_center(&who)?);
    let mut conn = pool.acquire().await?;
    let new = NewBulletin {
        severity: Severity::new(3)?,
        symptoms: vec!["écran".to_owned()],
        lasts: Some(ExpectedHours::new(2)?),
        texts: vec![(Locale::parse("fr")?, BulletinText::parse("Panne", "Nous cherchons.", "Redémarrer.")?)],
    };
    let empty = NewBulletin { texts: Vec::new(), ..new.clone() };
    let refused = bulletins::create(&mut conn, &editor, &empty, at(0)?).await;
    assert_eq!(refused, Err(BulletinsError::Refused(BulletinError::Text)));
    let id = bulletins::create(&mut conn, &editor, &new, at(0)?).await?;
    assert!(bulletins::served(&mut conn, at(0)?).await?.is_empty(), "un brouillon n'est pas servi");

    let publish = Step::Publish(Phase::Investigating);
    bulletins::step(&mut conn, &publisher, (id, Version::INITIAL), publish, at(1)?).await?;
    let served = bulletins::served(&mut conn, at(2)?).await?;
    assert_eq!(served.iter().map(|b| b.id).collect::<Vec<_>>(), [id]);
    assert_eq!(served.first().map(|b| b.texts.clone()), Some(new.texts.clone()));
    assert!(bulletins::served(&mut conn, at(3)?).await?.is_empty(), "échu");

    // La révision lue n'est plus la dernière : rien n'est écrasé.
    let stale = bulletins::step(&mut conn, &publisher, (id, Version::INITIAL), Step::Resolve, at(2)?).await;
    assert_eq!(stale, Err(BulletinsError::Articles(ArticlesError::Conflict)));
    let one = Version::new(1)?;
    bulletins::step(&mut conn, &publisher, (id, one), Step::Advance(Phase::Monitoring), at(2)?).await?;
    bulletins::step(&mut conn, &publisher, (id, Version::new(2)?), Step::Resolve, at(2)?).await?;
    assert!(bulletins::served(&mut conn, at(2)?).await?.is_empty());
    let listed = bulletins::list(&mut conn, at(2)?).await?;
    assert_eq!(listed.first().map(|b| b.state), Some(BulletinState::Resolved));

    // Droit retiré pendant que la page était ouverte.
    sqlx::query("DELETE FROM agent_grants WHERE agent_id = $1::uuid AND grant_name = 'kb_publish'")
        .bind(PUBLISHER)
        .execute(&pool)
        .await?;
    let denied = bulletins::step(&mut conn, &publisher, (id, Version::new(3)?), Step::Resolve, at(2)?).await;
    assert_eq!(denied, Err(BulletinsError::Articles(ArticlesError::Denied)));
    let audited: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action LIKE 'bulletin.%' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert_eq!(audited, ["bulletin.created", "bulletin.published", "bulletin.advanced", "bulletin.resolved"]);
    Ok(())
}
