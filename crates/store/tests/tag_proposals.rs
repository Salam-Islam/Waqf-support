//! P2-T26b : propositions d'étiquettes (F-COLLAB-3). Données inventées.

use domain::authz::{CanManageTags, CanProposeTags, can_manage_tags, can_propose_tags};
use domain::role::Role;
use domain::tag::{TagColor, TagLabels, TagSlug};
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::tag_proposals;
use store::tags::{self, TagCatalogueError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

/// Compte `name` de rôle `role`.
async fn agent(pool: &PgPool, name: &str, role: &str) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role)
         VALUES (gen_random_uuid()::text || '@example.org', $1, $2::agent_role) RETURNING id::text",
    )
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

async fn admin(pool: &PgPool) -> R<CanManageTags> {
    let id = agent(pool, "Admin", "admin").await?;
    Ok(can_manage_tags(&testkit::active_principal(id, Role::Admin)?)?)
}

async fn proposer(pool: &PgPool, name: &str) -> R<CanProposeTags> {
    let id = agent(pool, name, "agent").await?;
    Ok(can_propose_tags(&testkit::active_principal(id, Role::Agent)?)?)
}

/// Comme en production : les droits du rôle `app_rw`.
async fn app_pool(pool: &PgPool) -> R<PgPool> {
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

fn labels(name: &str) -> R<TagLabels> {
    Ok(TagLabels::parse(&format!("{name} fr"), &format!("{name} ar"), &format!("{name} en"))?)
}

fn slug(text: &str) -> R<TagSlug> {
    Ok(TagSlug::parse(text)?)
}

fn color() -> R<TagColor> {
    Ok(TagColor::parse("#2e7d32")?)
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

async fn audited(pool: &PgPool) -> R<Vec<(String, String)>> {
    Ok(sqlx::query_as("SELECT action, actor_id::text FROM audit.audit_log ORDER BY seq").fetch_all(pool).await?)
}

#[tokio::test]
async fn ac_p2_t26_accepting_creates_the_tag_once_and_keeps_who_did_what() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (admin, cap) = (admin(&pool).await?, proposer(&pool, "Amina").await?);
    let conn = &mut *app.acquire().await?;
    let id = tag_proposals::propose(conn, &cap, &labels("Panne")?, now()?).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM tags").await?, 0, "rien au catalogue sans le titulaire");
    let listed = tag_proposals::pending(conn, &admin).await?;
    assert_eq!(listed.len(), 1);
    let one = listed.first().ok_or("vide")?;
    assert_eq!((one.id, one.labels.fr(), one.author.as_str()), (id, "Panne fr", "Amina"));
    let tag = tag_proposals::accept(conn, &admin, id, &slug("panne")?, &color()?, now()?).await?;
    let all = tags::list(conn).await?;
    let made = all.first().ok_or("pas d'étiquette")?;
    assert_eq!((made.id, made.slug.as_str(), made.labels.ar()), (tag, "panne", "Panne ar"));
    assert_eq!(count(&pool, "SELECT count(*) FROM tag_proposals").await?, 0);
    let again = tag_proposals::accept(conn, &admin, id, &slug("autre")?, &color()?, now()?).await;
    assert!(matches!(again, Err(TagCatalogueError::ProposalGone)));
    assert!(matches!(tag_proposals::refuse(conn, &admin, id).await, Err(TagCatalogueError::ProposalGone)));
    assert_eq!(count(&pool, "SELECT count(*) FROM tags").await?, 1);
    let (who, by) = (cap.agent().to_string(), admin.agent().to_string());
    let expected = [("tag.proposed", &who), ("tag.created", &by), ("tag.proposal_accepted", &by)];
    let expected: Vec<(String, String)> = expected.iter().map(|(a, b)| ((*a).to_owned(), (*b).clone())).collect();
    assert_eq!(audited(&pool).await?, expected);
    let kept: String =
        sqlx::query_scalar("SELECT details->>'proposer' FROM audit.audit_log WHERE action = 'tag.proposal_accepted'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept, who);
    let leaked = count(&pool, "SELECT count(*) FROM audit.audit_log a WHERE a::text ILIKE '%panne%'").await?;
    assert_eq!(leaked, 0, "les libellés n'entrent pas à l'audit");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_refusal_and_withdrawal_remove_only_what_they_may() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let admin = admin(&pool).await?;
    let (mine, other) = (proposer(&pool, "Amina").await?, proposer(&pool, "Bilal").await?);
    let conn = &mut *app.acquire().await?;
    let first = tag_proposals::propose(conn, &mine, &labels("Un")?, now()?).await?;
    let second = tag_proposals::propose(conn, &other, &labels("Deux")?, now()?).await?;
    let own = tag_proposals::mine(conn, &mine).await?;
    assert_eq!(own.iter().map(|p| p.id).collect::<Vec<_>>(), [first], "seulement les siennes");
    let foreign = tag_proposals::withdraw(conn, &mine, second).await;
    assert!(matches!(foreign, Err(TagCatalogueError::ProposalGone)), "pas celle d'un collègue");
    tag_proposals::withdraw(conn, &mine, first).await?;
    let late = tag_proposals::accept(conn, &admin, first, &slug("un")?, &color()?, now()?).await;
    assert!(matches!(late, Err(TagCatalogueError::ProposalGone)), "retirée entre-temps");
    tag_proposals::refuse(conn, &admin, second).await?;
    assert!(matches!(tag_proposals::withdraw(conn, &other, second).await, Err(TagCatalogueError::ProposalGone)));
    assert_eq!(count(&pool, "SELECT count(*) FROM tags").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM tag_proposals").await?, 0);
    let actions: Vec<String> = audited(&pool).await?.into_iter().map(|(a, _)| a).collect();
    assert_eq!(actions, ["tag.proposed", "tag.proposed", "tag.proposal_withdrawn", "tag.proposal_refused"]);
    let kept: String =
        sqlx::query_scalar("SELECT details->>'proposer' FROM audit.audit_log WHERE action = 'tag.proposal_refused'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept, other.agent().to_string());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_duplicates_are_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (admin, cap) = (admin(&pool).await?, proposer(&pool, "Amina").await?);
    let conn = &mut *app.acquire().await?;
    tags::create(conn, &admin, &slug("panne")?, &labels("Panne")?, &color()?, now()?).await?;
    tag_proposals::propose(conn, &cap, &labels("Retard")?, now()?).await?;
    // Une seule langue suffit, sans égard à la casse ni aux espaces des bords.
    for (fr, ar, en) in [(" PANNE FR ", "x", "y"), ("x", "Panne ar", "y"), ("x", "y", "panne EN")] {
        let refused = tag_proposals::propose(conn, &cap, &TagLabels::parse(fr, ar, en)?, now()?).await;
        assert!(matches!(refused, Err(TagCatalogueError::DuplicateTag)), "{fr} {ar} {en}");
    }
    for (fr, ar, en) in [("retard fr", "x", "y"), ("x", "Retard ar", "y"), ("x", "y", "Retard en")] {
        let refused = tag_proposals::propose(conn, &cap, &TagLabels::parse(fr, ar, en)?, now()?).await;
        assert!(matches!(refused, Err(TagCatalogueError::DuplicateProposal)), "{fr} {ar} {en}");
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM tag_proposals").await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_pending_proposals_are_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let cap = proposer(&pool, "Amina").await?;
    let conn = &mut *app.acquire().await?;
    for n in 0..limits::TAG_PROPOSALS_PER_AGENT {
        tag_proposals::propose(conn, &cap, &labels(&format!("a{n}"))?, now()?).await?;
    }
    let over = tag_proposals::propose(conn, &cap, &labels("trop")?, now()?).await;
    assert!(matches!(over, Err(TagCatalogueError::TooManyMine)));
    let others = limits::TAG_PROPOSALS_MAX - limits::TAG_PROPOSALS_PER_AGENT;
    let filler = agent(&pool, "Zaki", "agent").await?;
    sqlx::query(
        "INSERT INTO tag_proposals (proposed_by, label_fr, label_ar, label_en, created_at)
         SELECT $1::uuid, 'f' || n, 'a' || n, 'e' || n, now() FROM generate_series(1, $2) n",
    )
    .bind(filler.to_string())
    .bind(i32::try_from(others - 1)?)
    .execute(&pool)
    .await?;
    let other = proposer(&pool, "Bilal").await?;
    tag_proposals::propose(conn, &other, &labels("centieme")?, now()?).await?;
    let full = tag_proposals::propose(conn, &other, &labels("au-dela")?, now()?).await;
    assert!(matches!(full, Err(TagCatalogueError::TooMany)));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_refused_acceptance_keeps_the_proposal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (admin, cap) = (admin(&pool).await?, proposer(&pool, "Amina").await?);
    let conn = &mut *app.acquire().await?;
    let id = tag_proposals::propose(conn, &cap, &labels("Retard")?, now()?).await?;
    tags::create(conn, &admin, &slug("pris")?, &labels("Autre")?, &color()?, now()?).await?;
    let taken = tag_proposals::accept(conn, &admin, id, &slug("pris")?, &color()?, now()?).await;
    assert!(matches!(taken, Err(TagCatalogueError::SlugTaken)));
    sqlx::query("INSERT INTO tags (slug, label, color) SELECT 's' || n, jsonb_build_object('fr', 'x', 'ar', 'x', 'en', 'x'), '#000000' FROM generate_series(2, $1) n")
        .bind(i32::try_from(limits::TAG_CATALOGUE_MAX)?)
        .execute(&pool)
        .await?;
    let full = tag_proposals::accept(conn, &admin, id, &slug("libre")?, &color()?, now()?).await;
    assert!(matches!(full, Err(TagCatalogueError::CatalogueFull)));
    assert_eq!(count(&pool, "SELECT count(*) FROM tag_proposals").await?, 1, "la proposition reste");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_two_holders_at_once_have_one_effect() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (one, two) = (admin(&pool).await?, admin(&pool).await?);
    let cap = proposer(&pool, "Amina").await?;
    let id = tag_proposals::propose(&mut *app.acquire().await?, &cap, &labels("Panne")?, now()?).await?;
    // Compte désactivé après la proposition : elle reste lisible et décidable.
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(cap.agent().to_string())
        .execute(&pool)
        .await?;
    assert_eq!(tag_proposals::pending(&mut *app.acquire().await?, &one).await?.len(), 1);
    let (mut a, mut b) = (app.acquire().await?, app.acquire().await?);
    let (slug, color, now) = (slug("panne")?, color()?, now()?);
    let (accepted, refused) = tokio::join!(
        tag_proposals::accept(&mut a, &one, id, &slug, &color, now),
        tag_proposals::refuse(&mut b, &two, id),
    );
    assert_ne!(accepted.is_ok(), refused.is_ok(), "un seul effet");
    let lost = accepted.as_ref().err().or(refused.as_ref().err());
    assert!(matches!(lost, Some(TagCatalogueError::ProposalGone)), "{lost:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM tags").await?, i64::from(accepted.is_ok()));
    Ok(())
}

/// Le plafond et les doublons se jugent sous le verrou du catalogue : tenu ailleurs, rien ne s'écrit.
#[tokio::test]
async fn ac_p2_t26_proposing_waits_for_the_catalogue_lock() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let ahmed = proposer(&pool, "Ahmed").await?;
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(0x7773_5f74_6167_i64) // `store::tags::CREATE_LOCK`
        .execute(&mut *holder)
        .await?;
    let mut conn = pool.acquire().await?;
    assert!(tag_proposals::propose(&mut conn, &ahmed, &labels("Heure")?, now()?).await.is_err());
    holder.rollback().await?;
    tag_proposals::propose(&mut conn, &ahmed, &labels("Heure")?, now()?).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM tag_proposals").await?, 1);
    Ok(())
}
