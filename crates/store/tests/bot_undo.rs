//! P5-T7c : annuler et rétablir les gestes du bot (BOT §17, AC-BOT-24). Textes inventés.

use std::collections::BTreeMap;

use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::{BlockId, BlockKind, GraphDraft, GraphOp};
use domain::bot::note::BlockNote;
use domain::role::Role;
use domain::{AgentId, BotOpId, Timestamp, limits};
use sqlx::PgPool;
use store::bot::{self, BotStoreError};
use store::bot_layout::{self, Offset};
use store::bot_notes;
use store::bot_undo::{self, Outcome, Way};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const KB2: &str = "0190a8f0-0000-7000-8000-00000000000b";

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_796_205_600_000_000)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

async fn editor(pool: &PgPool, id: &str) -> R<CanEditBot> {
    let sql =
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', 'agent')";
    sqlx::query(sql).bind(id).execute(pool).await?;
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(id)?, Role::KbEditor)?)?)
}

fn plan() -> R<GraphDraft> {
    let small = testkit::bot::small("0193b5f0-0000-7000-8000-0000000000a1")?;
    Ok(GraphDraft::new(small.graph().clone(), 0, 9, 5)?)
}

/// La base, le bot de départ, et de quoi écrire un geste après l'autre.
struct Bench {
    pool: PgPool,
    _db: testkit::db::TestDb,
    n: u32,
}

impl Bench {
    async fn new() -> R<(Self, CanEditBot)> {
        let (pool, db) = testkit::db::fresh().await?;
        let kb = editor(&pool, KB).await?;
        bot::start(&mut *pool.acquire().await?, &kb, op(1)?, &plan()?, now()?).await?;
        Ok((Self { pool, _db: db, n: 1 }, kb))
    }

    async fn draft(&self) -> R<GraphDraft> {
        Ok(bot::draft(&mut *self.pool.acquire().await?).await?.ok_or("aucun brouillon")?)
    }

    async fn apply(&mut self, who: &CanEditBot, edit: GraphOp) -> R<GraphDraft> {
        self.n += 1;
        let seen = self.draft().await?.revision();
        Ok(bot::apply(&mut *self.pool.acquire().await?, who, op(self.n)?, seen, edit, now()?).await?)
    }

    async fn next(&self) -> R<[Option<u64>; 2]> {
        Ok(bot_undo::next(&mut *self.pool.acquire().await?).await?)
    }

    async fn step(&mut self, who: &CanEditBot, way: Way, seen: u64) -> R<Result<Outcome, BotStoreError>> {
        self.n += 1;
        Ok(bot_undo::step(&mut *self.pool.acquire().await?, who, op(self.n)?, (way, seen), now()?).await)
    }

    /// Défait le dernier geste de ce sens, qui doit passer.
    async fn back(&mut self, who: &CanEditBot, way: Way) -> R<(Option<BlockId>, GraphDraft)> {
        let [undo, redo] = self.next().await?;
        let seen = if way == Way::Undo { undo } else { redo }.ok_or("rien à défaire")?;
        match self.step(who, way, seen).await? {
            Ok(Outcome::Done { block, after, .. }) => Ok((block, after)),
            other => Err(format!("{other:?}").into()),
        }
    }
}

/// Un geste sur deux change un texte, les autres coupent et relient le Début.
fn gesture(n: u32) -> R<GraphOp> {
    let start = BlockId::new(1)?;
    Ok(match n % 4 {
        0 => GraphOp::Link { from: start, exit: 0, to: None },
        2 => GraphOp::Link { from: start, exit: 0, to: Some(BlockId::new(3)?) },
        _ => testkit::bot::relabel(&plan()?, 2, 0, &format!("Texte {n}"))?,
    })
}

/// Toute la pile, dans les deux sens : chaque état revient à l'identique, au plus `BOT_UNDO_MAX` gestes.
#[tokio::test]
async fn ac_p5_t7_undo_all_restores_graph() -> R {
    let (mut bench, kb) = Bench::new().await?;
    assert_eq!(bench.next().await?, [None, None], "le départ ne s'annule pas");
    let most = u32::try_from(limits::BOT_UNDO_MAX)?;
    let mut graphs = vec![bench.draft().await?.graph().clone()];
    for n in 0..=most {
        graphs.push(bench.apply(&kb, gesture(n)?).await?.graph().clone());
    }
    let last = graphs.pop();
    let mut revision = u64::from(most) + 1;
    // Un geste de trop : le tout premier ne s'annule plus.
    for graph in graphs.iter().skip(1).rev() {
        let (_, after) = bench.back(&kb, Way::Undo).await?;
        revision += 1;
        assert_eq!((after.graph(), after.revision()), (graph, revision));
        assert_eq!((after.next_block(), after.next_flow()), (9, 5), "un identifiant n'est jamais rendu");
        assert_eq!(bench.draft().await?, after);
    }
    assert_eq!(bench.next().await?.first(), Some(&None));
    for graph in graphs.iter().skip(2).chain(&last) {
        assert_eq!(bench.back(&kb, Way::Redo).await?.1.graph(), graph);
    }
    assert_eq!(bench.next().await?.last(), Some(&None));
    // Rétabli, puis annulé de nouveau : même chemin.
    assert_eq!(Some(bench.back(&kb, Way::Undo).await?.1.graph()), graphs.last());
    Ok(())
}

/// Seul le tout dernier geste s'annule, par qui l'a fait ; un nouveau geste vide ce qui restait à rétablir.
#[tokio::test]
async fn ac_p5_t7_undo_own_last_gesture() -> R {
    let (mut bench, kb) = Bench::new().await?;
    let other = editor(&bench.pool, KB2).await?;
    bench.apply(&kb, gesture(0)?).await?;
    let kept = bench.apply(&other, gesture(1)?).await?;
    assert_eq!(bench.step(&kb, Way::Undo, 2).await?, Ok(Outcome::Theirs(AgentId::parse(KB2)?)));
    // Une page en retard d'un geste, un sens où il n'y a rien : rien n'est écrit.
    assert_eq!(bench.step(&kb, Way::Undo, 1).await?, Err(BotStoreError::Conflict));
    assert_eq!(bench.step(&kb, Way::Redo, 2).await?, Err(BotStoreError::Conflict));
    assert_eq!(bench.draft().await?, kept);
    // Elle annule le sien ; le premier redevient le dernier. Le bloc visé est rendu, pour l'ouvrir.
    assert_eq!(bench.back(&other, Way::Undo).await?.0, Some(BlockId::new(2)?));
    assert_eq!(bench.next().await?, [Some(1), Some(3)]);
    assert_eq!(bench.step(&kb, Way::Redo, 3).await?, Ok(Outcome::Theirs(AgentId::parse(KB2)?)));
    let (block, after) = bench.back(&kb, Way::Undo).await?;
    assert_eq!((block, after.graph()), (Some(BlockId::new(1)?), plan()?.graph()));
    bench.apply(&kb, gesture(3)?).await?;
    assert_eq!(bench.next().await?, [Some(5), None]);
    // Renvoyé après une coupure, même pendant que la première demande s'écrit : pas annulé deux fois.
    let again = op(bench.n)?;
    let twice = bot_undo::step(&mut *bench.pool.acquire().await?, &kb, again, (Way::Undo, 5), now()?).await?;
    assert_eq!((twice, bench.next().await?), (Outcome::Already, [Some(5), None]));
    // La cible d'un geste sur un parcours n'est pas un bloc.
    let flow = plan()?.graph().flows().first().ok_or("aucun parcours")?.clone();
    let name = domain::bot::Label::parse("Autre nom")?;
    bench.apply(&kb, GraphOp::SetFlow { id: flow.id, name, kind: flow.kind }).await?;
    assert_eq!(bench.back(&kb, Way::Undo).await?.0, None);
    Ok(())
}

/// Une place gardée suit le bloc quand on annule, sauf si son numéro désigne alors un autre bloc (un import défait).
#[tokio::test]
async fn ac_p5_t7_undo_keeps_places_of_the_same_blocks() -> R {
    let (mut bench, kb) = Bench::new().await?;
    let place = BTreeMap::from([(BlockId::new(2)?, Offset::new(8, 8).ok_or("hors du dessin")?)]);
    bot_layout::set(&mut *bench.pool.acquire().await?, &kb, &place).await?;
    let note = BlockNote::parse("À revoir")?;
    bot_notes::set(&mut *bench.pool.acquire().await?, &kb, BlockId::new(2)?, "", note.as_ref()).await?;
    bench.apply(&kb, gesture(0)?).await?;
    bench.back(&kb, Way::Undo).await?;
    bench.back(&kb, Way::Redo).await?;
    assert_eq!(bot_layout::all(&mut *bench.pool.acquire().await?).await?, place);
    assert_eq!(bot_notes::all(&mut *bench.pool.acquire().await?).await?.len(), 1);
    bench.apply(&kb, GraphOp::SetBlock { id: BlockId::new(2)?, kind: BlockKind::Team }).await?;
    bench.back(&kb, Way::Undo).await?;
    // Une autre sorte de bloc sous le même numéro n'est pas un import : rien ne se perd.
    assert_eq!(bot_layout::all(&mut *bench.pool.acquire().await?).await?, place);
    assert_eq!(bot_notes::all(&mut *bench.pool.acquire().await?).await?.len(), 1);
    Ok(())
}
