//! P5-T15g : articles du centre d'aide montrés par le bot (F-BOT-15) : publiés avant la mise en ligne, relus à part ensuite. Textes
//! inventés.

use std::collections::BTreeSet;

use domain::authz::can_edit_bot;
use domain::bot::graph::{BlockId, BlockKind};
use domain::bot::graph_ready::GraphCode;
use domain::response::AllowedLinks;
use domain::role::Role;
use domain::{AgentId, ArticleId, BotOpId, Locale, Timestamp};
use sqlx::PgPool;
use store::{articles, bot, bot_live, bot_review, help_public};
use testkit::articles::{Page, publish};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const FRENCH: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const ARABIC: &str = "0193b5f0-0000-7000-8000-0000000000a2";
const ENGLISH: &str = "0193b5f0-0000-7000-8000-0000000000a3";
const OTHER: &str = "0193b5f0-0000-7000-8000-0000000000a4";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn loc(code: &str) -> R<Locale> {
    Ok(Locale::parse(code)?)
}

fn article(id: &str, next: u32) -> R<BlockKind> {
    Ok(BlockKind::Article { article: ArticleId::parse(id)?, next: Some(BlockId::new(next)?) })
}

/// L'article en français, arabe et anglais, un autre en français ; en attente, un bot qui montre le premier (2).
async fn setup(pool: &PgPool) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(pool)
        .await?;
    let french =
        Page { id: FRENCH, original: FRENCH, lang: "fr", slug: "veille", title: "Veille", body: "## Un\n\nDeux." };
    for page in [
        french,
        Page { id: ARABIC, lang: "ar", slug: "sukun", title: "سكون", ..french },
        Page { id: ENGLISH, lang: "en", slug: "sleep", title: "Sleep", ..french },
        Page { id: OTHER, original: OTHER, slug: "heure", ..french },
    ] {
        publish(pool, KB, page).await?;
    }
    let start = BlockKind::Start { next: Some(BlockId::new(2)?) };
    let plan = testkit::bot::single_flow(vec![start, article(FRENCH, 3)?, BlockKind::Team])?;
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let op = BotOpId::parse("0193b5f0-0000-7000-8000-000000000001")?;
    bot::start(&mut *pool.acquire().await?, &editor, op, &plan, now()?).await?;
    Ok(())
}

async fn live(pool: &PgPool, id: &str, version: Option<i32>) -> R {
    let status = if version.is_some() { "published" } else { "draft" };
    sqlx::query("UPDATE articles SET live_version = $2, status = $3::kb_status WHERE id = $1::uuid")
        .bind(id)
        .bind(version)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(())
}

/// Une page en ligne dans chaque langue servie, sinon rien ne part ; une traduction n'est pas un original.
#[tokio::test]
async fn ac_p5_t15_review_needs_a_published_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let (served, links) = ([loc("fr")?, loc("ar")?], AllowedLinks::default());
    let mut conn = pool.acquire().await?;
    assert!(bot_review::review(&mut conn, &served, &links).await?.digest.is_some());
    live(&pool, ARABIC, None).await?;
    let seen = bot_review::review(&mut conn, &served, &links).await?;
    let codes: Vec<_> = seen.findings.iter().map(|f| (f.code, f.locale)).collect();
    assert_eq!(codes, [(GraphCode::ArticleUnavailable, Some(loc("ar")?))]);
    assert!(seen.digest.is_none());
    assert!(bot_review::review(&mut conn, &served[..1], &links).await?.digest.is_some(), "arabe non servi");
    live(&pool, ARABIC, Some(1)).await?;
    sqlx::query("UPDATE bot_draft SET plan = replace(plan, $1, $2)").bind(FRENCH).bind(ARABIC).execute(&pool).await?;
    assert!(bot_review::review(&mut conn, &served, &links).await?.digest.is_none(), "numéro d'une traduction");
    Ok(())
}

/// Dépublier prévient : la version désignée du bot, même arrêté, montre cette page, dans une langue qu'il sert. Une fois hors
/// ligne, l'article n'éteint pas le bot.
#[tokio::test]
async fn ac_p5_t15_article_change_never_stops_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let shows = async |id: &str| -> R<bool> {
        Ok(bot_live::shows_article(&mut *pool.acquire().await?, ArticleId::parse(id)?).await?)
    };
    assert!(!shows(FRENCH).await?, "changements en attente seulement");
    let (served, links) = ([loc("fr")?, loc("ar")?], AllowedLinks::default());
    let seen = bot_review::review(&mut conn, &served, &links).await?.digest.ok_or("pas prêt")?;
    bot_review::first_version(&mut conn, &served, &seen, &links, now()?).await?;
    for (id, shown) in [(FRENCH, true), (ARABIC, true), (ENGLISH, false), (OTHER, false), (KB, false)] {
        assert_eq!(shows(id).await?, shown, "{id}");
    }
    bot_live::check_instance(&mut conn, now()?).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    live(&pool, FRENCH, None).await?;
    assert!(!shows(FRENCH).await? && shows(ARABIC).await?, "déjà hors ligne");
    sqlx::query("UPDATE article_versions SET title = 'Autre', body_md = 'Autre'").execute(&pool).await?;
    let mut reader = pool.acquire().await?;
    assert!(bot_live::load_running(&mut conn, &mut reader, &links, now()?).await?.is_some());
    Ok(())
}

/// Les cartes : la page en ligne dans cette langue, dans sa période ; un article sans page manque, sans erreur.
#[tokio::test]
async fn ac_p5_t15_cards_read_the_live_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let asked: BTreeSet<ArticleId> = [FRENCH, OTHER, KB].into_iter().map(ArticleId::parse).collect::<Result<_, _>>()?;
    let cards = async |code: &str| -> R<Vec<String>> {
        let found = help_public::cards(&mut *pool.acquire().await?, loc(code)?, &asked, now()?).await?;
        let line = |(original, page): &(ArticleId, Result<help_public::Found, _>)| {
            let Ok(page) = page else { return format!("{} abîmée", original.as_uuid()) };
            assert_eq!(page.locale.as_str(), code);
            assert_eq!(page.text.body.as_str(), "## Un\n\nDeux.");
            let (at, title) = ((page.collection.as_str(), page.slug.as_str()), page.text.title.as_str());
            format!("{} {} {}/{} {title}", original.as_uuid(), page.id.as_uuid(), at.0, at.1)
        };
        let mut lines: Vec<_> = found.iter().map(line).collect();
        lines.sort();
        Ok(lines)
    };
    let (french, other) =
        (format!("{FRENCH} {FRENCH} ecran/veille Veille"), format!("{OTHER} {OTHER} ecran/heure Veille"));
    assert_eq!(cards("fr").await?, [french.clone(), other.clone()]);
    assert_eq!(cards("ar").await?, [format!("{FRENCH} {ARABIC} ecran/sukun سكون")]);
    let at = |seconds: i64| format!("to_timestamp({})", NOW / 1_000_000 + seconds);
    for (from, until, shown) in [
        (at(0), "NULL".to_owned(), true),
        (at(1), "NULL".to_owned(), false),
        ("NULL".to_owned(), at(1), true),
        ("NULL".to_owned(), at(0), false),
    ] {
        let period = format!(
            "UPDATE article_versions SET valid_from = {from}, valid_until = {until} WHERE article_id = '{FRENCH}'"
        );
        sqlx::query(sqlx::AssertSqlSafe(period)).execute(&pool).await?;
        let left = if shown { vec![french.clone(), other.clone()] } else { vec![other.clone()] };
        assert_eq!(cards("fr").await?, left, "{from} {until}");
    }
    let ids = [ArticleId::parse(FRENCH)?, ArticleId::parse(KB)?];
    let named = articles::live_titles(&mut *pool.acquire().await?, &ids).await?;
    let named: Vec<_> = named.iter().map(|(id, lang, title)| (*id, lang.as_str(), title.as_str())).collect();
    let [id, _] = ids;
    assert_eq!(named, [(id, "ar", "سكون"), (id, "en", "Sleep"), (id, "fr", "Veille")]);
    let every = articles::all_live_titles(&mut *pool.acquire().await?).await?;
    let mut every: Vec<_> =
        every.iter().map(|(id, lang, title)| (id.as_uuid().to_string(), lang.as_str(), title.as_str())).collect();
    every.sort_unstable();
    let mut all: Vec<_> =
        [("ar", "سكون"), ("en", "Sleep"), ("fr", "Veille")].map(|(l, t)| (FRENCH.to_owned(), l, t)).into();
    all.push((OTHER.to_owned(), "fr", "Veille"));
    all.sort_unstable();
    assert_eq!(every, all);
    // Une page abîmée n'emporte pas les autres.
    let all = "UPDATE article_versions SET valid_from = NULL, valid_until = NULL";
    sqlx::query(all).execute(&pool).await?;
    let broken = "UPDATE article_versions SET title = U&'Veille\\202E' WHERE article_id = $1::uuid";
    sqlx::query(broken).bind(FRENCH).execute(&pool).await?;
    assert_eq!(cards("fr").await?, [format!("{FRENCH} abîmée"), other]);
    for id in [FRENCH, OTHER] {
        live(&pool, id, None).await?;
    }
    assert_eq!(cards("fr").await?, Vec::<String>::new());
    Ok(())
}
