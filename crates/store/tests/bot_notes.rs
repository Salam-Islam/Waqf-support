//! Notes de l'équipe sur les blocs du bot (P5-T7, BOT §16) : gardées à part, sans toucher au contenu du bot.

use std::error::Error;

use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::BlockId;
use domain::bot::note::BlockNote;
use domain::{AgentId, limits};
use sqlx::PgPool;
use store::bot::BotStoreError;
use store::bot_notes;

type R<T = ()> = Result<T, Box<dyn Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-000000000001";

fn editor() -> R<CanEditBot> {
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(AGENT)?, domain::Role::Admin)?)?)
}

/// Deux blocs, les numéros 1 et 2.
async fn draft(pool: &PgPool) -> R {
    sqlx::raw_sql(
        r#"INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-000000000001', 'a@example.org', 'Aïcha', 'admin');
        INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 7, 3, 2,
        '{"format": 3, "responses": [], "flows": [{"id": 1, "name": "A", "kind": "default", "blocks": [{"id": 1, "type": "start", "next": 2}, {"id": 2, "type": "team"}]}]}',
        '0190a8f0-0000-7000-8000-000000000001', now())"#
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// La note du bloc passe de `was` à `typed` (vide : retirée).
async fn write(pool: &PgPool, block: u32, was: &str, typed: &str) -> R<Result<(), BotStoreError>> {
    let wanted = BlockNote::parse(typed)?;
    let mut conn = pool.acquire().await?;
    Ok(bot_notes::set(&mut conn, &editor()?, BlockId::new(block)?, was, wanted.as_ref()).await)
}

async fn kept(pool: &PgPool) -> R<Vec<(u32, String)>> {
    let notes = bot_notes::all(&mut *pool.acquire().await?).await?;
    Ok(notes.iter().map(|(id, note)| (id.get(), note.as_str().to_owned())).collect())
}

#[tokio::test]
async fn ac_p5_t7_note_outside_content() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    assert!(matches!(write(&pool, 1, "", "Pour qui ?").await?, Err(BotStoreError::NoDraft)));
    draft(&pool).await?;
    let whole = "SELECT row_to_json(d)::text FROM bot_draft d";
    let before: String = sqlx::query_scalar(whole).fetch_one(&pool).await?;
    // Renvoyé après une coupure : déjà gardé.
    for _ in 0..2 {
        write(&pool, 2, "", " À revoir\navec Aïcha ").await??;
        assert_eq!(kept(&pool).await?, [(2, "À revoir\navec Aïcha".to_owned())]);
    }
    write(&pool, 1, "", "Début").await??;
    write(&pool, 2, "À revoir\navec Aïcha", "Revu").await??;
    assert_eq!(kept(&pool).await?, [(1, "Début".to_owned()), (2, "Revu".to_owned())]);
    for _ in 0..2 {
        write(&pool, 1, "Début", "").await??;
        assert_eq!(kept(&pool).await?, [(2, "Revu".to_owned())]);
    }
    // Un bloc retiré entre-temps.
    assert!(matches!(write(&pool, 3, "", "Trop tard").await?, Err(BotStoreError::Conflict)));
    // Ni révision, ni date, ni geste, ni ligne d'audit.
    let after: String = sqlx::query_scalar(whole).fetch_one(&pool).await?;
    assert_eq!(before, after);
    for rows in ["SELECT count(*) FROM bot_draft_ops", "SELECT count(*) FROM audit.audit_log"] {
        assert_eq!(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(rows)).fetch_one(&pool).await?, 0, "{rows}");
    }
    Ok(())
}

/// Ce qu'une autre personne vient d'écrire n'est jamais écrasé : ni en ajoutant, ni en corrigeant, ni en retirant.
#[tokio::test]
async fn ac_p5_t7_note_of_another_person_kept() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    draft(&pool).await?;
    write(&pool, 2, "", "La sienne").await??;
    for (was, typed) in [("", "La mienne"), ("D'avant", "La mienne"), ("D'avant", "")] {
        assert!(matches!(write(&pool, 2, was, typed).await?, Err(BotStoreError::Conflict)), "{was} > {typed}");
        assert_eq!(kept(&pool).await?, [(2, "La sienne".to_owned())]);
    }
    // Retirée entre-temps : la correction n'en fait pas une neuve.
    write(&pool, 2, "La sienne", "").await??;
    assert!(matches!(write(&pool, 2, "La sienne", "La mienne").await?, Err(BotStoreError::Conflict)));
    assert_eq!(kept(&pool).await?, []);
    Ok(())
}

/// Les notes de blocs retirés restent, pour « Annuler », puis s'en vont quand il y en a trop.
#[tokio::test]
async fn ac_p5_t7_notes_stay_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    draft(&pool).await?;
    let most = i64::try_from(limits::BOT_BLOCKS_MAX)?;
    sqlx::query("INSERT INTO bot_notes (block, text) SELECT n, 'Retiré' FROM generate_series(10, 8 + $1) n")
        .bind(most)
        .execute(&pool)
        .await?;
    write(&pool, 1, "", "Un").await??;
    assert_eq!(kept(&pool).await?.len(), limits::BOT_BLOCKS_MAX);
    write(&pool, 2, "", "Deux").await??;
    assert_eq!(kept(&pool).await?, [(1, "Un".to_owned()), (2, "Deux".to_owned())]);
    Ok(())
}
