//! P5-T6 : mettre en ligne une seule correction, ou retirer un sujet (BOT §6.2, §6.3), sans les autres changements en attente.
//! Textes inventés.

use domain::authz::{CanEditBot, CanPublishBot, can_edit_bot, can_follow_bot, can_publish_bot};
use domain::bot::graph::second_person::SecondPerson;
use domain::bot::graph::{BlockId, BlockKind, Button, Filing, Graph, GraphDraft, GraphOp};
use domain::bot::{Label, Message};
use domain::response::AllowedLinks;
use domain::role::Role;
use domain::{AgentId, BotOpId, Locale, ResponseId, TagId, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use store::bot::{self, BotStoreError};
use store::bot_approval::{self, SecondPersonPolicy};
use store::bot_fix::{self, Fix, Proposal, What};
use store::bot_history::{self, Kept};
use store::bot_key::BotKey;
use store::bot_live::{self, Loaded};
use store::bot_proposal::Ready;
use store::bot_review::{self, ContentDigest, Rules};
use store::bot_rollback::{self, Rollback};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use testkit::bot::{label, message};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TOKEN: [u8; 32] = [7; 32];
const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000c";
const R1: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const R2: &str = "0193b5f0-0000-7000-8000-0000000000a2";
const NOW: i64 = 1_796_205_600_000_000;

fn fr() -> R<Locale> {
    Ok(Locale::parse("fr")?)
}

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

fn editor() -> R<CanEditBot> {
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?)
}

fn publisher(agent: &str) -> R<CanPublishBot> {
    let role = if agent == ADMIN { Role::Admin } else { Role::KbEditor };
    Ok(can_publish_bot(&testkit::active_principal(AgentId::parse(agent)?, role)?)?)
}

fn allowed() -> R<AllowedLinks> {
    Ok(AllowedLinks::parse(&["aide.example.org/compte"])?)
}

fn block(n: u32) -> R<What> {
    Ok(What::Block(BlockId::new(n)?))
}

fn gone(n: u32) -> R<What> {
    Ok(What::Withdraw(BlockId::new(n)?))
}

fn response(id: &str) -> R<What> {
    Ok(What::Response(ResponseId::parse(id)?))
}

/// « Connexion » mène à R1 (3), « Fichier » à R2 (7), « Horaires » à un message (5) puis un autre (6), « Autre » à l'équipe (4).
fn plan() -> R<GraphDraft> {
    let fr = [fr()?];
    let to = |n| BlockId::new(n).map(Some);
    let button = |text, n| -> R<Button> { Ok(Button { label: label(&fr, text)?, next: to(n)? }) };
    let buttons = vec![button("Connexion", 3)?, button("Fichier", 7)?, button("Horaires", 5)?, button("Autre", 4)?];
    testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons { text: message(&fr, "Quel souci ?")?, buttons },
        BlockKind::Answer(ResponseId::parse(R1)?),
        BlockKind::Team,
        BlockKind::Message { text: message(&fr, "Ouvrez la page.")?, next: to(6)? },
        BlockKind::Message { text: message(&fr, "Puis patientez.")?, next: to(4)? },
        BlockKind::Answer(ResponseId::parse(R2)?),
    ])
}

/// Signature toute fraîche de `agent` pour `purpose`.
async fn sign(pool: &PgPool, agent: &str, purpose: ReauthPurpose) -> R<SessionHash> {
    let session = SessionHash::of_token(&Sha256::digest(agent).into());
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    testkit::bot::signed(pool, agent, session.as_bytes(), token.as_bytes(), NOW).await?;
    Ok(session)
}

async fn revise(pool: &PgPool, id: &str, revision: i32, body: &str) -> R {
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ($1::uuid, 'fr', $2, $3, '[{\"host\":\"aide.example.org\",\"path\":\"/compte\"}]', $4::uuid, now())",
    )
    .bind(id)
    .bind(revision)
    .bind(body)
    .bind(KB)
    .execute(pool)
    .await?;
    Ok(())
}

/// Un geste dans les changements en attente.
async fn edit(pool: &PgPool, n: u32, op_: GraphOp) -> R {
    let mut conn = pool.acquire().await?;
    let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
    bot::apply(&mut conn, &editor()?, op(n)?, revision, op_, now()?).await?;
    Ok(())
}

async fn say(pool: &PgPool, n: u32, id: u32, text: &str, next: u32) -> R {
    let kind = BlockKind::Message { text: message(&[fr()?], text)?, next: Some(BlockId::new(next)?) };
    edit(pool, n, GraphOp::SetBlock { id: BlockId::new(id)?, kind }).await
}

async fn publish(pool: &PgPool, n: u32) -> R<Result<u64, BotStoreError>> {
    let mut conn = pool.acquire().await?;
    let allowed = allowed()?;
    let seen = bot_review::review(&mut conn, &[fr()?], &allowed).await?;
    let content = seen.digest.ok_or("pas prêt")?;
    let ask = bot_review::Publish { op: op(n)?, served: vec![fr()?], seen, note: Message::parse("Tout.")? };
    let session = sign(pool, KB, ReauthPurpose::BotPublish(content)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    let rules = Rules { allowed: &allowed, second: SecondPersonPolicy::Never };
    Ok(bot_review::publish(&mut conn, &publisher(KB)?, key, ask, rules, now()?).await)
}

async fn rollback(pool: &PgPool, n: u32, target: u64) -> R<Result<u64, BotStoreError>> {
    let mut conn = pool.acquire().await?;
    let Some(Kept::Content(content)) = bot_history::content(&mut conn, &follower()?, target).await? else {
        return Err("version illisible".into());
    };
    let (seen, note) = (content.digest, Message::parse("Retour.")?);
    let ask = Rollback { op: op(n)?, target, live: live(pool).await?, seen, note };
    let session = sign(pool, KB, ReauthPurpose::BotRollback(seen)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    let allowed = allowed()?;
    let rules = Rules { allowed: &allowed, second: SecondPersonPolicy::Never };
    Ok(bot_rollback::rollback(&mut conn, None, &publisher(KB)?, key, ask, rules, now()?).await)
}

fn follower() -> R<domain::authz::CanFollowBot> {
    Ok(can_follow_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?)
}

async fn propose(pool: &PgPool, what: What) -> R<Option<Proposal>> {
    let mut conn = pool.acquire().await?;
    Ok(bot_fix::propose(&mut conn, &follower()?, what, &allowed()?, now()?).await?)
}

fn digest(proposal: &Proposal) -> R<ContentDigest> {
    let Ready::Yes { digest, .. } = &proposal.ready else { return Err(format!("{:?}", proposal.ready).into()) };
    Ok(*digest)
}

fn purpose(what: What, content: ContentDigest) -> ReauthPurpose {
    match what {
        What::Withdraw(_) => ReauthPurpose::BotWithdraw(content),
        What::Response(_) | What::Block(_) => ReauthPurpose::BotFix(content),
    }
}

/// Met en ligne `what` comme la page l'a montré, signé pour ce geste.
async fn put(pool: &PgPool, n: u32, what: What) -> R<Result<u64, BotStoreError>> {
    let shown = propose(pool, what).await?.ok_or("rien à mettre en ligne seul")?;
    let content = digest(&shown)?;
    put_with(pool, n, what, (shown.live, content), purpose(what, content), SecondPersonPolicy::Never).await
}

async fn put_with(
    pool: &PgPool,
    n: u32,
    what: What,
    (live, seen): (u64, ContentDigest),
    signed: ReauthPurpose,
    second: SecondPersonPolicy,
) -> R<Result<u64, BotStoreError>> {
    let (mut conn, mut reader) = (pool.acquire().await?, pool.acquire().await?);
    let session = sign(pool, KB, signed).await?;
    let ask = Fix { op: op(n)?, what, live, seen, note: Message::parse("Correction.")? };
    let key = BotKey { session: &session, token: &TOKEN };
    let allowed = allowed()?;
    let rules = Rules { allowed: &allowed, second };
    Ok(bot_fix::put(&mut conn, Some(&mut reader), &publisher(KB)?, key, ask, rules, now()?).await)
}

async fn live(pool: &PgPool) -> R<u64> {
    let live: i64 = sqlx::query_scalar("SELECT version FROM bot_live").fetch_one(pool).await?;
    Ok(u64::try_from(live)?)
}

/// Le graphe et les textes de R1 et R2 dans la version en ligne.
async fn served(pool: &PgPool) -> R<(Graph, Vec<String>)> {
    let mut conn = pool.acquire().await?;
    let Some(Kept::Content(content)) = bot_history::content(&mut conn, &follower()?, live(pool).await?).await? else {
        return Err("version illisible".into());
    };
    let texts = content.responses.into_iter().flat_map(|(_, texts)| texts).map(|(_, text)| text).collect();
    Ok((content.graph, texts))
}

fn kind(graph: &Graph, n: u32) -> Option<&BlockKind> {
    graph.flows().iter().flat_map(|f| &f.blocks).find(|b| b.id.get() == n).map(|b| &b.kind)
}

fn told(graph: &Graph, n: u32) -> Option<String> {
    let french = Locale::parse("fr").ok()?;
    kind(graph, n)?.text()?.get(&french).map(|text| text.as_str().to_owned())
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Les écarts marqués : (sorte, bloc, réponse).
async fn marks(pool: &PgPool) -> R<Vec<(String, Option<i64>, bool)>> {
    let mut conn = pool.acquire().await?;
    let all = bot_rollback::discarded(&mut conn).await?;
    Ok(all.into_iter().map(|d| (d.change, d.block, d.response.is_some())).collect())
}

/// Version 1 en ligne, puis des changements en attente : les textes des blocs 5 et 6, celui de R1 et celui de R2.
async fn setup(pool: &PgPool) -> R {
    for (id, role) in [(KB, "agent"), (ADMIN, "admin")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT $1::uuid, g::agent_grant, $2::uuid, to_timestamp(0) FROM unnest(ARRAY['bot_edit', 'bot_publish']) AS g",
    )
    .bind(KB)
    .bind(ADMIN)
    .execute(pool)
    .await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &editor()?, op(1)?, &plan()?, now()?).await?;
    for id in [R1, R2] {
        sqlx::query(
            "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
             VALUES ($1::uuid, 'Titre', 'public', $2::uuid, now(), now())",
        )
        .bind(id)
        .bind(KB)
        .execute(pool)
        .await?;
        revise(pool, id, 1, "Voir [l'aide](lien:1).").await?;
    }
    let seen = bot_review::review(&mut conn, &[fr()?], &allowed()?).await?.digest.ok_or("pas prêt")?;
    assert_eq!(bot_review::first_version(&mut conn, &[fr()?], &seen, &allowed()?, now()?).await?, 1);
    say(pool, 2, 5, "Ouvrez la bonne page.", 6).await?;
    say(pool, 3, 6, "Puis attendez.", 4).await?;
    revise(pool, R1, 2, "Lisez [la page](lien:1).").await?;
    revise(pool, R2, 2, "Autre [texte](lien:1).").await?;
    Ok(())
}

/// Seuls les textes de ce bloc partent ; les autres changements et leurs gestes attendent, et repartent plus tard.
#[tokio::test]
async fn ac_p5_t6_only_this_correction_goes_live() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let before: String = sqlx::query_scalar("SELECT plan FROM bot_draft").fetch_one(&pool).await?;
    let shown = propose(&pool, block(5)?).await?.ok_or("rien")?;
    let after = shown.after.as_ref().ok_or("pas seul")?;
    assert_eq!((shown.live, shown.discarded), (1, false));
    assert_eq!(told(&shown.before.graph, 5).as_deref(), Some("Ouvrez la page."));
    assert_eq!(told(&after.graph, 5).as_deref(), Some("Ouvrez la bonne page."));
    assert_eq!(put(&pool, 10, block(5)?).await?, Ok(2));

    let (graph, texts) = served(&pool).await?;
    assert_eq!(
        (told(&graph, 5).as_deref(), told(&graph, 6).as_deref()),
        (Some("Ouvrez la bonne page."), Some("Puis patientez."))
    );
    assert_eq!(
        texts,
        ["Voir [l'aide](https://aide.example.org/compte).", "Voir [l'aide](https://aide.example.org/compte)."]
    );
    let left: String = sqlx::query_scalar("SELECT plan FROM bot_draft").fetch_one(&pool).await?;
    assert_eq!(left, before);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft_ops").await?, 2, "les gestes restent en attente");
    let (origin, note): (String, String) =
        sqlx::query_as("SELECT origin, note FROM bot_versions WHERE number = 2").fetch_one(&pool).await?;
    assert_eq!((origin.as_str(), note.as_str()), ("fix", "Correction."));
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_published' AND payload->>'version' = '2'"
        )
        .await?,
        1
    );
    // Le contrôle au chargement, journal d'audit compris, accepte cette version.
    let (mut conn, mut reader) = (pool.acquire().await?, pool.acquire().await?);
    let loaded = bot_live::check_on_load(&mut conn, Some(&mut reader), &allowed()?, now()?).await?;
    assert_eq!(loaded, Loaded::Fine { version: 2 });

    assert_eq!(propose(&pool, block(5)?).await?, None, "plus rien à corriger ici");
    assert_eq!(publish(&pool, 11).await?, Ok(3));
    assert_eq!(told(&served(&pool).await?.0, 6).as_deref(), Some("Puis attendez."));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft_ops").await?, 0);
    Ok(())
}

/// Une réponse : son texte du jour, et rien des autres réponses ni du graphe. Un texte abîmé ailleurs ne gêne pas.
#[tokio::test]
async fn ac_p5_t6_only_this_response_goes_live() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    revise(&pool, R2, 3, "Appelez le 06 12 34 56 78.").await?;
    assert_eq!(put(&pool, 10, response(R1)?).await?, Ok(2));
    let (graph, texts) = served(&pool).await?;
    assert_eq!(told(&graph, 5).as_deref(), Some("Ouvrez la page."));
    assert_eq!(
        texts,
        ["Lisez [la page](https://aide.example.org/compte).", "Voir [l'aide](https://aide.example.org/compte)."]
    );
    assert_eq!(propose(&pool, response(R1)?).await?, None);
    assert_eq!(propose(&pool, response("0193b5f0-0000-7000-8000-0000000000af")?).await?, None, "pas citée en ligne");
    // Un conseil (réponse longue) n'est pas une faute.
    let long =
        format!("Voir [l'aide](lien:1). {}", "mot ".repeat(limits::BOT_ANSWER_ADVICE_CHARS / 4)).trim_end().to_owned();
    revise(&pool, R1, 3, &long).await?;
    assert_eq!(put(&pool, 11, response(R1)?).await?, Ok(3));
    revise(&pool, R1, 4, "Lisez [la page](lien:1).").await?;
    // Une réponse que le bot ne peut plus montrer ne se corrige pas seule.
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(R1).execute(&pool).await?;
    let shown = propose(&pool, response(R1)?).await?.ok_or("rien")?;
    assert_eq!((shown.after, shown.ready), (None, Ready::No));
    Ok(())
}

/// Le sujet mène à l'équipe, ce qui ne menait qu'à lui part ; la mise en ligne suivante ne le remet pas sans décision.
#[tokio::test]
async fn ac_p5_t6_withdrawn_subject_stays_out_until_decided() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(put(&pool, 10, gone(5)?).await?, Ok(2));
    let (graph, _) = served(&pool).await?;
    assert_eq!((kind(&graph, 5), kind(&graph, 6)), (Some(&BlockKind::Team), None));
    let origin: String =
        sqlx::query_scalar("SELECT origin FROM bot_versions WHERE number = 2").fetch_one(&pool).await?;
    assert_eq!(origin, "withdraw");
    let noted = "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.published' AND details->>'alone' = 'withdraw'";
    assert_eq!(count(&pool, noted).await?, 1, "l'audit distingue un retrait");
    assert_eq!(marks(&pool).await?, [("kind".to_owned(), Some(5), false)]);
    assert_eq!(propose(&pool, gone(5)?).await?, None, "déjà retiré");
    assert_eq!(publish(&pool, 11).await?, Err(BotStoreError::Discarded));

    // Une autre correction part, et la marque reste.
    assert_eq!(put(&pool, 12, response(R1)?).await?, Ok(3));
    assert_eq!(publish(&pool, 13).await?, Err(BotStoreError::Discarded));

    // « Reprendre le contenu en place » retire aussi le sujet des changements en attente, sans bloc perdu.
    let mut conn = pool.acquire().await?;
    let [mark] = bot_rollback::discarded(&mut conn).await?.try_into().map_err(|_| "une marque")?;
    let revision = bot::draft(&mut conn).await?.ok_or("aucun")?.revision();
    let draft = bot_rollback::undo(&mut conn, &editor()?, op(14)?, mark.id, revision, now()?).await?;
    assert_eq!((kind(draft.graph(), 5), kind(draft.graph(), 6)), (Some(&BlockKind::Team), None));
    assert_eq!(draft.revision(), revision + 1);
    assert_eq!(publish(&pool, 15).await?, Ok(4));
    assert_eq!(marks(&pool).await?, []);
    Ok(())
}

/// Un sujet retiré tout de suite ne revient pas parce que son bloc est passé dans un sous-parcours.
#[tokio::test]
async fn ac_p5_t7_withdrawn_subject_stays_out_of_a_sub_flow() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(put(&pool, 10, gone(5)?).await?, Ok(2));
    let ids = [BlockId::new(5)?, BlockId::new(6)?].into();
    let (name, exits) = (Label::parse("Horaires")?, vec![Label::parse("Suite")?]);
    edit(&pool, 11, GraphOp::IntoSub { ids, name, exits }).await?;
    assert_eq!(publish(&pool, 12).await?, Err(BotStoreError::Discarded));
    assert_eq!(marks(&pool).await?, [("kind".to_owned(), Some(5), false)]);
    Ok(())
}

/// Un défaut que la version en ligne a déjà ailleurs (étiquette archivée depuis) ne bloque ni correction ni retrait.
#[tokio::test]
async fn ac_p5_t6_old_fault_does_not_stop_a_withdrawal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let tag = "0193b5f0-0000-7000-8000-0000000000c1";
    sqlx::query("INSERT INTO tags (id, slug, label, color) VALUES ($1::uuid, 'compte', '{\"fr\":\"C\",\"ar\":\"C\",\"en\":\"C\"}', '#112233')")
        .bind(tag)
        .execute(&pool)
        .await?;
    let kind = BlockKind::Mark { set: Filing::Tag(TagId::parse(tag)?), next: Some(BlockId::new(4)?) };
    edit(&pool, 10, GraphOp::SetBlock { id: BlockId::new(6)?, kind }).await?;
    assert_eq!(publish(&pool, 11).await?, Ok(2));
    sqlx::query("UPDATE tags SET archived_at = now() WHERE id = $1::uuid").bind(tag).execute(&pool).await?;
    say(&pool, 12, 5, "Ouvrez une page.", 6).await?;
    assert_eq!(put(&pool, 13, block(5)?).await?, Ok(3));
    assert_eq!(put(&pool, 14, gone(3)?).await?, Ok(4));
    let (graph, texts) = served(&pool).await?;
    assert_eq!((self::kind(&graph, 3), texts.len()), (Some(&BlockKind::Team), 1), "la réponse part avec son sujet");
    Ok(())
}

/// Un lien sorti de la liste ne se remet pas en ligne ; corriger ou retirer le sujet qui le porte passe.
#[tokio::test]
async fn ac_p5_t6_stale_link_leaves_with_its_subject() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(put(&pool, 10, gone(7)?).await?, Ok(2));
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ($1::uuid, 'fr', 3, 'Sans lien.', '[]', $2::uuid, now())",
    )
    .bind(R1)
    .bind(KB)
    .execute(&pool)
    .await?;
    let today = AllowedLinks::parse(&["autre.example.org/page"])?;
    let mut conn = pool.acquire().await?;
    let shown = bot_fix::propose(&mut conn, &follower()?, block(5)?, &today, now()?).await?.ok_or("rien")?;
    assert_eq!((shown.after, shown.ready, shown.link_refused), (None, Ready::Unreadable, true));
    for (n, what) in [(11, response(R1)?), (12, gone(3)?)] {
        let shown = bot_fix::propose(&mut conn, &follower()?, what, &today, now()?).await?.ok_or("rien")?;
        assert!(!shown.link_refused);
        let content = digest(&shown)?;
        let session = sign(&pool, KB, purpose(what, content)).await?;
        let ask = Fix { op: op(n)?, what, live: shown.live, seen: content, note: Message::parse("Lien.")? };
        let key = BotKey { session: &session, token: &TOKEN };
        let rules = Rules { allowed: &today, second: SecondPersonPolicy::Never };
        // Le premier est essayé puis défait, pour partir du même lien.
        assert_eq!(bot_fix::put(&mut conn, None, &publisher(KB)?, key, ask, rules, now()?).await, Ok(shown.live + 1));
        if n == 11 {
            assert_eq!(rollback(&pool, 20, 2).await?, Ok(4));
        }
    }
    Ok(())
}

/// Entre la page et la signature, le changement est annulé, ou la réponse n'est plus en ligne : rien à mettre en ligne seul,
/// sans dire la version illisible. Un titre de réponse, que personne ne voit, non plus.
#[tokio::test]
async fn ac_p5_t6_change_gone_since_the_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let never = SecondPersonPolicy::Never;
    let content = digest(&propose(&pool, block(5)?).await?.ok_or("rien")?)?;
    say(&pool, 10, 5, "Ouvrez la page.", 6).await?;
    let signed = ReauthPurpose::BotFix(content);
    assert_eq!(put_with(&pool, 11, block(5)?, (1, content), signed, never).await?, Err(BotStoreError::Alone));

    assert_eq!(put(&pool, 12, response(R1)?).await?, Ok(2));
    sqlx::query("UPDATE responses SET title = 'Autre titre' WHERE id = $1::uuid").bind(R1).execute(&pool).await?;
    assert_eq!(propose(&pool, response(R1)?).await?, None, "le titre seul");
    revise(&pool, R1, 3, "Encore [une page](lien:1).").await?;
    let content = digest(&propose(&pool, response(R1)?).await?.ok_or("rien")?)?;
    assert_eq!(put(&pool, 13, gone(3)?).await?, Ok(3));
    assert_eq!(propose(&pool, response(R1)?).await?, None, "plus citée");
    let signed = ReauthPurpose::BotFix(content);
    assert_eq!(put_with(&pool, 14, response(R1)?, (3, content), signed, never).await?, Err(BotStoreError::Alone));
    Ok(())
}

/// Un sujet retiré par erreur, puis rendu par un retour : rien n'était écarté, une correction neuve part normalement.
#[tokio::test]
async fn ac_p5_t6_withdrawal_undone_by_a_return_leaves_no_mark() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(publish(&pool, 10).await?, Ok(2));
    assert_eq!(put(&pool, 11, gone(5)?).await?, Ok(3));
    assert_eq!(rollback(&pool, 12, 2).await?, Ok(4));
    assert_eq!(marks(&pool).await?, []);
    say(&pool, 13, 5, "Texte neuf.", 6).await?;
    assert_eq!(put(&pool, 14, block(5)?).await?, Ok(5));
    // Avec un texte encore en attente sur ce sujet, la marque reste : il a pu être en ligne avant le retrait.
    say(&pool, 15, 5, "Texte en attente.", 6).await?;
    assert_eq!(put(&pool, 16, gone(5)?).await?, Ok(6));
    assert_eq!(rollback(&pool, 17, 5).await?, Ok(7));
    let left = ("kind".to_owned(), Some(5), false);
    assert!(marks(&pool).await?.contains(&left));
    // Elle reste aussi après un autre retour, qui ne touche pas à ce sujet.
    revise(&pool, R1, 3, "Encore [une page](lien:1).").await?;
    assert_eq!(put(&pool, 18, response(R1)?).await?, Ok(8));
    assert_eq!(rollback(&pool, 19, 7).await?, Ok(9));
    assert!(marks(&pool).await?.contains(&left));
    Ok(())
}

/// Une autre sorte de bloc, écartée par un retour : la reprendre rend le bloc en ligne, sans l'envoyer à l'équipe.
#[tokio::test]
async fn ac_p5_t6_other_kind_taken_back_is_not_a_withdrawal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let answer = BlockKind::Answer(ResponseId::parse(R2)?);
    edit(&pool, 10, GraphOp::SetBlock { id: BlockId::new(6)?, kind: answer }).await?;
    assert_eq!(publish(&pool, 11).await?, Ok(2));
    assert_eq!(rollback(&pool, 12, 1).await?, Ok(3));
    let mut conn = pool.acquire().await?;
    let all = bot_rollback::discarded(&mut conn).await?;
    let mark = all.iter().find(|d| d.change == "kind" && d.block == Some(6)).ok_or("pas de marque")?;
    let revision = bot::draft(&mut conn).await?.ok_or("aucun")?.revision();
    let draft = bot_rollback::undo(&mut conn, &editor()?, op(13)?, mark.id, revision, now()?).await?;
    assert_eq!(told(draft.graph(), 6).as_deref(), Some("Puis patientez."));
    Ok(())
}

/// Un compte changé depuis moins de 24 heures ne peut ni corriger ni retirer ; de deux gestes au même moment, un seul passe.
#[tokio::test]
async fn ac_p5_t6_lone_change_waits_and_runs_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "never").await?;
    let since = |hours: i64| {
        sqlx::query(
            "UPDATE agents SET security_changed_at = to_timestamp($1::bigint / 1000000) - $2 * interval '1 hour'",
        )
        .bind(NOW)
        .bind(hours)
        .execute(&pool)
    };
    since(1).await?;
    for (n, what) in [(10, block(5)?), (11, gone(5)?)] {
        assert_eq!(put(&pool, n, what).await?, Err(BotStoreError::KeyLocked));
    }
    since(48).await?;
    let content = digest(&propose(&pool, block(5)?).await?.ok_or("rien")?)?;
    let session = sign(&pool, KB, ReauthPurpose::BotFix(content)).await?;
    let allowed = allowed()?;
    let one = async |n: u32| -> R<Result<u64, BotStoreError>> {
        let mut conn = pool.acquire().await?;
        let ask = Fix { op: op(n)?, what: block(5)?, live: 1, seen: content, note: Message::parse("Une.")? };
        let key = BotKey { session: &session, token: &TOKEN };
        let rules = Rules { allowed: &allowed, second: SecondPersonPolicy::Never };
        Ok(bot_fix::put(&mut conn, None, &publisher(KB)?, key, ask, rules, now()?).await)
    };
    let (first, second) = tokio::join!(one(12), one(13));
    let done = [first?, second?];
    assert_eq!(done.iter().filter(|d| **d == Ok(2)).count(), 1, "{done:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 2);
    Ok(())
}

/// Revenir avant une correction seule l'écarte : elle ne repart pas sans décision, ni seule ni avec le reste.
#[tokio::test]
async fn ac_p5_t6_rollback_marks_a_lone_correction() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(put(&pool, 10, block(5)?).await?, Ok(2));
    assert_eq!(rollback(&pool, 11, 1).await?, Ok(3));
    let first = ("text".to_owned(), Some(5), false);
    assert_eq!(marks(&pool).await?, std::slice::from_ref(&first));
    assert_eq!(publish(&pool, 12).await?, Err(BotStoreError::Discarded));
    assert!(propose(&pool, block(5)?).await?.ok_or("rien")?.discarded);
    assert_eq!(put(&pool, 13, block(5)?).await?, Err(BotStoreError::Discarded));

    // Une autre correction, elle aussi écartée : la première marque reste.
    assert_eq!(put(&pool, 14, response(R1)?).await?, Ok(4));
    assert_eq!(rollback(&pool, 15, 3).await?, Ok(5));
    assert_eq!(marks(&pool).await?, [first.clone(), ("response".to_owned(), None, true)]);
    // La même, une seconde fois : une seule marque.
    assert_eq!(rollback(&pool, 16, 4).await?, Ok(6));
    assert_eq!(rollback(&pool, 17, 5).await?, Ok(7));
    assert_eq!(marks(&pool).await?, [first, ("response".to_owned(), None, true)]);
    Ok(())
}

/// La clé d'un geste ne vaut pas pour l'autre ; une page périmée, une version réécrite en base ou une opération déjà prise : refus.
#[tokio::test]
async fn ac_p5_t6_lone_change_is_checked_like_a_publication() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let never = SecondPersonPolicy::Never;
    let (fix, out) = (block(5)?, gone(5)?);
    let content = digest(&propose(&pool, fix).await?.ok_or("rien")?)?;
    let away = digest(&propose(&pool, out).await?.ok_or("rien")?)?;
    for wrong in [ReauthPurpose::BotPublish(content), ReauthPurpose::BotWithdraw(content), ReauthPurpose::BotFix(away)]
    {
        assert_eq!(put_with(&pool, 10, fix, (1, content), wrong, never).await?, Err(BotStoreError::KeyRequired));
    }
    let wrong = ReauthPurpose::BotFix(away);
    assert_eq!(put_with(&pool, 10, out, (1, away), wrong, never).await?, Err(BotStoreError::KeyRequired));
    let signed = ReauthPurpose::BotFix(content);
    assert_eq!(put_with(&pool, 10, fix, (2, content), signed, never).await?, Err(BotStoreError::Changed));
    assert_eq!(put_with(&pool, 10, fix, (1, away), signed, never).await?, Err(BotStoreError::Changed));

    assert_eq!(put_with(&pool, 10, fix, (1, content), signed, never).await?, Ok(2));
    assert_eq!(put_with(&pool, 10, fix, (1, content), signed, never).await?, Ok(2), "rejeu");
    assert_eq!(put_with(&pool, 10, fix, (1, away), signed, never).await?, Err(BotStoreError::Conflict));
    assert_eq!(put_with(&pool, 11, fix, (1, content), signed, never).await?, Err(BotStoreError::Changed));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 2);

    // Ligne réécrite avec des empreintes recalculées : la page ne le voit pas, le journal d'audit si.
    let content = digest(&propose(&pool, response(R1)?).await?.ok_or("rien")?)?;
    sqlx::query("UPDATE bot_versions SET author_id = $1::uuid WHERE number = 2").bind(ADMIN).execute(&pool).await?;
    let signed = ReauthPurpose::BotFix(content);
    assert_eq!(put_with(&pool, 12, response(R1)?, (2, content), signed, never).await?, Err(BotStoreError::Corrupt));
    sqlx::query("UPDATE bot_versions SET note = 'x' WHERE number = 2").execute(&pool).await?;
    assert_eq!(propose(&pool, response(R1)?).await?, None);
    Ok(())
}

/// Un lien changé, même seul, demande une deuxième personne ; son accord sur ce contenu suffit.
#[tokio::test]
async fn ac_p5_t6_risky_lone_correction_needs_a_second_person() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    revise(&pool, R1, 3, "Sans lien ou [avec un autre nom](lien:1).").await?;
    let what = response(R1)?;
    let shown = propose(&pool, what).await?.ok_or("rien")?;
    let content = digest(&shown)?;
    let Ready::Yes { second: Some(reasons), .. } = shown.ready else { return Err("pas prêt".into()) };
    assert!(reasons.contains(&SecondPerson::Link), "{reasons:?}");
    let (signed, risky) = (ReauthPurpose::BotFix(content), SecondPersonPolicy::Risky);
    assert_eq!(put_with(&pool, 10, what, (1, content), signed, risky).await?, Err(BotStoreError::NeedsApproval));
    let session = sign(&pool, ADMIN, ReauthPurpose::BotApprove(content)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    bot_approval::approve(&mut conn, &publisher(ADMIN)?, key, (content, 1), now()?).await?;
    assert_eq!(put_with(&pool, 10, what, (1, content), signed, risky).await?, Ok(2));
    let approver: String =
        sqlx::query_scalar("SELECT approver_id::text FROM bot_versions WHERE number = 2").fetch_one(&pool).await?;
    assert_eq!(approver, ADMIN);
    Ok(())
}

/// P5-T17 : le réglage enregistré par le propriétaire vaut aussi pour une correction seule, avant celui du serveur.
#[tokio::test]
async fn ac_p5_t17_lone_correction_follows_the_saved_rules() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    revise(&pool, R1, 3, "Sans lien ou [avec un autre nom](lien:1).").await?;
    let what = response(R1)?;
    let content = digest(&propose(&pool, what).await?.ok_or("rien")?)?;
    let signed = ReauthPurpose::BotFix(content);
    sqlx::query("UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'always'")
        .execute(&pool)
        .await?;
    let never = SecondPersonPolicy::Never;
    assert_eq!(put_with(&pool, 10, what, (1, content), signed, never).await?, Err(BotStoreError::NeedsApproval));
    sqlx::query("UPDATE service_settings SET bot_second_person = 'never'").execute(&pool).await?;
    assert_eq!(put_with(&pool, 10, what, (1, content), signed, SecondPersonPolicy::Always).await?, Ok(2));
    Ok(())
}

/// Les corrections comptent avec les mises en ligne ; les retraits ont leur propre limite.
#[tokio::test]
async fn ac_p5_t6_lone_corrections_share_the_daily_quota() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut texts = ["Texte un.", "Texte deux."].into_iter().cycle();
    let max = u32::try_from(limits::BOT_PUBLISH_PER_DAY_MAX)?;
    for n in 0..max {
        say(&pool, 100 + n, 5, texts.next().ok_or("texte")?, 6).await?;
        assert_eq!(put(&pool, 200 + n, block(5)?).await?, Ok(u64::from(n) + 2));
    }
    say(&pool, 300, 5, "Texte de trop.", 6).await?;
    assert_eq!(put(&pool, 301, block(5)?).await?, Err(BotStoreError::Quota));
    assert_eq!(publish(&pool, 302).await?, Err(BotStoreError::Quota));
    assert!(put(&pool, 303, gone(5)?).await?.is_ok());
    // Le compte des retraits, comme s'il en avait déjà fait autant que permis.
    sqlx::query("UPDATE bot_versions SET origin = 'withdraw' WHERE origin = 'fix' AND number < 21")
        .execute(&pool)
        .await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions WHERE origin = 'withdraw'").await?, 20);
    assert_eq!(limits::BOT_WITHDRAW_PER_DAY_MAX, 20);
    assert_eq!(put(&pool, 304, gone(3)?).await?, Err(BotStoreError::Quota));
    Ok(())
}
