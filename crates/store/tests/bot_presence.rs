//! P5-T12b : qui modifie quel bloc du bot, et l'empreinte qui dit qu'une page n'est plus à jour. Horloge simulée, données inventées.

use std::error::Error;
use std::time::Duration;

use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::{BlockId, FlowId, GraphOp};
use domain::bot::note::BlockNote;
use domain::presence::PresenceKind::{self, Composing, Viewing};
use domain::{AgentId, BotOpId, Timestamp, limits};
use sqlx::PgPool;
use store::bot_layout::Offset;
use store::bot_presence::{Spot, beat, stamp};
use store::realtime::{Change, Changes, relay};
use store::{bot, bot_layout, bot_notes};

type R<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_796_205_600_000_000;

fn at(seconds: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + seconds * 1_000_000)?)
}

/// Une personne qui modifie le bot : son numéro finit par `n`.
async fn person(pool: &PgPool, n: u8, name: &str) -> R<CanEditBot> {
    let id = format!("0190a8f0-0000-7000-8000-0000000000{n:02}");
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $2, $3, 'admin')")
        .bind(&id)
        .bind(format!("a{n}@example.org"))
        .bind(name)
        .execute(pool)
        .await?;
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(&id)?, domain::Role::Admin)?)?)
}

fn spot(flow: u32, block: Option<u32>, kind: PresenceKind) -> R<Spot> {
    Ok(Spot { flow: FlowId::new(flow)?, block: block.map(BlockId::new).transpose()?, kind })
}

/// Le battement, et le nom et l'endroit des autres.
async fn seen(pool: &PgPool, who: &CanEditBot, spot: Spot, now: Timestamp) -> R<Vec<(String, Spot)>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let found = beat(&mut conn, who, (spot, true), now).await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(found.into_iter().map(|p| (p.name, p.at)).collect())
}

async fn draft(pool: &PgPool) -> R {
    sqlx::raw_sql(
        r#"INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 7, 3, 2,
        '{"format": 3, "responses": [], "flows": [{"id": 1, "name": "A", "kind": "default", "blocks": [{"id": 1, "type": "start", "next": 2}, {"id": 2, "type": "team"}]}]}',
        '0190a8f0-0000-7000-8000-000000000001', now())"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// On voit les autres, jamais soi, là où ils sont maintenant, jusqu'à 30 s après leur dernier battement ; jamais un compte désactivé.
#[tokio::test]
async fn ac_p5_t12_presence_says_who_is_on_which_block() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (me, amina) = (person(&pool, 1, "Moi").await?, person(&pool, 2, "Amina").await?);
    let mine = spot(1, None, Viewing)?;
    assert_eq!(seen(&pool, &me, mine, at(0)?).await?, []);
    assert_eq!(seen(&pool, &amina, spot(1, Some(2), Viewing)?, at(1)?).await?, [("Moi".to_owned(), mine)]);
    assert_eq!(seen(&pool, &me, mine, at(2)?).await?, [("Amina".to_owned(), spot(1, Some(2), Viewing)?)]);
    let moved = spot(4, Some(9), Composing)?;
    seen(&pool, &amina, moved, at(3)?).await?;
    assert_eq!(seen(&pool, &me, mine, at(32)?).await?, [("Amina".to_owned(), moved)]);
    assert_eq!(seen(&pool, &me, mine, at(33)?).await?, [], "expirée à 30 s");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_presence").fetch_one(&pool).await?;
    assert_eq!(kept, 1, "la ligne expirée est effacée");
    seen(&pool, &amina, moved, at(34)?).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE display_name = 'Amina'").execute(&pool).await?;
    assert_eq!(seen(&pool, &me, mine, at(35)?).await?, []);
    Ok(())
}

/// Qui modifie d'abord, puis par nom, et pas plus de `PRESENCE_SHOWN_MAX`.
#[tokio::test]
async fn ac_p5_t12_presence_ordered_and_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let me = person(&pool, 1, "Moi").await?;
    let most = u8::try_from(limits::PRESENCE_SHOWN_MAX)?;
    for n in 2..=most + 2 {
        let kind = if n == most + 2 { Composing } else { Viewing };
        seen(&pool, &person(&pool, n, &format!("P{n:02}")).await?, spot(1, None, kind)?, at(0)?).await?;
    }
    let names: Vec<String> =
        seen(&pool, &me, spot(1, None, Viewing)?, at(1)?).await?.into_iter().map(|(name, _)| name).collect();
    let wanted: Vec<String> =
        [format!("P{:02}", most + 2)].into_iter().chain((2..=most).map(|n| format!("P{n:02}"))).collect();
    assert_eq!(names, wanted);
    Ok(())
}

/// L'empreinte change avec tout ce que montre l'éditeur, et avec rien d'autre.
#[tokio::test]
async fn ac_p5_t12_stamp_follows_what_the_editor_shows() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let me = person(&pool, 1, "Moi").await?;
    let mut conn = pool.acquire().await?;
    let mut stamps = vec![stamp(&mut conn).await?];
    draft(&pool).await?;
    stamps.push(stamp(&mut conn).await?);
    let now = at(0)?;
    let op = BotOpId::parse("0190a8f0-0000-7000-8000-0000000000f1")?;
    let edit = GraphOp::Link { from: BlockId::new(1)?, exit: 0, to: None };
    bot::apply(&mut conn, &me, op, 7, edit, now).await?;
    stamps.push(stamp(&mut conn).await?);
    // Même contenu, même révision : ce qui reste à annuler a changé.
    sqlx::query("DELETE FROM bot_draft_ops").execute(&mut *conn).await?;
    stamps.push(stamp(&mut conn).await?);
    let offset = Offset::new(8, 16).ok_or("écart")?;
    bot_layout::set(&mut conn, &me, &[(BlockId::new(2)?, offset)].into_iter().collect()).await?;
    stamps.push(stamp(&mut conn).await?);
    let note = BlockNote::parse("À revoir")?;
    bot_notes::set(&mut conn, &me, BlockId::new(2)?, "", note.as_ref()).await?;
    stamps.push(stamp(&mut conn).await?);
    let last = stamps.last().cloned().ok_or("vide")?;
    seen(&pool, &me, spot(1, Some(2), Composing)?, now).await?;
    assert_eq!(stamp(&mut conn).await?, last, "qui est là ne change pas ce que montre la page");
    sqlx::raw_sql(
        "ALTER TABLE bot_live DISABLE TRIGGER ALL; ALTER TABLE bot_live DROP CONSTRAINT IF EXISTS bot_live_version_fkey;
         UPDATE bot_live SET version = 3",
    )
    .execute(&mut *conn)
    .await?;
    stamps.push(stamp(&mut conn).await?);
    let count = stamps.len();
    stamps.sort();
    stamps.dedup();
    assert_eq!((stamps.len(), count), (7, 7), "chacun change l'empreinte");
    Ok(())
}

/// Un geste, une place, une note, un départ ou un changement d'endroit prévient les autres éditeurs ; rester au même endroit, ou y être seul, non.
#[tokio::test]
async fn ac_p5_t12_open_editors_told_of_each_change() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (me, amina) = (person(&pool, 1, "Moi").await?, person(&pool, 2, "Amina").await?);
    draft(&pool).await?;
    let changes = Changes::default();
    let mut told = changes.subscribe();
    let running = tokio::spawn({
        let (pool, changes) = (pool.clone(), changes.clone());
        async move { relay(&pool, &changes, Duration::from_secs(25), |_| ()).await }
    });
    assert_eq!(told.recv().await?, Change::Resync);
    let mut conn = pool.acquire().await?;
    let (now, quiet) = (at(0)?, "0190a8f0-0000-7000-8000-0000000000c1");
    // Après chaque geste, une demande changée sert de borne : ce qui précède est tout ce qui a été annoncé.
    macro_rules! heard {
        () => {{
            sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(quiet).execute(&pool).await?;
            let mut bots = 0;
            loop {
                match tokio::time::timeout(Duration::from_secs(5), told.recv()).await?? {
                    Change::Bot => bots += 1,
                    Change::Conversation(_) => break,
                    Change::Resync => return Err("tout relire".into()),
                }
            }
            bots
        }};
    }
    seen(&pool, &me, spot(1, None, Viewing)?, now).await?;
    assert_eq!(heard!(), 0, "seul : personne à prévenir");
    seen(&pool, &amina, spot(1, None, Viewing)?, now).await?;
    assert_eq!(heard!(), 1, "elle arrive");
    seen(&pool, &amina, spot(1, None, Viewing)?, now).await?;
    assert_eq!(heard!(), 0, "au même endroit");
    for moved in [spot(1, Some(2), Viewing)?, spot(1, Some(2), Composing)?, spot(2, Some(2), Composing)?] {
        seen(&pool, &amina, moved, now).await?;
        assert_eq!(heard!(), 1, "{moved:?}");
    }
    // Deux fenêtres d'Amina, sur deux blocs, qui battent chacune sans bouger : rien à annoncer, sinon elles se répondraient sans fin.
    for block in [2, 5, 2, 5] {
        beat(&mut conn, &amina, (spot(2, Some(block), Composing)?, false), now).await?;
        assert_eq!(heard!(), 0, "{block}");
    }
    // Partie puis revenue au même endroit : elle arrive.
    sqlx::query("DELETE FROM bot_presence WHERE block = 5").execute(&pool).await?;
    beat(&mut conn, &amina, (spot(2, Some(5), Composing)?, false), now).await?;
    assert_eq!(heard!(), 1, "revenue");
    let op = BotOpId::parse("0190a8f0-0000-7000-8000-0000000000f1")?;
    let edit = GraphOp::Link { from: BlockId::new(1)?, exit: 0, to: None };
    bot::apply(&mut conn, &me, op, 7, edit, now).await?;
    assert_eq!(heard!(), 1, "geste");
    let offset = Offset::new(8, 16).ok_or("écart")?;
    bot_layout::set(&mut conn, &me, &[(BlockId::new(2)?, offset)].into_iter().collect()).await?;
    assert_eq!(heard!(), 1, "place");
    let note = BlockNote::parse("À revoir")?;
    bot_notes::set(&mut conn, &me, BlockId::new(2)?, "", note.as_ref()).await?;
    assert_eq!(heard!(), 1, "note");
    running.abort();
    Ok(())
}
