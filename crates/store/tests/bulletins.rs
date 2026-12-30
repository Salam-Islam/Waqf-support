//! P4-T4a : bulletins d'incident en base (SPEC F-BULLETIN, AC-BULLETIN-1).

use domain::authz::{can_edit_help_center, can_publish_help_center};
use domain::bulletin::{BulletinError, BulletinState, BulletinText, ExpectedHours, Phase, Severity};
use domain::rights::{Extra, Extras};
use domain::{AgentId, Locale, Role, Timestamp, Version, limits};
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
    // Autant de langues que la borne, pas une de plus ; la liste rend chaque bulletin une fois, avec tous ses textes.
    let text = BulletinText::parse("T", "m", "")?;
    let codes: Vec<String> = ('a'..='z').flat_map(|a| ['a', 'b'].map(|b| format!("{a}{b}"))).collect();
    let mut texts = Vec::new();
    for code in codes.iter().take(limits::ARTICLE_LANGUAGES_MAX + 1) {
        texts.push((Locale::parse(code)?, text.clone()));
    }
    let over = NewBulletin { texts: texts.clone(), ..new.clone() };
    let refused = bulletins::create(&mut conn, &editor, &over, at(2)?).await;
    assert_eq!(refused, Err(BulletinsError::Refused(BulletinError::Text)));
    texts.truncate(limits::ARTICLE_LANGUAGES_MAX);
    bulletins::create(&mut conn, &editor, &NewBulletin { texts, ..new.clone() }, at(2)?).await?;
    let both = bulletins::list(&mut conn, at(2)?).await?;
    let counts: Vec<usize> = both.iter().map(|b| b.texts.len()).collect();
    assert_eq!(counts, [limits::ARTICLE_LANGUAGES_MAX, 1]);
    sqlx::query("DELETE FROM bulletin_texts WHERE locale <> 'fr'").execute(&pool).await?;
    sqlx::query("DELETE FROM bulletins WHERE published_at IS NULL").execute(&pool).await?;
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
    let once = ["bulletin.created", "bulletin.published", "bulletin.advanced", "bulletin.resolved", "bulletin.created"];
    assert_eq!(audited, once);
    Ok(())
}

/// Plus de bulletins en ligne que la liste n'en montre : le plus grave est servi, même le plus ancien.
#[sqlx::test]
async fn ac_p4_t4_gravest_is_served_beyond_the_list_limit(pool: PgPool) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'p@example.org', 'A', 'agent')")
        .bind(PUBLISHER)
        .execute(&pool)
        .await?;
    // Du plus ancien (grave) au plus récent ; un brouillon et un clos, plus graves encore, ne sont pas servis.
    sqlx::query(
        "WITH b AS (
           INSERT INTO bulletins (severity, status, published_at, resolved_at, created_by, created_at)
           SELECT CASE WHEN n IN (0, $2 + 1, $2 + 2) THEN 4 ELSE 1 END,
                  CASE WHEN n = $2 + 1 THEN 'resolved' ELSE 'investigating' END::bulletin_status,
                  CASE WHEN n <= $2 + 1 THEN to_timestamp(n) END, CASE WHEN n = $2 + 1 THEN to_timestamp(n) END,
                  $1::uuid, to_timestamp(n)
           FROM generate_series(0, $2 + 2) AS n RETURNING id, created_at)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message)
         SELECT id, 'fr', 'n' || extract(epoch FROM created_at)::bigint, 'm' FROM b",
    )
    .bind(PUBLISHER)
    .bind(limits::BULLETINS_LISTED_MAX)
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let served = bulletins::served(&mut conn, at(0)?).await?;
    assert_eq!(i64::try_from(served.len())?, limits::BULLETINS_LISTED_MAX);
    let titles: Vec<&str> = served.iter().filter_map(|b| b.texts.first()).map(|(_, t)| t.title.as_str()).collect();
    let newest = format!("n{}", limits::BULLETINS_LISTED_MAX);
    assert_eq!(
        titles.iter().take(2).copied().collect::<Vec<_>>(),
        ["n0", newest.as_str()],
        "gravité, puis le plus récent"
    );
    Ok(())
}

/// F-BULLETIN-2 : chaque geste public fait relire les écrans ouverts ; un geste refusé et un brouillon, non.
#[sqlx::test]
async fn ac_p4_t4_public_step_makes_open_screens_reread(pool: PgPool) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'p@example.org', 'A', 'admin')")
        .bind(PUBLISHER)
        .execute(&pool)
        .await?;
    let who = testkit::active_principal_with(AgentId::parse(PUBLISHER)?, Role::Admin, Extras::from_list(&[]))?;
    let (editor, publisher) = (can_edit_help_center(&who)?, can_publish_help_center(&who)?);
    let mut heard = sqlx::postgres::PgListener::connect_with(&pool).await?;
    heard.listen("conv_changed").await?;
    let mut conn = pool.acquire().await?;
    let new = NewBulletin {
        severity: Severity::new(1)?,
        symptoms: Vec::new(),
        lasts: None,
        texts: vec![(Locale::parse("fr")?, BulletinText::parse("Panne", "Nous cherchons.", "")?)],
    };
    let id = bulletins::create(&mut conn, &editor, &new, at(0)?).await?;
    let publish = Step::Publish(Phase::Investigating);
    bulletins::step(&mut conn, &publisher, (id, Version::INITIAL), publish, at(0)?).await?;
    let stale = bulletins::step(&mut conn, &publisher, (id, Version::INITIAL), Step::Resolve, at(0)?).await;
    assert!(stale.is_err());
    bulletins::step(&mut conn, &publisher, (id, Version::new(1)?), Step::Resolve, at(0)?).await?;
    // Une annonce témoin borne l'attente : tout ce qui précède est arrivé.
    sqlx::query("SELECT pg_notify('conv_changed', 'fin')").execute(&mut *conn).await?;
    let mut said = Vec::new();
    while said.last().map(String::as_str) != Some("fin") {
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), heard.recv()).await??;
        said.push(next.payload().to_owned());
    }
    assert_eq!(said, ["relire", "relire", "fin"]);
    Ok(())
}
