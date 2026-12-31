//! P5-T3d : import et export du bot (BOT §8, SPEC D22). L'import n'écrit que des changements en attente et ne touche
//! que les réponses absentes ou citées par la version désignée ; tout ou rien ; clé d'accès pour ce fichier précis.

use domain::authz::{CanAdministerBot, can_administer_bot, can_edit_bot, can_publish_bot};
use domain::bot::Message;
use domain::bot::graph::{BlockKind, GraphDraft};
use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
use domain::{AgentId, BotOpId, Locale, ResponseId, Role, Timestamp, limits};
use kb::bot_format::{self, CitedResponse, FormatError, GraphExchange};
use sqlx::PgPool;
use store::bot::{self, BotStoreError};
use store::bot_approval::SecondPersonPolicy;
use store::bot_exchange::{ExportOf, FileDigest, Gap, Import, Imported, export, import};
use store::bot_key::BotKey;
use store::bot_review::{self, Publish, Rules};
use store::bot_undo::{self, Outcome, Way};
use store::responses;
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
/// Réponses : la version en ligne cite `R1` seulement.
const R0: &str = "0193b5f0-0000-7000-8000-0000000000a0";
const R1: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const R2: &str = "0193b5f0-0000-7000-8000-0000000000a2";
const R3: &str = "0193b5f0-0000-7000-8000-0000000000a3";
const NOW: i64 = 1_796_205_600_000_000;
const TOKEN: [u8; 32] = [7; 32];
const SESSION: [u8; 32] = [9; 32];

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

fn lang(code: &str) -> R<Locale> {
    Ok(Locale::parse(code)?)
}

fn id(text: &str) -> R<ResponseId> {
    Ok(ResponseId::parse(text)?)
}

fn allowed() -> R<AllowedLinks> {
    Ok(AllowedLinks::parse(&["aide.example.org/compte"])?)
}

fn admin() -> R<CanAdministerBot> {
    Ok(can_administer_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?)
}

/// Une réponse de fichier, dans les langues données.
fn cited(response: &str, title: &str, official: bool, texts: &[(&str, &str)]) -> R<CitedResponse> {
    let texts = texts
        .iter()
        .map(|(l, t)| Ok((lang(l)?, ResponseText::parse(t, TextKind::Common, &allowed()?)?)))
        .collect::<R<_>>()?;
    Ok(CitedResponse { id: id(response)?, title: ResponseTitle::parse(title)?, official, texts })
}

/// Fichier au format 2 : Début, une paire de boutons, une réponse par élément, puis l'équipe.
fn file(cites: Vec<CitedResponse>) -> R<Vec<u8>> {
    let fr = [lang("fr")?];
    let block = |n| domain::bot::graph::BlockId::new(n).map(Some);
    let team = u32::try_from(cites.len())? + 3;
    let mut buttons = Vec::new();
    for n in 3..=team {
        buttons.push(domain::bot::graph::Button {
            label: testkit::bot::label(&fr, &format!("Choix {n}"))?,
            next: block(n)?,
        });
    }
    let mut kinds = vec![
        BlockKind::Start { next: block(2)? },
        BlockKind::Buttons { text: testkit::bot::message(&fr, "Quel souci ?")?, buttons },
    ];
    kinds.extend(cites.iter().map(|c| BlockKind::Answer(c.id)));
    kinds.push(BlockKind::Team);
    Ok(bot_format::write_graph(&GraphExchange::new(testkit::bot::single_flow(kinds)?, cites)?)?)
}

async fn run(pool: &PgPool, sql: &str) -> R {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool).await?;
    Ok(())
}

async fn count(pool: &PgPool, sql: &str) -> R<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned())).fetch_one(pool).await?)
}

async fn accounts(pool: &PgPool) -> R {
    for (agent, role) in [(ADMIN, "admin"), (OTHER, "admin")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(agent)
        .bind(role)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn library(pool: &PgPool, response: &str, title: &str, texts: &[(&str, &str)]) -> R {
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, $2, 'public', $3::uuid, now(), now())",
    )
    .bind(response)
    .bind(title)
    .bind(OTHER)
    .execute(pool)
    .await?;
    for (lang, body) in texts {
        sqlx::query(
            "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at,
                                             source_fr_revision)
             VALUES ($1::uuid, $2, 1, $3, '[]', $4::uuid, now(), CASE WHEN $2 <> 'fr' THEN 1 END)",
        )
        .bind(response)
        .bind(lang)
        .bind(body)
        .bind(OTHER)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Version 1 en ligne, qui cite R1 en français.
async fn online(pool: &PgPool) -> R {
    accounts(pool).await?;
    library(pool, R1, "Connexion", &[("fr", "Texte."), ("ar", "نص.")]).await?;
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(OTHER)?, Role::Admin)?)?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &editor, op(1)?, &testkit::bot::small(R1)?, at(NOW)?).await?;
    let served = [lang("fr")?];
    let seen = bot_review::review(&mut conn, &served, &allowed()?).await?.digest.ok_or("pas prêt")?;
    bot_review::first_version(&mut conn, &served, &seen, &allowed()?, at(NOW)?).await?;
    Ok(())
}

async fn sign(pool: &PgPool, purpose: ReauthPurpose) -> R {
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    run(pool, "DELETE FROM sessions").await?;
    testkit::bot::signed(pool, ADMIN, SessionHash::of_token(&SESSION).as_bytes(), token.as_bytes(), NOW).await?;
    Ok(())
}

/// L'import tel que l'application le lance (`app_rw`), sans signer.
async fn unsigned(pool: &PgPool, n: u32, expected: Option<u64>, file: &[u8]) -> R<Result<Imported, BotStoreError>> {
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let ask = Import { op: op(n)?, expected, file };
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = import(&mut conn, &admin()?, key, ask, &allowed()?, at(NOW)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn send(pool: &PgPool, n: u32, expected: Option<u64>, file: &[u8]) -> R<Result<Imported, BotStoreError>> {
    sign(pool, ReauthPurpose::BotImport(FileDigest::of(file))).await?;
    unsigned(pool, n, expected, file).await
}

async fn exported(pool: &PgPool, signed: ExportOf, of: ExportOf) -> R<Result<Vec<u8>, BotStoreError>> {
    sign(pool, ReauthPurpose::BotExport(signed)).await?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = export(&mut conn, &admin()?, key, of, at(NOW)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn draft(pool: &PgPool) -> R<GraphDraft> {
    Ok(bot::draft(&mut *pool.acquire().await?).await?.ok_or("aucun changement")?)
}

/// Dernier texte commun d'une langue.
async fn text(pool: &PgPool, response: &str, code: &str) -> R<Option<String>> {
    let found = responses::get(&mut *pool.acquire().await?, id(response)?).await?;
    let lang = lang(code)?;
    Ok(found.revisions.iter().find(|r| r.lang == lang).map(|r| r.translation.common().authored()))
}

fn done(revision: u64, created: usize, revised: usize, gaps: &[(&str, Gap)]) -> R<Result<Imported, BotStoreError>> {
    let gaps = gaps.iter().map(|(r, g)| Ok((id(r)?, *g))).collect::<R<_>>()?;
    Ok(Ok(Imported { revision, created, revised, gaps }))
}

/// Un import sur un brouillon du format d'avant écrit le format du jour, colonne et fichier ensemble (P5-T15b).
#[tokio::test]
async fn ac_p5_t15_import_over_old_draft() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let one = file(vec![cited(R1, "Connexion", false, &[("fr", "Oui.")])?])?;
    assert_eq!(send(&pool, 1, None, &one).await?, done(0, 1, 0, &[])?);
    run(&pool, "UPDATE bot_draft SET format = 2, plan = replace(plan, '\"format\": 3', '\"format\": 2')").await?;
    let two = file(vec![cited(R2, "Règles", false, &[("fr", "Non.")])?])?;
    assert!(send(&pool, 2, Some(0), &two).await?.is_ok());
    let written = "SELECT count(*) FROM bot_draft WHERE format = 3 AND plan LIKE '%\"format\": 3%'";
    assert_eq!(count(&pool, written).await?, 1);
    Ok(())
}

/// Un import, l'annuler, puis le rétablir changent les numéros des blocs, même quand les deux bots se ressemblent : notes et places partent.
#[tokio::test]
async fn ac_p5_t7_undone_import_drops_notes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    for (n, seen, response) in [(1, None, R1), (2, Some(0), R2)] {
        assert!(
            send(&pool, n, seen, &file(vec![cited(response, "Connexion", false, &[("fr", "Oui.")])?])?).await?.is_ok()
        );
    }
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let left = "SELECT (SELECT count(*) FROM bot_layout) + (SELECT count(*) FROM bot_notes)";
    for (n, way) in [(3, Way::Undo), (4, Way::Redo), (5, Way::Undo)] {
        run(&pool, "INSERT INTO bot_notes (block, text) VALUES (2, 'Ici')").await?;
        run(&pool, "INSERT INTO bot_layout (block, x, y) VALUES (2, 8, 8)").await?;
        let mut conn = pool.acquire().await?;
        let [undo, redo] = bot_undo::next(&mut conn).await?;
        let seen = if way == Way::Undo { undo } else { redo }.ok_or("rien à défaire")?;
        let done = bot_undo::step(&mut conn, &editor, op(n)?, (way, seen), at(NOW)?).await?;
        assert!(matches!(done, Outcome::Done { .. }), "{done:?}");
        assert_eq!(count(&pool, left).await?, 0, "{n}");
    }
    Ok(())
}

/// Premier import, sur une base vide : le graphe en attente, les réponses créées sous l'identifiant du fichier, chaque
/// langue à jour, rien en ligne. Le même fichier ne change plus rien, même identifiant ou non.
#[tokio::test]
async fn ac_p5_t3_import_first_content() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let bytes = file(vec![
        cited(R1, "Connexion", false, &[("fr", "Voir [aide](https://aide.example.org/compte/x)."), ("ar", "نص.")])?,
        cited(R2, "Règles", true, &[("en", "Rules."), ("ar", "قواعد.")])?,
    ])?;
    run(&pool, "INSERT INTO bot_layout (block, x, y) VALUES (9, 8, 8)").await?;
    run(&pool, "INSERT INTO bot_notes (block, text) VALUES (9, 'Avant')").await?;
    assert_eq!(send(&pool, 1, None, &bytes).await?, done(0, 2, 0, &[])?);
    // Les places gardées valaient pour d'autres numéros ; le même fichier, renvoyé, ne défait pas les nouvelles.
    let places = "SELECT (SELECT count(*) FROM bot_layout) + (SELECT count(*) FROM bot_notes)";
    assert_eq!(count(&pool, places).await?, 0);
    run(&pool, "INSERT INTO bot_notes (block, text) VALUES (2, 'Après')").await?;
    run(&pool, "INSERT INTO bot_layout (block, x, y) VALUES (2, 8, 8)").await?;
    let pending = draft(&pool).await?;
    assert_eq!((pending.next_block(), pending.next_flow()), (6, 2));
    assert_eq!(pending.graph(), bot_format::read_graph_file(&bytes, &allowed()?)?.draft().graph());
    let mut conn = pool.acquire().await?;
    let first = responses::get(&mut conn, id(R1)?).await?;
    assert_eq!((first.source_lang, first.official, first.owner), (lang("fr")?, false, AgentId::parse(ADMIN)?));
    assert_eq!(first.revisions.iter().map(|r| first.late(r)).collect::<Vec<_>>(), [false, false]);
    assert_eq!(text(&pool, R1, "fr").await?.as_deref(), Some("Voir [aide](https://aide.example.org/compte/x)."));
    // Sans français, l'original est la première langue du fichier ; l'autre la traduit.
    let second = responses::get(&mut conn, id(R2)?).await?;
    assert_eq!((second.source_lang, second.official), (lang("ar")?, true));
    assert_eq!(second.revisions.iter().map(|r| r.source).collect::<Vec<_>>(), [None, Some((lang("ar")?, 1))]);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 0);

    // Double clic : la signature a déjà servi, l'import est rendu tel quel. Même fichier signé de nouveau : pareil.
    assert_eq!(unsigned(&pool, 1, None, &bytes).await?, done(0, 0, 0, &[])?);
    assert_eq!(send(&pool, 2, Some(0), &bytes).await?, done(0, 0, 0, &[])?);
    assert_eq!(count(&pool, "SELECT count(*) FROM response_revisions").await?, 4);
    assert_eq!(count(&pool, places).await?, 2);
    // Le même identifiant pour un autre fichier ne se tait pas.
    let other = file(vec![cited(R1, "Connexion", false, &[("fr", "Autre.")])?])?;
    assert_eq!(send(&pool, 1, Some(0), &other).await?, Err(BotStoreError::Conflict));
    // Audit : nombres et empreinte, jamais de texte.
    let sql = "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.imported' AND details->>'created' = '2'
               AND details->>'revised' = '0' AND details->>'gaps' = '0' AND details->>'content' ~ '^[0-9a-f]{64}$'";
    assert_eq!(count(&pool, sql).await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'response.created'").await?, 2);
    Ok(())
}

/// La langue d'origine réglée pour l'équipe passe avant le français.
#[tokio::test]
async fn ac_p5_t3_import_follows_team_source_lang() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    run(&pool, "UPDATE team_settings SET responses_source_lang = 'en'").await?;
    let texts = [("ar", "نص."), ("en", "Text."), ("fr", "Texte.")];
    let bytes = file(vec![cited(R1, "Login", false, &texts)?, cited(R2, "Règles", false, &[texts[0], texts[2]])?])?;
    assert_eq!(send(&pool, 1, None, &bytes).await?, done(0, 2, 0, &[])?);
    for (response, source) in [(R1, "en"), (R2, "fr")] {
        let found = responses::get(&mut *pool.acquire().await?, id(response)?).await?;
        assert_eq!(found.source_lang, lang(source)?, "{response}");
        assert!(!found.revisions.iter().any(|r| found.late(r)), "{response}");
    }
    Ok(())
}

/// Import sur un bot en ligne : la version ne bouge pas ; la réponse qu'elle cite reçoit des révisions ; une macro
/// qu'elle ne cite pas reste intacte et figure dans les écarts ; les compteurs ne reculent pas.
#[tokio::test]
async fn ac_p5_t3_import_only_pending() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    online(&pool).await?;
    library(&pool, R2, "Macro", &[("fr", "Texte de la macro.")]).await?;
    run(&pool, "UPDATE bot_draft SET next_id = 40, next_flow = 9").await?;
    let live = "SELECT count(*) FROM bot_versions v JOIN bot_live l ON l.version = v.number
                WHERE v.number = 1 AND md5(v.texts) = ";
    let before: String = sqlx::query_scalar("SELECT md5(texts) FROM bot_versions").fetch_one(&pool).await?;
    let bytes = file(vec![
        cited(R1, "Se connecter", true, &[("fr", "Nouveau texte."), ("ar", "نص جديد."), ("en", "New text.")])?,
        cited(R2, "Macro", false, &[("fr", "Autre texte.")])?,
        cited(R3, "Neuve", false, &[("fr", "Réponse neuve.")])?,
    ])?;
    // Révision périmée : rien n'est écrit, la signature reste utilisable.
    assert_eq!(send(&pool, 2, Some(0), &bytes).await?, Err(BotStoreError::Conflict));
    assert_eq!(count(&pool, "SELECT count(*) FROM responses").await?, 2);
    assert_eq!(unsigned(&pool, 2, Some(1), &bytes).await?, done(2, 1, 1, &[(R1, Gap::Title), (R2, Gap::Texts)])?);
    let pending = draft(&pool).await?;
    assert_eq!((pending.revision(), pending.next_block(), pending.next_flow()), (2, 40, 9));
    assert_eq!(count(&pool, &format!("{live}'{before}'")).await?, 1);
    assert_eq!(text(&pool, R1, "fr").await?.as_deref(), Some("Nouveau texte."));
    assert_eq!(text(&pool, R1, "ar").await?.as_deref(), Some("نص جديد."));
    assert_eq!(text(&pool, R1, "en").await?.as_deref(), Some("New text."));
    assert_eq!(text(&pool, R2, "fr").await?.as_deref(), Some("Texte de la macro."));
    let first = responses::get(&mut *pool.acquire().await?, id(R1)?).await?;
    // Marque posée, titre laissé ; traductions réécrites à revoir : nul ne sait quel original le fichier traduisait.
    assert_eq!((first.official, first.title.as_str()), (true, "Connexion"));
    let late: Vec<(&str, bool)> = first.revisions.iter().map(|r| (r.lang.as_str(), first.late(r))).collect();
    assert_eq!(late, [("ar", true), ("en", true), ("fr", false)]);
    // Le geste garde de quoi revenir au graphe d'avant.
    let kept = "SELECT count(*) FROM bot_draft_ops WHERE gesture = 'import' AND previous LIKE '%Autre%'";
    assert_eq!(count(&pool, kept).await?, 1);
    // Rejoué : ce qui diffère encore du fichier, sans rien écrire.
    let revisions = count(&pool, "SELECT count(*) FROM response_revisions").await?;
    let again = done(2, 0, 0, &[(R1, Gap::Title), (R2, Gap::Texts)])?;
    assert_eq!(unsigned(&pool, 2, Some(1), &bytes).await?, again);
    assert_eq!(send(&pool, 3, Some(2), &bytes).await?, again);
    assert_eq!(count(&pool, "SELECT count(*) FROM response_revisions").await?, revisions);
    Ok(())
}

/// Ce que l'import ne règle pas seul, code par code ; rien n'est retiré ni réécrit à cause d'un écart.
#[tokio::test]
async fn ac_p5_t3_import_lists_gaps() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    online(&pool).await?;
    let one = |official, texts: &[(&str, &str)]| -> R<Vec<u8>> { file(vec![cited(R1, "Connexion", official, texts)?]) };
    let same = [("fr", "Texte."), ("ar", "نص.")];
    run(&pool, "UPDATE responses SET official = true").await?;
    // La marque ne se retire pas par un fichier.
    assert_eq!(send(&pool, 2, Some(1), &one(false, &same)?).await?, done(2, 0, 0, &[(R1, Gap::Official)])?);
    // Une langue de la bibliothèque absente du fichier reste.
    let french = one(true, &[("fr", "Texte.")])?;
    assert_eq!(send(&pool, 3, Some(2), &french).await?, done(2, 0, 0, &[(R1, Gap::Texts)])?);
    assert_eq!(text(&pool, R1, "ar").await?.as_deref(), Some("نص."));
    // Sans texte : rien à comparer ni à créer.
    let empty = file(vec![cited(R1, "Connexion", true, &[])?, cited(R3, "Neuve", false, &[])?])?;
    let gaps = [(R1, Gap::Empty), (R3, Gap::Empty)];
    assert_eq!(send(&pool, 4, Some(2), &empty).await?, done(3, 0, 0, &gaps)?);
    assert_eq!(count(&pool, "SELECT count(*) FROM responses").await?, 1);
    // Texte d'email distinct gardé, et signalé : le fichier ne le porte pas.
    run(&pool, "UPDATE response_revisions SET email_body = 'Bonjour.', email_links = '[]' WHERE lang = 'fr'").await?;
    run(&pool, "UPDATE responses SET official = false, after_action = true").await?;
    assert_eq!(send(&pool, 5, Some(3), &one(true, &same)?).await?, done(4, 0, 1, &[(R1, Gap::Email)])?);
    // « Après action » (P6-T2b3) : l'import ne la retire pas.
    assert_eq!(count(&pool, "SELECT count(*) FROM responses WHERE official AND after_action").await?, 1);
    let changed = one(true, &[("fr", "Neuf."), ("ar", "نص.")])?;
    assert_eq!(send(&pool, 6, Some(4), &changed).await?, done(4, 0, 1, &[(R1, Gap::Email)])?);
    let first = responses::get(&mut *pool.acquire().await?, id(R1)?).await?;
    let french = first.original().ok_or("original")?;
    assert_eq!(french.translation.email().map(ResponseText::authored).as_deref(), Some("Bonjour."));
    // Rejoué : l'écart est redit.
    assert_eq!(unsigned(&pool, 6, Some(4), &changed).await?, done(4, 0, 0, &[(R1, Gap::Email)])?);
    // Archivée ou réservée aux agents : pas touchée.
    for (sql, gap) in [
        ("UPDATE responses SET archived_at = now()", Gap::Archived),
        ("UPDATE responses SET archived_at = NULL, scope = 'agents'", Gap::AgentsOnly),
    ] {
        run(&pool, sql).await?;
        let (n, bytes) = (if gap == Gap::Archived { 7 } else { 8 }, one(true, &[("fr", "Encore.")])?);
        assert_eq!(send(&pool, n, Some(4), &bytes).await?, done(4, 0, 0, &[(R1, gap)])?);
    }
    assert_eq!(text(&pool, R1, "fr").await?.as_deref(), Some("Neuf."));
    Ok(())
}

/// Original dans une autre langue que le français : une traduction réécrite cite sa dernière révision, neuve ou non.
#[tokio::test]
async fn ac_p5_t3_import_revises_from_arabic_original() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    online(&pool).await?;
    run(&pool, "UPDATE response_revisions SET source_fr_revision = NULL WHERE lang = 'ar'").await?;
    run(&pool, "UPDATE response_revisions SET origin_lang = 'ar', origin_revision = 1 WHERE lang = 'fr'").await?;
    run(&pool, "UPDATE responses SET source_lang = 'ar'").await?;
    for (n, texts, french) in [
        (2, [("ar", "نص جديد."), ("fr", "Neuf.")], (2, Some((lang("ar")?, 2)))),
        (3, [("ar", "نص جديد."), ("fr", "Encore.")], (3, Some((lang("ar")?, 2)))),
    ] {
        let bytes = file(vec![cited(R1, "Connexion", false, &texts)?])?;
        let expected = if n == 2 { 1 } else { 2 };
        assert_eq!(send(&pool, n, Some(expected), &bytes).await?, done(2, 0, 1, &[])?);
        let found = responses::get(&mut *pool.acquire().await?, id(R1)?).await?;
        let seen: Vec<_> = found.revisions.iter().map(|r| (r.revision, r.source)).collect();
        assert_eq!(seen, [(2, None), french]);
        assert!(found.revisions.iter().all(|r| found.late(r) == (r.lang == lang("fr").unwrap_or(r.lang))));
    }
    // Une ligne d'audit par réponse, avec le nombre de langues.
    let sql = "SELECT string_agg(details->>'languages', ',' ORDER BY seq) FROM audit.audit_log
               WHERE action = 'response.revised'";
    let kept: String = sqlx::query_scalar(sql).fetch_one(&pool).await?;
    assert_eq!(kept, "2,1");
    Ok(())
}

/// Clé d'accès : absente, d'un autre fichier, ou pendant le blocage de 24 heures, rien ne s'écrit ; le droit D22 est
/// relu en base.
#[tokio::test]
async fn ac_p5_t3_import_needs_key_for_this_file() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let bytes = file(vec![cited(R1, "Connexion", false, &[("fr", "Texte.")])?])?;
    let other = file(vec![cited(R1, "Connexion", false, &[("fr", "Autre.")])?])?;
    sign(&pool, ReauthPurpose::BotImport(FileDigest::of(&other))).await?;
    assert_eq!(unsigned(&pool, 1, None, &bytes).await?, Err(BotStoreError::KeyRequired));
    sign(&pool, ReauthPurpose::BotExport(ExportOf::Pending)).await?;
    assert_eq!(unsigned(&pool, 1, None, &bytes).await?, Err(BotStoreError::KeyRequired));
    run(&pool, &format!("UPDATE agents SET security_changed_at = to_timestamp({NOW} / 1000000 - 60)")).await?;
    assert_eq!(send(&pool, 1, None, &bytes).await?, Err(BotStoreError::KeyLocked));
    run(
        &pool,
        &format!("UPDATE agents SET security_changed_at = to_timestamp(0), role = 'agent' WHERE id = '{ADMIN}'"),
    )
    .await?;
    assert_eq!(send(&pool, 1, None, &bytes).await?, Err(BotStoreError::Denied));
    let written = "SELECT (SELECT count(*) FROM bot_draft) + (SELECT count(*) FROM responses)
                   + (SELECT count(*) FROM audit.audit_log)";
    assert_eq!(count(&pool, written).await?, 0);
    Ok(())
}

/// Refusé en bloc : fichier mal formé, lien hors de la liste, trop de langues dans une réponse ; et tout autre fichier
/// que l'exemple sur le site d'essai. Le format 1 s'importe.
#[tokio::test]
async fn ac_p5_t3_import_refused_whole() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    online(&pool).await?;
    let good = file(vec![
        cited(R0, "Neuve", false, &[("fr", "Réponse neuve.")])?,
        cited(R1, "Connexion", false, &[("fr", "Texte."), ("en", "Text.")])?,
    ])?;
    let elsewhere = String::from_utf8(good.clone())?.replace("Réponse neuve.", "[x](https://autre.example.org/y)");
    let sent = send(&pool, 2, Some(1), elsewhere.as_bytes()).await?;
    assert!(matches!(sent, Err(BotStoreError::File(FormatError::Response(_)))), "{sent:?}");
    let sent = send(&pool, 2, Some(1), b"{").await?;
    assert!(matches!(sent, Err(BotStoreError::File(FormatError::Syntax { .. }))), "{sent:?}");
    // Un numéro énorme épuiserait les compteurs, qui ne reculent jamais.
    let max = limits::BOT_FILE_ID_MAX;
    for (id, sent) in [(max, Err(BotStoreError::File(FormatError::Ids))), (max - 1, done(2, 0, 0, &[])?)] {
        let far = String::from_utf8(file(vec![cited(R1, "Connexion", false, &[("fr", "Texte."), ("ar", "نص.")])?])?)?;
        let far =
            far.replace("\"id\": 4,", &format!("\"id\": {id},")).replace("\"next\": 4", &format!("\"next\": {id}"));
        assert_eq!(send(&pool, 9, Some(1), far.as_bytes()).await?, sent, "{id}");
    }
    // La dernière langue de trop annule aussi la réponse déjà créée.
    run(
        &pool,
        &format!(
            "INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at, source_fr_revision)
             SELECT '{R1}', chr(113 + n / 26) || chr(97 + n % 26), 1, 'x', '{OTHER}', now(), 1
             FROM generate_series(1, {}) n",
            limits::RESPONSE_LANGUAGES_MAX - 2
        ),
    )
    .await?;
    assert_eq!(
        send(&pool, 2, Some(2), &good).await?,
        Err(BotStoreError::Response(responses::ResponsesError::TooManyLanguages))
    );
    assert_eq!(draft(&pool).await?.revision(), 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM responses").await?, 1);
    Ok(())
}

/// Une réponse peut atteindre exactement le nombre de langues permis.
#[tokio::test]
async fn ac_p5_t3_import_fills_last_language() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    online(&pool).await?;
    run(
        &pool,
        &format!(
            "INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at, source_fr_revision)
             SELECT '{R1}', chr(113 + n / 26) || chr(97 + n % 26), 1, 'x', '{OTHER}', now(), 1
             FROM generate_series(1, {}) n",
            limits::RESPONSE_LANGUAGES_MAX - 3
        ),
    )
    .await?;
    let last = file(vec![cited(R1, "Connexion", false, &[("fr", "Texte."), ("en", "Text.")])?])?;
    let sent = send(&pool, 2, Some(1), &last).await??;
    assert_eq!((sent.created, sent.revised), (0, 1));
    assert_eq!(text(&pool, R1, "en").await?.as_deref(), Some("Text."));
    let langs = count(&pool, "SELECT count(DISTINCT lang) FROM response_revisions").await?;
    assert_eq!(langs, i64::try_from(limits::RESPONSE_LANGUAGES_MAX)?);
    Ok(())
}

/// V1 : un import ne dispense pas de la deuxième personne. Une réponse que le fichier marque « procédure officielle »,
/// créée ou déjà en ligne, demande l'accord à la mise en ligne ; une réponse neuve sans marque, non.
#[tokio::test]
async fn ac_p5_t3_imported_official_needs_second_person() -> R {
    let same: &[(&str, &str)] = &[("fr", "Texte."), ("ar", "نص.")];
    let new: &[(&str, &str)] = &[("fr", "Neuve.")];
    for (cites, sent, needed) in [
        (vec![cited(R1, "Connexion", true, same)?], (0, 1), true),
        (vec![cited(R1, "Connexion", false, same)?, cited(R3, "Neuve", true, new)?], (1, 0), true),
        (vec![cited(R1, "Connexion", false, same)?, cited(R3, "Neuve", false, new)?], (1, 0), false),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        online(&pool).await?;
        assert_eq!(send(&pool, 2, Some(1), &file(cites)?).await?, done(2, sent.0, sent.1, &[])?);
        let by = can_publish_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
        let mut conn = pool.acquire().await?;
        let served = vec![lang("fr")?];
        let seen = bot_review::review(&mut conn, &served, &allowed()?).await?;
        sign(&pool, ReauthPurpose::BotPublish(seen.digest.ok_or("pas prêt")?)).await?;
        let session = SessionHash::of_token(&SESSION);
        let key = BotKey { session: &session, token: &TOKEN };
        let ask = Publish { op: op(3)?, served, seen, note: Message::parse("Essai.")? };
        let rules = Rules { allowed: &allowed()?, second: SecondPersonPolicy::Risky };
        let published = bot_review::publish(&mut conn, &by, key, ask, rules, at(NOW)?).await;
        assert_eq!(published, if needed { Err(BotStoreError::NeedsApproval) } else { Ok(2) });
    }
    Ok(())
}

/// Double envoi simultané du même import : un seul effet, et les deux réponses disent le succès.
#[tokio::test]
async fn ac_p5_t3_import_sent_twice_at_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let bytes = file(vec![cited(R1, "Connexion", false, &[("fr", "Texte.")])?])?;
    sign(&pool, ReauthPurpose::BotImport(FileDigest::of(&bytes))).await?;
    let (one, two) = tokio::join!(unsigned(&pool, 1, None, &bytes), unsigned(&pool, 1, None, &bytes));
    let created: Vec<usize> = [one??, two??].iter().map(|i| i.created).collect();
    assert!(created == [1, 0] || created == [0, 1], "{created:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft_ops").await?, 1);
    Ok(())
}

/// Export des changements en attente : le fichier se réimporte tel quel ; chaque langue de la bibliothèque y est, sauf
/// pour une réponse que le bot ne peut pas montrer. Noté à l'audit.
#[tokio::test]
async fn ac_p5_t3_export_pending_reimports() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    online(&pool).await?;
    let bytes = exported(&pool, ExportOf::Pending, ExportOf::Pending).await??;
    let read = bot_format::read_graph_file(&bytes, &allowed()?)?;
    assert_eq!(read.responses(), [cited(R1, "Connexion", false, &[("ar", "نص."), ("fr", "Texte.")])?]);
    assert_eq!(send(&pool, 2, Some(1), &bytes).await?, done(1, 0, 0, &[])?);
    for sql in ["UPDATE responses SET scope = 'agents'", "UPDATE responses SET scope = 'public', archived_at = now()"] {
        run(&pool, sql).await?;
        let hidden = exported(&pool, ExportOf::Pending, ExportOf::Pending).await??;
        let read = bot_format::read_graph_file(&hidden, &allowed()?)?;
        // Ni texte ni titre : tous deux sont internes.
        assert_eq!(read.responses(), [cited(R1, "Réponse non exportée", false, &[])?], "{sql}");
    }
    let sql = "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.exported' AND details = '{}'";
    assert_eq!(count(&pool, sql).await?, 3);
    // Une réponse citée qui n'existe pas : refus dit, sans audit ni signature consommée.
    let missing = file(vec![cited(R3, "Neuve", false, &[])?])?;
    send(&pool, 4, Some(1), &missing).await??;
    assert_eq!(exported(&pool, ExportOf::Pending, ExportOf::Pending).await?, Err(BotStoreError::UnknownResponse));
    assert_eq!(count(&pool, sql).await?, 3);
    Ok(())
}

/// Une réponse que quelqu'un rend interne pendant l'export : l'export attend, puis sort sans son texte ni son titre.
#[tokio::test]
async fn ac_p5_t3_export_waits_for_response_change() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    online(&pool).await?;
    let mut hold = pool.begin().await?;
    sqlx::query("UPDATE responses SET scope = 'agents'").execute(&mut *hold).await?;
    let commit = async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        hold.commit().await
    };
    let (sent, held) = tokio::join!(exported(&pool, ExportOf::Pending, ExportOf::Pending), commit);
    held?;
    let read = bot_format::read_graph_file(&sent??, &allowed()?)?;
    assert_eq!(read.responses(), [cited(R1, "Réponse non exportée", false, &[])?]);
    Ok(())
}

/// Export d'une version : les octets mis en ligne, avec sa propre signature ; une ligne réécrite en base est refusée.
#[tokio::test]
async fn ac_p5_t3_export_version_exact() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    assert_eq!(exported(&pool, ExportOf::Pending, ExportOf::Pending).await?, Err(BotStoreError::NoDraft));
    let first = ExportOf::Version(1);
    assert_eq!(exported(&pool, first, first).await?, Err(BotStoreError::NoVersion));
    run(&pool, "DELETE FROM agents").await?;
    online(&pool).await?;
    let kept: String = sqlx::query_scalar("SELECT texts FROM bot_versions").fetch_one(&pool).await?;
    assert_eq!(exported(&pool, first, first).await?, Ok(kept.into_bytes()));
    let sql = "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.exported' AND details = '{\"version\": 1}'";
    assert_eq!(count(&pool, sql).await?, 1);
    for signed in [ExportOf::Pending, ExportOf::Version(2)] {
        assert_eq!(exported(&pool, signed, first).await?, Err(BotStoreError::KeyRequired), "{signed:?}");
    }
    // L'enregistrement réécrit (la note), puis les textes seuls, puis avec l'empreinte du contenu : jamais rendus.
    run(&pool, "UPDATE bot_versions SET note = note || '.'").await?;
    assert_eq!(exported(&pool, first, first).await?, Err(BotStoreError::Corrupt));
    run(&pool, "UPDATE bot_versions SET note = left(note, -1)").await?;
    assert!(exported(&pool, first, first).await?.is_ok());
    run(&pool, "UPDATE bot_versions SET texts = replace(texts, 'Texte.', 'Faux.')").await?;
    assert_eq!(exported(&pool, first, first).await?, Err(BotStoreError::Corrupt));
    run(&pool, "UPDATE bot_versions SET content_digest = sha256(convert_to('waqf-bot-content/format-3' || chr(10) || array_to_string(languages, ',') || ',' || chr(10) || texts, 'UTF8'))").await?;
    assert_eq!(exported(&pool, first, first).await?, Err(BotStoreError::Corrupt));
    Ok(())
}
