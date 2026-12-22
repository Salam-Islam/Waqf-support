//! P5-T3a : stockage du bot (BOT §5) : pointeur unique créé arrêté, versions en ajout seul, changements en attente
//! avec révision, gestes rejoués sans second effet, auteurs gardés. Textes inventés.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::{BotError, Draft, Edit, Label, Line, Message, Outline, Texts, TopicId, TopicKind, TopicMark};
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

fn fr() -> R<Locale> {
    Ok(Locale::parse("fr")?)
}

fn label(text: &str) -> R<Texts<Label>> {
    Ok(Texts::new(vec![(fr()?, Label::parse(text)?)])?)
}

fn message(text: &str) -> R<Texts<Message>> {
    Ok(Texts::new(vec![(fr()?, Message::parse(text)?)])?)
}

/// Accueil ; thème 1 (sujets 2 et 3) ; prochain identifiant 9 (des identifiants ont déjà été retirés).
fn plan() -> R<Outline> {
    let id = |n| TopicId::new(n);
    let lines = vec![
        Line::Welcome { message: message("Bonjour.")? },
        Line::Theme { id: id(1)?, label: label("Compte")?, message: message("Quel souci ?")? },
        Line::Topic { id: id(2)?, label: label("Connexion")?, kind: TopicKind::Team, mark: TopicMark::Ordinary },
        Line::Topic { id: id(3)?, label: label("Adresse")?, kind: TopicKind::Unanswered, mark: TopicMark::Sensitive },
    ];
    Ok(Outline::from_lines(lines, 9)?)
}

fn rename(n: u32, text: &str) -> R<Edit> {
    Ok(Edit::SetLabel { id: TopicId::new(n)?, locale: fr()?, label: Label::parse(text)? })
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
    assert_eq!(started, Draft::new(plan()?, 0));
    // Relu à l'identique, prochain identifiant compris (jamais rendu après un retrait).
    assert_eq!(bot::draft(&mut conn).await?, Some(Draft::new(plan()?, 0)));
    let renamed = bot::apply(&mut conn, &kb, op(2)?, 0, rename(2, "Se connecter")?, now()?).await?;
    assert_eq!(renamed.revision(), 1);
    assert_eq!(bot::draft(&mut conn).await?, Some(renamed.clone()));
    let added = Edit::AddTopic { theme: TopicId::new(1)?, label: label("Nouveau")?, kind: TopicKind::Team };
    let grown = bot::apply(&mut conn, &kb, op(3)?, 1, added, now()?).await?;
    assert_eq!(grown.outline().next_id(), 10);
    assert_eq!(bot::draft(&mut conn).await?.map(|d| d.outline().next_id()), Some(10));
    // Révision périmée : rien n'est écrasé. Geste refusé par le domaine : rien n'est écrit.
    assert_eq!(bot::apply(&mut conn, &kb, op(4)?, 1, rename(2, "Autre")?, now()?).await, Err(BotStoreError::Conflict));
    let unknown = rename(77, "Rien")?;
    assert_eq!(
        bot::apply(&mut conn, &kb, op(5)?, 2, unknown, now()?).await,
        Err(BotStoreError::Edit(BotError::Unknown))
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
        [("start".to_owned(), None), ("set_label".to_owned(), Some(2)), ("add_topic".to_owned(), Some(1))]
    );
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_replayed_operation_no_second_effect() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?;
    assert_eq!(bot::start(&mut conn, &kb, op(1)?, &plan()?, now()?).await?, Draft::new(plan()?, 0));
    let once = bot::apply(&mut conn, &kb, op(2)?, 0, Edit::MoveDown { id: TopicId::new(2)? }, now()?).await?;
    // Rejoué avec la révision d'origine (double clic, renvoi après coupure) : le résultat déjà écrit, pas un second geste.
    let again = bot::apply(&mut conn, &kb, op(2)?, 0, Edit::MoveDown { id: TopicId::new(2)? }, now()?).await?;
    assert_eq!(again, once);
    assert_eq!(bot::draft(&mut conn).await?, Some(once.clone()));
    let ops: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft_ops").fetch_one(&pool).await?;
    assert_eq!(ops, 2);
    // Le même identifiant pour un autre geste, une autre cible ou un autre auteur n'est pas un rejeu.
    let other = editor(&pool, KB2).await?;
    for (who, edit) in [
        (&kb, Edit::MoveUp { id: TopicId::new(2)? }),
        (&kb, Edit::MoveDown { id: TopicId::new(3)? }),
        (&other, Edit::MoveDown { id: TopicId::new(2)? }),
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
         SELECT uuidv7(), 0, 'set_label', $1::uuid, now() FROM generate_series(1, $2)",
    )
    .bind(KB)
    .bind(i32::try_from(limits::BOT_DRAFT_OPS_MAX)? - 2)
    .execute(&pool)
    .await?;
    let last = bot::apply(&mut conn, &kb, op(2)?, 0, rename(2, "Dernier")?, now()?).await?;
    let refused = bot::apply(&mut conn, &kb, op(3)?, 1, rename(2, "De trop")?, now()?).await;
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
        bot::apply(&mut conn, who, op(n + 2)?, u64::from(n), rename(2, text)?, now()?).await?;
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

#[tokio::test]
async fn ac_p5_t3_draft_size_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let kb = editor(&pool, KB).await?;
    let mut conn = pool.acquire().await?;
    // Plan bien formé mais trop gros à écrire : 30 langues, textes au plus long, 9 thèmes de 9 sujets.
    let langs = [
        "fr", "en", "es", "de", "it", "pt", "nl", "tr", "id", "ms", "sq", "bs", "sw", "ha", "so", "wo", "ff", "ro",
        "pl", "sv", "da", "no", "fi", "cs", "hr", "sl", "az", "uz", "ar", "fa",
    ];
    let labels = Texts::new(
        langs.iter().map(|l| Ok((Locale::parse(l)?, Label::parse(&"é".repeat(60))?))).collect::<R<Vec<_>>>()?,
    )?;
    let messages = Texts::new(
        langs.iter().map(|l| Ok((Locale::parse(l)?, Message::parse(&"é".repeat(300))?))).collect::<R<Vec<_>>>()?,
    )?;
    let mut lines = vec![Line::Welcome { message: messages.clone() }];
    let mut next = 0;
    for _ in 0..limits::BOT_THEMES_MAX {
        next += 1;
        lines.push(Line::Theme { id: TopicId::new(next)?, label: labels.clone(), message: messages.clone() });
        for _ in 0..limits::BOT_TOPICS_PER_THEME_MAX {
            next += 1;
            lines.push(Line::Topic {
                id: TopicId::new(next)?,
                label: labels.clone(),
                kind: TopicKind::Team,
                mark: TopicMark::Ordinary,
            });
        }
    }
    let big = Outline::from_lines(lines, next + 1)?;
    assert_eq!(bot::start(&mut conn, &kb, op(1)?, &big, now()?).await, Err(BotStoreError::TooLarge));
    assert_eq!(bot::draft(&mut conn).await?, None);
    Ok(())
}
