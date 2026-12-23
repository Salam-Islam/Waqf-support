//! P1-T11b : catalogue de tags et tags d'une conversation. Le schéma (0019) et le domaine posent les mêmes règles ; le
//! catalogue est géré avec la capacité `CanManageTags` (D6) et audité ; un tag archivé ne s'ajoute plus mais reste où il est.

use domain::authz::{CanAssign, can_assign};
use domain::conversation::DomainError;
use domain::decide::{Command, Decided, State, decide};
use domain::role::Role;
use domain::tag::{TagColor, TagLabels, TagSlug};
use domain::{AgentId, ConversationId, MessageId, TagId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{Change, PgRepo, RepoError};
use store::reply::untagged_since;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// SQLSTATE d'une requête refusée par la base, `None` si elle a réussi ; toute autre erreur remonte.
fn sqlstate(result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>) -> Result<Option<String>, sqlx::Error> {
    match result {
        Ok(_) => Ok(None),
        Err(sqlx::Error::Database(e)) => Ok(e.code().map(|c| c.into_owned())),
        Err(e) => Err(e),
    }
}

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

fn at(offset_s: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + offset_s * 1_000_000)?)
}

/// Un agent et une conversation ouverte, insérés par le superutilisateur.
async fn fixture(pool: &PgPool) -> TestResult<(ConversationId, AgentId)> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Agent', 'admin')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', now() FROM c RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok((ConversationId::parse(&id)?, AgentId::parse(AGENT)?))
}

/// Le pool tel que l'application le verra : chaque connexion agit en `app_rw`.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

fn handler(agent: AgentId) -> TestResult<CanAssign> {
    Ok(can_assign(&testkit::active_principal(agent, Role::Agent)?)?)
}

/// Un tag du catalogue, inséré par le superutilisateur (la gestion du catalogue arrive avec `store::tags`).
async fn new_tag(pool: &PgPool, slug: &str) -> TestResult<TagId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ($1, '{\"fr\":\"x\",\"ar\":\"x\",\"en\":\"x\"}'::jsonb, '#2e7d32')
         RETURNING id::text",
    )
    .bind(slug)
    .fetch_one(pool)
    .await?;
    Ok(TagId::parse(&id)?)
}

async fn set_archived(pool: &PgPool, tag: TagId, archived: bool) -> TestResult {
    sqlx::query("UPDATE tags SET archived_at = CASE WHEN $2 THEN now() END WHERE id = $1::uuid")
        .bind(tag.as_uuid().to_string())
        .bind(archived)
        .execute(pool)
        .await?;
    Ok(())
}

async fn decided(repo: &PgRepo, id: ConversationId, command: Command, now: Timestamp) -> TestResult<Decided> {
    let state = State::Opened(Box::new(repo.load(id).await?.ok_or("conversation absente")?));
    Ok(decide(&state, command, now)?)
}

async fn apply_command(repo: &PgRepo, id: ConversationId, command: Command, now: Timestamp) -> TestResult<()> {
    let decided = decided(repo, id, command, now).await?;
    repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await?;
    Ok(())
}

async fn count(pool: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Les règles du slug, de la couleur et des libellés sont les mêmes en SQL (`CHECK`) et en Rust (types du domaine).
#[tokio::test]
async fn ac_p1_t11_tag_schema_matches_domain() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let accepted = async |slug: &str, label_ar: &str, color: &str| -> TestResult<bool> {
        let label = serde_json::json!({ "fr": "x", "ar": label_ar, "en": "x" });
        let result = sqlx::query("INSERT INTO tags (slug, label, color) VALUES ($1, $2::jsonb, $3)")
            .bind(slug)
            .bind(label.to_string())
            .bind(color)
            .execute(&pool)
            .await;
        Ok(sqlstate(result)?.is_none())
    };
    let long = |c: char, len: usize| c.to_string().repeat(len);
    let slugs = ["a", "ab", "a-b", "a1", "-a", "a-", "A", "a_b", "", "é", "a b", &long('a', 40), &long('a', 41)];
    for slug in slugs {
        assert_eq!(accepted(slug, "x", "#aabbcc").await?, TagSlug::parse(slug).is_ok(), "slug {slug:?}");
    }
    let colors = ["#aabbcc", "#AABBCC", "#abc", "aabbcc", "#aabbcg", "#aabbccd", "", "#"];
    for (i, color) in colors.iter().enumerate() {
        let slug = format!("couleur{i}");
        assert_eq!(accepted(&slug, "x", color).await?, TagColor::parse(color).is_ok(), "couleur {color:?}");
    }
    let labels = ["", "x", "وسم", &long('é', 60), &long('é', 61), "a\nb", "a\tb", "a\u{7f}b", "a\u{85}b", "a\u{2028}b"];
    for (i, label) in labels.iter().enumerate() {
        let slug = format!("libelle{i}");
        assert_eq!(
            accepted(&slug, label, "#aabbcc").await?,
            TagLabels::parse("x", label, "x").is_ok(),
            "libellé {label:?}"
        );
    }
    // Les trois langues sont obligatoires, et aucune autre clé n'est admise.
    for (label, ok) in [
        (r#"{"fr":"x","ar":"x"}"#, false),
        (r#"{"fr":"x","ar":"x","en":"x","de":"x"}"#, false),
        (r#"["x"]"#, false),
        (r#"{"fr":"x","ar":"x","en":"x"}"#, true),
    ] {
        let result = sqlx::query("INSERT INTO tags (slug, label, color) VALUES ($1, $2::jsonb, '#aabbcc')")
            .bind(format!("langues-{ok}-{}", label.len()))
            .bind(label)
            .execute(&pool)
            .await;
        assert_eq!(sqlstate(result)?.is_none(), ok, "{label}");
    }
    Ok(())
}

/// Poser un tag écrit la ligne et l'événement ; le poser deux fois ne change rien ; le retirer efface la ligne et
/// journalise `Untagged` ; le retirer de nouveau ne change rien.
#[tokio::test]
async fn ac_p1_t11_untag_removes_row_and_logs_event() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let repo = PgRepo::new(app.clone());
    let tag = new_tag(&pool, "facturation").await?;

    apply_command(&repo, id, Command::Tag { cap: handler(agent)?, tag }, at(0)?).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_tags").await?, 1);
    let loaded = repo.load(id).await?.ok_or("absente")?;
    assert_eq!(loaded.tags().collect::<Vec<_>>(), vec![tag]);
    let twice = decided(&repo, id, Command::Tag { cap: handler(agent)?, tag }, at(1)?).await;
    assert_eq!(twice.err().map(|e| e.to_string()), Some(DomainError::NoChange.to_string()));

    apply_command(&repo, id, Command::Untag { cap: handler(agent)?, tag }, at(2)?).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_tags").await?, 0);
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT type FROM conversation_events WHERE type IN ('Tagged', 'Untagged') ORDER BY id")
            .fetch_all(&pool)
            .await?;
    assert_eq!(kinds, ["Tagged", "Untagged"]);
    // Vu de la réponse mise en file avant le retrait, l'étiquette a été retirée ; ni après le retrait, ni une autre.
    let events: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM conversation_events WHERE type IN ('Tagged', 'Untagged') ORDER BY id")
            .fetch_all(&pool)
            .await?;
    let [before, after] = [events.first(), events.last()].map(|e| e.and_then(|e| MessageId::parse(e).ok()));
    let (before, after) = (before.ok_or("avant")?, after.ok_or("après")?);
    assert!(untagged_since(&app, id, &before, tag).await?);
    assert!(!untagged_since(&app, id, &after, tag).await?);
    let other = new_tag(&pool, "autre").await?;
    assert!(!untagged_since(&app, id, &before, other).await?);
    let again = decided(&repo, id, Command::Untag { cap: handler(agent)?, tag }, at(3)?).await;
    assert_eq!(again.err().map(|e| e.to_string()), Some(DomainError::NoChange.to_string()));
    Ok(())
}

/// Un tag archivé ou inconnu ne s'ajoute pas (rien n'est écrit) ; un tag archivé reste sur les conversations qui l'ont.
#[tokio::test]
async fn ac_p1_t11_archived_tag_not_assignable() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let repo = PgRepo::new(app.clone());
    let kept = new_tag(&pool, "garde").await?;
    let archived = new_tag(&pool, "archive").await?;
    apply_command(&repo, id, Command::Tag { cap: handler(agent)?, tag: kept }, at(0)?).await?;

    set_archived(&pool, kept, true).await?;
    set_archived(&pool, archived, true).await?;
    let loaded = repo.load(id).await?.ok_or("absente")?;
    assert_eq!(loaded.tags().collect::<Vec<_>>(), vec![kept], "le tag archivé reste sur la conversation");

    let refused = decided(&repo, id, Command::Tag { cap: handler(agent)?, tag: archived }, at(1)?).await?;
    let result = repo.commit(Change { decided: &refused, now: at(1)?, outbox: &[], audit: None }).await;
    assert!(matches!(result, Err(RepoError::TagUnavailable)), "{result:?}");
    let unknown = TagId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    let refused = decided(&repo, id, Command::Tag { cap: handler(agent)?, tag: unknown }, at(2)?).await?;
    let result = repo.commit(Change { decided: &refused, now: at(2)?, outbox: &[], audit: None }).await;
    assert!(matches!(result, Err(RepoError::TagUnavailable)), "{result:?}");
    // Rien n'a été écrit : ni ligne, ni événement, ni changement de version.
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_tags").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events WHERE type = 'Tagged'").await?, 1);
    assert_eq!(count(&pool, "SELECT version FROM conversations").await?, 1);
    // Rétabli, il s'ajoute de nouveau.
    set_archived(&pool, archived, false).await?;
    apply_command(&repo, id, Command::Tag { cap: handler(agent)?, tag: archived }, at(3)?).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_tags").await?, 2);
    Ok(())
}

/// Au plus 20 tags par conversation : le 21ᵉ est refusé par le domaine, et le dépôt relit les 20 tags posés.
#[tokio::test]
async fn ac_p1_t11_tag_limit_20() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let repo = PgRepo::new(app.clone());
    for i in 0..=limits::MAX_TAGS_PER_CONVERSATION {
        let tag = new_tag(&pool, &format!("tag-{i}")).await?;
        let command = Command::Tag { cap: handler(agent)?, tag };
        if i < limits::MAX_TAGS_PER_CONVERSATION {
            apply_command(&repo, id, command, at(i64::try_from(i)?)?).await?;
        } else {
            let refused = decided(&repo, id, command, at(100)?).await;
            assert_eq!(refused.err().map(|e| e.to_string()), Some(DomainError::TooManyTags.to_string()));
        }
    }
    let loaded = repo.load(id).await?.ok_or("absente")?;
    assert_eq!(loaded.tags().count(), limits::MAX_TAGS_PER_CONVERSATION);
    Ok(())
}
