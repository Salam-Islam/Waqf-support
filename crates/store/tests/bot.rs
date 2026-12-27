//! P5-T3a : stockage du bot (BOT §5) : pointeur unique créé arrêté, versions en ajout seul, changements en attente
//! avec révision, gestes rejoués sans second effet, auteurs gardés. Textes inventés.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphOp, GraphOpError,
};
use domain::bot::{Label, Message, Texts};
use domain::role::Role;
use domain::{AgentId, BotOpId, Locale, Timestamp, limits};
use sqlx::PgPool;
use store::bot::{self, BotStoreError, Live};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const KB2: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

async fn editor(pool: &PgPool, id: &str) -> R<CanEditBot> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', 'agent')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(id)?, Role::KbEditor)?)?)
}

/// Le petit graphe, avec des compteurs plus loin que ses blocs (des identifiants ont déjà été retirés).
fn plan() -> R<GraphDraft> {
    let small = testkit::bot::small("0193b5f0-0000-7000-8000-0000000000a1")?;
    Ok(GraphDraft::new(small.graph().clone(), 0, 9, 5)?)
}

fn rename(draft: &GraphDraft, text: &str) -> R<GraphOp> {
    testkit::bot::relabel(draft, 2, 0, text)
}

/// Le Début mène au bloc `to`.
fn link(to: u32) -> R<GraphOp> {
    Ok(GraphOp::Link { from: BlockId::new(1)?, exit: 0, to: Some(BlockId::new(to)?) })
}

#[tokio::test]
async fn ac_p5_t3_single_pointer_initially_stopped() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: None });
    assert_eq!(bot::draft(&mut conn).await?, None);
    // Une seule ligne, jamais en marche sans version ; l'application ne crée ni ne supprime de pointeur.
    for sql in ["INSERT INTO bot_live (id, state) VALUES (2, 'stopped')", "DELETE FROM bot_live"] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, Some(INSUFFICIENT_PRIVILEGE.to_string()), "{sql}");
    }
    let running = "UPDATE bot_live SET state = 'running'";
    assert_eq!(as_role(&mut conn, "app_rw", running).await?, Some(CHECK_VIOLATION.to_string()));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(count, 1);
    // Une version en marche se relit en marche.
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, created_at)
         VALUES (1, 'first', '{fr}', '{}', '{}', sha256('a'), sha256('b'), now())",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = 1, state = 'running'").execute(&pool).await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Running { version: 1 });
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&pool).await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(1) });
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_version_append_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    let insert = "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
                  VALUES (2, 'publish', '{fr}', '{}', '{}', sha256('a'), sha256('b'), '0190a8f0-0000-7000-8000-00000000000a', now())";
    assert_eq!(as_role(&mut conn, "app_rw", insert).await?, None);
    for sql in
        ["UPDATE bot_versions SET note = 'autre'", "UPDATE bot_versions SET texts = '{}'", "DELETE FROM bot_versions"]
    {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, Some(INSUFFICIENT_PRIVILEGE.to_string()), "{sql}");
    }
    // La première version vient du serveur, sans auteur ; une autre a un auteur.
    let first = "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
                 VALUES (3, 'first', '{fr}', '{}', '{}', sha256('a'), sha256('b'), '0190a8f0-0000-7000-8000-00000000000a', now())";
    assert_eq!(as_role(&mut conn, "app_rw", first).await?, Some(CHECK_VIOLATION.to_string()));
    let all: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_versions").fetch_one(&pool).await?;
    assert_eq!(all, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_draft_saved_with_revision() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    let started = bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?;
    assert_eq!(started, plan()?);
    // Relu à l'identique, prochain identifiant compris (jamais rendu après un retrait).
    assert_eq!(bot::draft(&mut conn).await?, Some(plan()?));
    let renamed = bot::apply(&mut conn, &kb, op(2)?, 0, rename(&started, "Se connecter")?, now()?).await?;
    assert_eq!(renamed.revision(), 1);
    assert_eq!(bot::draft(&mut conn).await?, Some(renamed.clone()));
    let added = GraphOp::NewBlock { flow: FlowId::new(1)?, kind: BlockKind::Team };
    let grown = bot::apply(&mut conn, &kb, op(3)?, 1, added, now()?).await?;
    assert_eq!((grown.next_block(), grown.next_flow()), (10, 5));
    assert_eq!(bot::draft(&mut conn).await?.map(|d| (d.next_block(), d.next_flow())), Some((10, 5)));
    // Révision périmée : rien n'est écrasé. Geste refusé par le domaine : rien n'est écrit.
    assert_eq!(
        bot::apply(&mut conn, &kb, op(4)?, 1, rename(&grown, "Autre")?, now()?).await,
        Err(BotStoreError::Conflict)
    );
    let unknown = GraphOp::RemoveBlock { id: BlockId::new(77)? };
    assert_eq!(
        bot::apply(&mut conn, &kb, op(5)?, 2, unknown, now()?).await,
        Err(BotStoreError::Edit(GraphOpError::Unknown))
    );
    assert_eq!(bot::draft(&mut conn).await?, Some(grown));
    let ops: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft_ops").fetch_one(&pool).await?;
    assert_eq!(ops, 3);
    // On ne repart pas de zéro quand des changements existent.
    assert_eq!(bot::start(&mut conn, &kb, op(6)?, &plan()?, now()?).await, Err(BotStoreError::Started));
    // Les gestes ne portent que code et cible.
    let codes: Vec<(String, Option<i64>)> =
        sqlx::query_as("SELECT gesture, target FROM bot_draft_ops ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(
        codes,
        [("start".to_owned(), None), ("set_block".to_owned(), Some(2)), ("new_block".to_owned(), Some(1))]
    );
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_replayed_operation_no_second_effect() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?;
    assert_eq!(bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?, plan()?);
    let once = bot::apply(&mut conn, &kb, op(2)?, 0, link(3)?, now()?).await?;
    // Rejoué avec la révision d'origine (double clic, renvoi après coupure) : le résultat déjà écrit, pas un second geste.
    let again = bot::apply(&mut conn, &kb, op(2)?, 0, link(3)?, now()?).await?;
    assert_eq!(again, once);
    assert_eq!(bot::draft(&mut conn).await?, Some(once.clone()));
    // L'éditeur le demande avant de décider : fait par elle, jamais par une autre, ni un geste inconnu.
    let other = editor(&pool, KB2).await?;
    assert!(bot::is_done(&mut conn, &kb, op(2)?).await?);
    assert!(!bot::is_done(&mut conn, &other, op(2)?).await?);
    assert!(!bot::is_done(&mut conn, &kb, op(3)?).await?);
    let ops: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft_ops").fetch_one(&pool).await?;
    assert_eq!(ops, 2);
    // Le même identifiant pour un autre geste, une autre cible ou un autre auteur n'est pas un rejeu.
    for (who, edit) in [
        (&kb, GraphOp::RemoveBlock { id: BlockId::new(1)? }),
        (&kb, GraphOp::Link { from: BlockId::new(2)?, exit: 0, to: None }),
        (&other, link(3)?),
    ] {
        assert_eq!(bot::apply(&mut conn, who, op(2)?, 1, edit, now()?).await, Err(BotStoreError::Conflict));
    }
    assert_eq!(bot::start(&mut conn, &kb, op(2)?, &plan()?, now()?).await, Err(BotStoreError::Conflict));
    assert_eq!(bot::draft(&mut conn).await?, Some(once));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_gesture_log_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?;
    // Journal rempli jusqu'à un geste de la limite : le dernier passe, le suivant est refusé sans écriture.
    sqlx::query(
        "INSERT INTO bot_draft_ops (op_id, revision, gesture, author_id, created_at)
         SELECT uuidv7(), 0, 'set_block', $1::uuid, now() FROM generate_series(1, $2)",
    )
    .bind(KB)
    .bind(i32::try_from(limits::BOT_DRAFT_OPS_MAX)? - 2)
    .execute(&pool)
    .await?;
    let last = bot::apply(&mut conn, &kb, op(2)?, 0, rename(&plan()?, "Dernier")?, now()?).await?;
    let refused = bot::apply(&mut conn, &kb, op(3)?, 1, rename(&plan()?, "De trop")?, now()?).await;
    assert_eq!(refused, Err(BotStoreError::TooManyGestures));
    assert_eq!(bot::draft(&mut conn).await?, Some(last));
    let ops: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft_ops").fetch_one(&pool).await?;
    assert_eq!(ops, i64::try_from(limits::BOT_DRAFT_OPS_MAX)?);
    // La sorte de geste n'est qu'un mot court en minuscules.
    let bad = "INSERT INTO bot_draft_ops (op_id, revision, gesture, author_id, created_at)
               VALUES (uuidv7(), 0, 'Texte libre', '0190a8f0-0000-7000-8000-00000000000a', now())";
    assert_eq!(common::as_role(&mut conn, "app_rw", bad).await?, Some(CHECK_VIOLATION.to_string()));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_all_authors_kept() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let first = editor(&pool, KB).await?;
    let second = editor(&pool, KB2).await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &first, op(1)?, &plan()?, now()?).await?;
    let total = u32::try_from(limits::BOT_UNDO_MAX)? + 10;
    for n in 0..total {
        let who = if n == 0 { &second } else { &first };
        let text = if n % 2 == 0 { "Pair" } else { "Impair" };
        bot::apply(&mut conn, who, op(n + 2)?, u64::from(n), rename(&plan()?, text)?, now()?).await?;
    }
    assert_eq!(bot::authors(&mut conn).await?, [AgentId::parse(KB)?, AgentId::parse(KB2)?]);
    // Le plan d'avant n'est gardé que pour les derniers gestes.
    let kept: i64 = sqlx::query_scalar("SELECT count(previous) FROM bot_draft_ops").fetch_one(&pool).await?;
    assert_eq!(kept, i64::try_from(limits::BOT_UNDO_MAX)?);
    let undo = i64::try_from(limits::BOT_UNDO_MAX)?;
    let last: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM bot_draft_ops WHERE previous IS NOT NULL AND id > (SELECT max(id) - $1 FROM bot_draft_ops)",
    )
    .bind(undo)
    .fetch_one(&pool)
    .await?;
    assert_eq!(last, undo);
    Ok(())
}

/// Un graphe aux limites de forme : 600 blocs en quatre parcours, presque tous à neuf boutons, textes au plus long.
fn at_limits(langs: &[&str]) -> R<GraphDraft> {
    let langs = langs.iter().map(|l| Locale::parse(l)).collect::<Result<Vec<_>, _>>()?;
    // Chaque langue dans son écriture, en caractères de deux octets.
    let letter = |l: &Locale| if l.as_str() == "ar" { "ع" } else { "é" };
    let texts = |l: &Locale| Ok((*l, Message::parse(&letter(l).repeat(limits::BOT_MESSAGE_MAX_CHARS))?));
    let text = Texts::new(langs.iter().map(texts).collect::<R<Vec<_>>>()?)?;
    let labels = |l: &Locale| Ok((*l, Label::parse(&letter(l).repeat(limits::BOT_LABEL_MAX_CHARS))?));
    let label = Texts::new(langs.iter().map(labels).collect::<R<Vec<_>>>()?)?;
    let buttons = vec![Button { label, next: None }; limits::BOT_BUTTONS_MAX];
    let mut flows = Vec::new();
    let per_flow = u32::try_from(limits::BOT_FLOW_BLOCKS_MAX)?;
    for f in 0..u32::try_from(limits::BOT_BLOCKS_MAX)? / per_flow {
        let mut blocks = vec![Block { id: BlockId::new(f * per_flow + 1)?, kind: BlockKind::Start { next: None } }];
        for n in 2..=per_flow {
            let kind = BlockKind::Buttons { text: text.clone(), buttons: buttons.clone() };
            blocks.push(Block { id: BlockId::new(f * per_flow + n)?, kind });
        }
        let kind = if f == 0 { FlowKind::Default } else { FlowKind::Sub { exits: vec![Label::parse("Fin")?] } };
        flows.push(Flow { id: FlowId::new(f + 1)?, name: Label::parse("Parcours")?, kind, blocks });
    }
    let next = u32::try_from(flows.len())? + 1;
    Ok(GraphDraft::new(Graph::new(flows)?, 0, u32::try_from(limits::BOT_BLOCKS_MAX)? + 1, next)?)
}

/// Le plus grand graphe permis, en français, arabe et anglais, s'enregistre, se relit à l'identique et se modifie ;
/// plan d'avant compris.
#[tokio::test]
async fn ac_p5_t3_graph_at_limits_is_stored() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    let big = at_limits(&["fr", "ar", "en"])?;
    bot::start(&mut conn, &kb, op(1)?, &big, now()?).await?;
    assert_eq!(bot::draft(&mut conn).await?.as_ref(), Some(&big));
    let next = bot::apply(&mut conn, &kb, op(2)?, 0, rename(&big, "Court")?, now()?).await?;
    assert_eq!(bot::draft(&mut conn).await?, Some(next));
    Ok(())
}

/// Au-delà de la limite de taille (douze langues pleines) : refusé au départ comme à un geste, rien n'est perdu.
#[tokio::test]
async fn ac_p5_t3_draft_size_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    let big = at_limits(&["fr", "ar", "en", "es", "de", "it", "pt", "nl", "tr", "id", "ms", "sq"])?;
    assert_eq!(bot::start(&mut conn, &kb, op(1)?, &big, now()?).await, Err(BotStoreError::TooLarge));
    assert_eq!(bot::draft(&mut conn).await?, None);
    Ok(())
}

/// Brouillon : le graphe et ses deux compteurs se relisent à l'identique, même après le retrait du bloc et
/// du parcours les plus récents (identifiants jamais rendus) ; un autre format ou un compteur en retard est illisible.
#[tokio::test]
async fn ac_p5_t3_graph_draft_roundtrip() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    // La révision donnée ne compte pas : un départ est toujours à la révision 0.
    let given = GraphDraft::new(plan()?.graph().clone(), 7, 9, 5)?;
    assert_eq!(bot::start(&mut conn, &kb, op(1)?, &given, now()?).await?, plan()?);
    let sub = FlowKind::Sub { exits: vec![Label::parse("Fin")?] };
    for (n, gesture) in [
        GraphOp::NewFlow { name: Label::parse("Horaires")?, kind: sub },
        GraphOp::RemoveFlow { id: FlowId::new(5)? },
        GraphOp::NewBlock { flow: FlowId::new(1)?, kind: BlockKind::Team },
        GraphOp::RemoveBlock { id: BlockId::new(10)? },
    ]
    .into_iter()
    .enumerate()
    {
        let n = u32::try_from(n)?;
        let done = bot::apply(&mut conn, &kb, op(n + 2)?, u64::from(n), gesture, now()?).await?;
        assert_eq!(bot::draft(&mut conn).await?, Some(done));
    }
    let left = bot::draft(&mut conn).await?.ok_or("brouillon")?;
    assert_eq!((left.next_block(), left.next_flow(), left.revision()), (11, 6, 4));
    assert_eq!(left.graph(), plan()?.graph());
    let targets: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT target FROM bot_draft_ops ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(targets, [None, None, Some(5), Some(1), Some(10)]);
    for (sql, back) in [
        ("UPDATE bot_draft SET next_id = 4", "UPDATE bot_draft SET next_id = 11"),
        ("UPDATE bot_draft SET next_flow = 1", "UPDATE bot_draft SET next_flow = 6"),
        ("UPDATE bot_draft SET format = 4", "UPDATE bot_draft SET format = 3"),
    ] {
        sqlx::query(sql).execute(&pool).await?;
        assert_eq!(bot::draft(&mut conn).await, Err(BotStoreError::Corrupt), "{sql}");
        sqlx::query(back).execute(&pool).await?;
    }
    assert_eq!(bot::draft(&mut conn).await?, Some(left));
    let old = "UPDATE bot_draft SET format = 1";
    assert_eq!(as_role(&mut conn, "app_rw", old).await?, Some(CHECK_VIOLATION.to_string()));
    Ok(())
}

/// Un brouillon du format d'avant (P5-T15b) se relit : son identifiant demandé est devenu une question à écrire ; le premier
/// geste le réécrit au format du jour, colonne et fichier ensemble.
#[tokio::test]
async fn ac_p5_t15_old_draft_rewritten_by_next_gesture() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?;
    let plan = r#"{"format":2,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},
        {"id":2,"type":"ask_id","prompt":"numero","received":3,"skipped":null},{"id":3,"type":"team"}]}],"responses":[]}"#;
    sqlx::query("UPDATE bot_draft SET format = 2, plan = $1").bind(plan).execute(&pool).await?;
    let read = bot::draft(&mut conn).await?.ok_or("brouillon")?;
    let asks =
        |draft: &GraphDraft| draft.graph().flows().iter().flat_map(|f| &f.blocks).filter(|b| b.kind.asks()).count();
    assert_eq!(asks(&read), 1);
    let link = GraphOp::Link { from: BlockId::new(2)?, exit: 1, to: Some(BlockId::new(3)?) };
    let done = bot::apply(&mut conn, &kb, op(2)?, 0, link, now()?).await?;
    assert_eq!((asks(&done), bot::draft(&mut conn).await?), (1, Some(done)));
    let stored: (i32, bool) =
        sqlx::query_as("SELECT format, starts_with(plan, E'{\\n  \"format\": 3,') FROM bot_draft")
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, (3, true));
    Ok(())
}

/// Une restauration n'est acceptée que de la pile d'annulation du serveur (P5-T6), jamais d'une requête.
#[tokio::test]
async fn ac_p5_t3_restore_gesture_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?;
    let block = Block { id: BlockId::new(8)?, kind: BlockKind::Team };
    let flow = Flow {
        id: FlowId::new(4)?,
        name: Label::parse("Ancien")?,
        kind: FlowKind::Sub { exits: vec![Label::parse("Fin")?] },
        blocks: vec![Block { id: BlockId::new(7)?, kind: BlockKind::Start { next: None } }],
    };
    let one = FlowId::new(1)?;
    for restore in [
        GraphOp::RestoreBlock { flow: one, at: 1, block, relink: vec![], instead: None },
        GraphOp::RestoreFlow { at: 1, flow },
        GraphOp::RestoreExit { flow: one, at: 0, name: Label::parse("Fin")?, relink: vec![] },
    ] {
        assert_eq!(bot::apply(&mut conn, &kb, op(2)?, 0, restore, now()?).await, Err(BotStoreError::Restore));
    }
    assert_eq!(bot::draft(&mut conn).await?, Some(plan()?));
    Ok(())
}
