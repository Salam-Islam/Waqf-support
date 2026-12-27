//! P5-T3b1 : relecture avant mise en ligne (BOT §6.1) : état des réponses citées lu dans la bibliothèque, liens
//! revérifiés avec la liste du jour, constats complets, empreinte du contenu seulement pour un plan prêt. Textes
//! inventés.

use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::{AnswerKind, AnswerName, BlockId, BlockKind, Button, FlowId, GraphDraft, GraphOp, Skip};
use domain::bot::graph::{Filing, FlowKind, PathPrefix, Trigger};
use domain::bot::graph_ready::{GraphCode as Code, GraphFinding as Finding, GraphPlace as Place};
use domain::bot::{Label, Level, Message, Texts};
use domain::catalogue::CatalogueCode;
use domain::response::AllowedLinks;
use domain::response::LinkParts;
use domain::role::Role;
use domain::{AgentId, BotOpId, Locale, ResponseId, TagId, Timestamp};
use sqlx::PgPool;
use store::bot::{self, BotStoreError};
use store::bot_review::{self, Review};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const R1: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const R2: &str = "0193b5f0-0000-7000-8000-0000000000a2";
const GHOST: &str = "0193b5f0-0000-7000-8000-0000000000ff";

fn loc(code: &str) -> R<Locale> {
    Ok(Locale::parse(code)?)
}

fn texts<T: AsRef<str>>(make: fn(&str) -> Result<T, domain::bot::BotError>, fr: &str, en: &str) -> R<Texts<T>> {
    Ok(Texts::new(vec![(loc("fr")?, make(fr)?), (loc("en")?, make(en)?)])?)
}

/// Début (1), boutons (2) vers la réponse R1 (3), la réponse `second` (4) et l'équipe (5), en français et anglais.
fn plan(second: &str, label: &str) -> R<GraphDraft> {
    let to = |n| BlockId::new(n).map(Some);
    let tap =
        |fr, en, n| Ok::<_, Box<dyn std::error::Error>>(Button { label: texts(Label::parse, fr, en)?, next: to(n)? });
    testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons {
            text: texts(Message::parse, "Quel souci ?", "Which issue?")?,
            buttons: vec![tap(label, "Login", 3)?, tap("Adresse", "Address", 4)?, tap("Autre", "Other", 5)?],
        },
        BlockKind::Answer(ResponseId::parse(R1)?),
        BlockKind::Answer(ResponseId::parse(second)?),
        BlockKind::Team,
    ])
}

async fn setup(pool: &PgPool, graph: &GraphDraft) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(pool)
        .await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &editor()?, op(1)?, graph, now()?).await?;
    for (id, title) in [(R1, "Connexion"), (R2, "Adresse")] {
        sqlx::query(
            "INSERT INTO responses (id, title, scope, official, owner_id, verified_at, created_at)
             VALUES ($1::uuid, $2, 'public', $3, $4::uuid, now(), now())",
        )
        .bind(id)
        .bind(title)
        .bind(id == R2)
        .bind(KB)
        .execute(pool)
        .await?;
    }
    revise(pool, R1, "fr", 1, "Voir [l'aide](https://aide.example.org/compte).", None).await?;
    revise(pool, R1, "en", 1, "See [help](https://aide.example.org/compte).", Some(1)).await?;
    revise(pool, R2, "fr", 1, "Écrivez-nous.", None).await?;
    revise(pool, R2, "en", 1, "Write to us.", Some(1)).await?;
    Ok(())
}

/// Nouvelle révision ; le lien de l'exemple est stocké en parties, le texte garde un repère.
async fn revise(pool: &PgPool, id: &str, lang: &str, revision: i32, text: &str, source: Option<i32>) -> R {
    let (body, links) = match text.split_once("](https://aide.example.org/compte") {
        Some((head, tail)) => {
            let (path, tail) = tail.split_once(')').unwrap_or_default();
            (format!("{head}](lien:1){tail}"), format!(r#"[{{"host":"aide.example.org","path":"/compte{path}"}}]"#))
        }
        None => (text.to_owned(), "[]".to_owned()),
    };
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, source_fr_revision, author_id, created_at)
         VALUES ($1::uuid, $2, $3, $4, $5::jsonb, $6, $7::uuid, now())",
    )
    .bind(id)
    .bind(lang)
    .bind(revision)
    .bind(body)
    .bind(links)
    .bind(source)
    .bind(KB)
    .execute(pool)
    .await?;
    Ok(())
}

fn editor() -> R<CanEditBot> {
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_796_205_600_000_000)?)
}

fn allowed() -> R<AllowedLinks> {
    Ok(AllowedLinks::parse(&["aide.example.org/compte"])?)
}

async fn review(pool: &PgPool, served: &[&str], allowed: &AllowedLinks) -> R<Review> {
    let served = served.iter().map(|l| loc(l)).collect::<R<Vec<_>>>()?;
    let mut conn = pool.acquire().await?;
    Ok(bot_review::review(&mut conn, &served, allowed).await?)
}

fn errors(review: &Review) -> Vec<(Code, Place)> {
    review.findings.iter().filter(|f| f.level == Level::Error).map(|f: &Finding| (f.code, f.place)).collect()
}

#[tokio::test]
async fn ac_p5_t3_review_reads_library_state() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, &plan(R2, "Connexion")?).await?;
    let topic = |n| Ok::<_, Box<dyn std::error::Error>>(Place::Block(BlockId::new(n)?));
    let ok = review(&pool, &["fr", "en"], &allowed()?).await?;
    assert_eq!(errors(&ok), []);
    assert!(ok.digest.is_some());
    // Réponse archivée, puis réservée aux agents : erreur sur le sujet qui la cite, pas d'empreinte.
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(R2).execute(&pool).await?;
    let archived = review(&pool, &["fr", "en"], &allowed()?).await?;
    assert_eq!(errors(&archived), [(Code::ResponseArchived, topic(4)?)]);
    assert_eq!(archived.digest, None);
    sqlx::query("UPDATE responses SET archived_at = NULL, scope = 'agents' WHERE id = $1::uuid")
        .bind(R2)
        .execute(&pool)
        .await?;
    assert_eq!(errors(&review(&pool, &["fr", "en"], &allowed()?).await?), [(Code::ResponseAgentsOnly, topic(4)?)]);
    sqlx::query("UPDATE responses SET scope = 'public' WHERE id = $1::uuid").bind(R2).execute(&pool).await?;
    // Lien qui n'est plus dans la liste du jour.
    let other = AllowedLinks::parse(&["ailleurs.example.org/"])?;
    let refused = review(&pool, &["fr", "en"], &other).await?;
    assert_eq!(errors(&refused), [(Code::ResponseLinkRefused, topic(3)?)]);
    assert_eq!(refused.digest, None);
    // Langue servie sans texte de réponse.
    let missing = review(&pool, &["fr", "en", "ar"], &allowed()?).await?;
    assert!(errors(&missing).contains(&(Code::MissingAnswerText, topic(3)?)));
    assert_eq!(missing.digest, None);
    // Le texte d'une réponse que le bot ne montre pas n'est pas relu : un ancien texte hors règles ne bloque pas tout.
    revise(&pool, R2, "fr", 2, "Texte \u{202e}piégé.", None).await?;
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(R2).execute(&pool).await?;
    assert_eq!(errors(&review(&pool, &["fr", "en"], &allowed()?).await?), [(Code::ResponseArchived, topic(4)?)]);
    // Trop de langues servies : refusé avant toute lecture bornée.
    let many: Vec<String> =
        (b'a'..=b'z').flat_map(|a| [format!("{}a", a as char), format!("{}b", a as char)]).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).take(domain::limits::BOT_LANGUAGES_MAX + 1).collect();
    let mut conn = pool.acquire().await?;
    let mut served = many.iter().map(|l| loc(l)).collect::<R<Vec<_>>>()?;
    assert_eq!(bot_review::review(&mut conn, &served, &allowed()?).await, Err(BotStoreError::TooLarge));
    served.pop();
    assert!(bot_review::review(&mut conn, &served, &allowed()?).await.is_ok());
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_review_unknown_response_not_ready() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, &plan(GHOST, "Connexion")?).await?;
    let ghost = review(&pool, &["fr", "en"], &allowed()?).await?;
    assert_eq!(errors(&ghost), [(Code::ResponseMissing, Place::Block(BlockId::new(4)?))]);
    assert_eq!(ghost.digest, None);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_review_digest_follows_content() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, &plan(R2, "Connexion")?).await?;
    let first = review(&pool, &["fr", "en"], &allowed()?).await?.digest;
    assert!(first.is_some());
    assert_eq!(review(&pool, &["fr", "en"], &allowed()?).await?.digest, first);
    // Les langues servies font partie du contenu.
    let fr_only = review(&pool, &["fr"], &allowed()?).await?.digest;
    assert!(fr_only.is_some());
    assert_ne!(fr_only, first);
    // Une révision dans une langue non servie ne change rien ; dans une langue servie, si.
    revise(&pool, R2, "de", 1, "Schreiben Sie uns.", Some(1)).await?;
    assert_eq!(review(&pool, &["fr", "en"], &allowed()?).await?.digest, first);
    revise(&pool, R2, "en", 2, "Please write to us.", Some(1)).await?;
    let changed = review(&pool, &["fr", "en"], &allowed()?).await?.digest;
    assert!(changed.is_some());
    assert_ne!(changed, first);
    // Le même contenu revient à la même empreinte (retour arrière, BOT §5).
    revise(&pool, R2, "en", 3, "Write to us.", Some(1)).await?;
    assert_eq!(review(&pool, &["fr", "en"], &allowed()?).await?.digest, first);
    // Chacun de ces changements change l'empreinte : lien seul, marque officielle, bouton, lien.
    let mut seen = vec![first];
    let mut changed = async |pool: &PgPool| -> R {
        let digest = review(pool, &["fr", "en"], &allowed()?).await?.digest;
        assert!(digest.is_some() && !seen.contains(&digest), "{digest:?}");
        seen.push(digest);
        Ok(())
    };
    revise(&pool, R1, "fr", 2, "Voir [l'aide](https://aide.example.org/compte/acces).", None).await?;
    changed(&pool).await?;
    sqlx::query("UPDATE responses SET official = true WHERE id = $1::uuid").bind(R1).execute(&pool).await?;
    changed(&pool).await?;
    let mut conn = pool.acquire().await?;
    let label = testkit::bot::relabel(&plan(R2, "Connexion")?, 2, 0, "Accès")?;
    bot::apply(&mut conn, &editor()?, op(2)?, 0, label, now()?).await?;
    changed(&pool).await?;
    let link = GraphOp::Link { from: BlockId::new(2)?, exit: 2, to: Some(BlockId::new(4)?) };
    bot::apply(&mut conn, &editor()?, op(3)?, 1, link, now()?).await?;
    let removed = GraphOp::RemoveBlock { id: BlockId::new(5)? };
    bot::apply(&mut conn, &editor()?, op(4)?, 2, removed, now()?).await?;
    changed(&pool).await?;
    // L'empreinte suit le format 3 du fichier d'échange : un nouveau format change aussi l'étiquette de l'encodage.
    assert_eq!(kb::bot_format::GRAPH_FORMAT, 3);
    Ok(())
}

/// À relire : vérifiée avant la date, pas à la date ; la plus ancienne d'abord ; celles demandées seulement. Le bot ne montre ni une
/// réponse archivée, ni une réservée aux agents.
#[tokio::test]
async fn ac_p5_t5_answers_to_review_by_age() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, &plan(R2, "Connexion")?).await?;
    let mut conn = pool.acquire().await?;
    let (one, two) = (domain::ResponseId::parse(R1)?, domain::ResponseId::parse(R2)?);
    for (id, at) in [(R1, 2_000_i64), (R2, 1_000)] {
        sqlx::query("UPDATE responses SET verified_at = to_timestamp($2) WHERE id = $1::uuid")
            .bind(id)
            .bind(at)
            .execute(&mut *conn)
            .await?;
    }
    let at = |seconds: i64| domain::Timestamp::from_unix_micros(seconds * 1_000_000);
    let both = [one, two];
    assert_eq!(bot_review::unverified(&mut conn, &both, at(1_000)?).await?, []);
    assert_eq!(bot_review::unverified(&mut conn, &both, at(2_000)?).await?, [(two, at(1_000)?)]);
    assert_eq!(bot_review::unverified(&mut conn, &both, at(2_001)?).await?, [(two, at(1_000)?), (one, at(2_000)?)]);
    assert_eq!(bot_review::unverified(&mut conn, &[one], at(9_000)?).await?, [(one, at(2_000)?)]);
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(R1).execute(&mut *conn).await?;
    let shown = async |conn: &mut sqlx::PgConnection| -> R<Vec<_>> {
        Ok(bot_review::showable(conn, &both).await?.into_iter().map(|(id, title)| (id, !title.is_empty())).collect())
    };
    assert_eq!(shown(&mut conn).await?, [(two, true)]);
    sqlx::query("UPDATE responses SET scope = 'agents'").execute(&mut *conn).await?;
    assert_eq!(shown(&mut conn).await?, []);
    Ok(())
}

/// Traductions en retard sur l'original (V3) : signalées avec la date du premier changement manqué, sans bloquer.
#[tokio::test]
async fn ac_p5_t3_review_dates_late_translations() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, &plan(R2, "Connexion")?).await?;
    let late = async |served: &[&str]| -> R<Vec<(String, String, Option<i64>)>> {
        let seen = review(&pool, served, &allowed()?).await?;
        assert!(seen.digest.is_some(), "un retard ne bloque jamais");
        let list = seen.late.ok_or("âge non lu")?;
        Ok(list
            .iter()
            .map(|l| {
                (l.response.as_uuid().to_string(), l.locale.as_str().to_owned(), l.since.map(|t| t.as_unix_micros()))
            })
            .collect())
    };
    assert_eq!(late(&["fr", "en"]).await?, []);
    // Deux changements du français : la date est celle du premier que la traduction n'a pas suivi.
    for (revision, text, at) in [(2, "Écrivez à l'équipe.", 1_000_i64), (3, "Écrivez à toute l'équipe.", 2_000)] {
        revise(&pool, R2, "fr", revision, text, None).await?;
        sqlx::query(
            "UPDATE response_revisions SET created_at = to_timestamp($3) WHERE response_id = $1::uuid AND lang = 'fr' AND revision = $2",
        )
        .bind(R2)
        .bind(revision)
        .bind(at)
        .execute(&pool)
        .await?;
    }
    let since = |at: Option<i64>| vec![(R2.to_owned(), "en".to_owned(), at)];
    assert_eq!(late(&["fr", "en"]).await?, since(Some(1_000_000_000)));
    // Une langue non servie n'est pas signalée ; une traduction refaite sur la révision 2 n'a manqué que la 3.
    assert_eq!(late(&["fr"]).await?, []);
    revise(&pool, R2, "en", 2, "Write to the team.", Some(2)).await?;
    assert_eq!(late(&["fr", "en"]).await?, since(Some(2_000_000_000)));
    revise(&pool, R2, "en", 3, "Write to the whole team.", Some(3)).await?;
    assert_eq!(late(&["fr", "en"]).await?, []);
    // Un passage de trop : à revoir, sans révision manquée, donc sans date.
    sqlx::query("UPDATE response_revisions SET body_sources = '{autre}', email_sources = '{}' WHERE response_id = $1::uuid AND lang = 'en' AND revision = 3")
        .bind(R2)
        .execute(&pool)
        .await?;
    assert_eq!(late(&["fr", "en"]).await?, since(None));
    // Le bon texte cité, mais un paragraphe de trop dans la traduction : à revoir aussi (audit du 22 déc. 2026, T8).
    revise(&pool, R2, "en", 4, "Write to the whole team.", Some(3)).await?;
    assert_eq!(late(&["fr", "en"]).await?, []);
    revise(&pool, R2, "en", 5, "Write to the whole team.\n\nThanks.", Some(3)).await?;
    assert_eq!(late(&["fr", "en"]).await?, since(None));
    // Un texte d'email abîmé, que le bot ne montre pas, ne bloque pas : l'âge est dit non lu, jamais « à jour ».
    sqlx::query("UPDATE response_revisions SET email_body = '[x](lien:9)', email_links = '[]' WHERE response_id = $1::uuid AND lang = 'fr' AND revision = 3")
        .bind(R2)
        .execute(&pool)
        .await?;
    let seen = review(&pool, &["fr", "en"], &allowed()?).await?;
    assert_eq!((seen.digest.is_some(), seen.late), (true, None));
    // Une erreur de la base, elle, n'est jamais tue.
    sqlx::query("ALTER TABLE responses RENAME COLUMN source_lang TO autre").execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(
        bot_review::review(&mut conn, &[loc("fr")?], &allowed()?).await.err(),
        Some(BotStoreError::Database { code: Some("42703".to_owned()) })
    );
    Ok(())
}

/// P5-T15e : un lien suit la liste du jour, un produit le catalogue ; retiré, il ne se pose plus.
#[tokio::test]
async fn ac_p5_t15_review_checks_links_and_products() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, &plan(R2, "Connexion")?).await?;
    let mut conn = pool.acquire().await?;
    let id = BlockId::new;
    let fr = [loc("fr")?];
    let to = LinkParts::parse("https://aide.example.org/compte")?;
    let link = BlockKind::Link { text: testkit::bot::label(&fr, "Mon compte")?, to, next: Some(id(2)?) };
    let mark = BlockKind::Mark { set: Filing::Product(CatalogueCode::parse("horloge")?), next: Some(id(6)?) };
    let start = GraphOp::Link { from: id(1)?, exit: 0, to: Some(id(7)?) };
    let new = |kind| Ok::<_, Box<dyn std::error::Error>>(GraphOp::NewBlock { flow: FlowId::new(1)?, kind });
    for (n, gesture) in [(2, new(link)?), (3, new(mark)?), (4, start)] {
        bot::apply(&mut conn, &editor()?, op(n)?, u64::from(n) - 2, gesture, now()?).await?;
    }
    let sold = vec![(Code::ProductUnavailable, Place::Block(id(7)?))];
    assert_eq!(errors(&review(&pool, &["fr"], &allowed()?).await?), sold);
    // Le même code pour une plateforme ne compte pas.
    let item = "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position) VALUES ($1, 'horloge', 'H', 'H', 'H', 1)";
    sqlx::query(item).bind("platform").execute(&pool).await?;
    assert_eq!(errors(&review(&pool, &["fr"], &allowed()?).await?), sold);
    sqlx::query(item).bind("product").execute(&pool).await?;
    let ready = review(&pool, &["fr"], &allowed()?).await?;
    assert_eq!((errors(&ready), ready.digest.is_some()), (vec![], true));
    let other = AllowedLinks::parse(&["aide.example.org/autre"])?;
    assert!(errors(&review(&pool, &["fr"], &other).await?).contains(&(Code::LinkNotAllowed, Place::Block(id(6)?))));
    sqlx::query("UPDATE catalogue_items SET retired = true").execute(&pool).await?;
    assert_eq!(errors(&review(&pool, &["fr"], &allowed()?).await?), sold);
    Ok(())
}

/// Un bloc Marquer n'est prêt qu'avec une étiquette active du catalogue ; une question n'est
/// prête qu'avec son intitulé.
#[tokio::test]
async fn ac_p5_t3_review_checks_tags_and_questions() -> R {
    const TAG: &str = "0193b5f0-0000-7000-8000-0000000000b1";
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, &plan(R2, "Connexion")?).await?;
    let mut conn = pool.acquire().await?;
    let id = BlockId::new;
    let mark = BlockKind::Mark { set: Filing::Tag(TagId::parse(TAG)?), next: Some(id(2)?) };
    let link = GraphOp::Link { from: id(1)?, exit: 0, to: Some(id(6)?) };
    for (n, gesture) in [(2, GraphOp::NewBlock { flow: FlowId::new(1)?, kind: mark }), (3, link)] {
        bot::apply(&mut conn, &editor()?, op(n)?, u64::from(n) - 2, gesture, now()?).await?;
    }
    let refused = [(Code::TagUnavailable, Place::Block(id(6)?))];
    assert_eq!(errors(&review(&pool, &["fr", "en"], &allowed()?).await?), refused);
    sqlx::query("INSERT INTO tags (id, slug, label, color) VALUES ($1::uuid, 'compte-bot', '{\"fr\":\"C\",\"ar\":\"C\",\"en\":\"C\"}', '#112233')")
        .bind(TAG)
        .execute(&pool)
        .await?;
    let active = review(&pool, &["fr", "en"], &allowed()?).await?;
    assert_eq!((errors(&active), active.digest.is_some()), (vec![], true));
    sqlx::query("UPDATE tags SET archived_at = now() WHERE id = $1::uuid").bind(TAG).execute(&pool).await?;
    assert_eq!(errors(&review(&pool, &["fr", "en"], &allowed()?).await?), refused);
    // Une question sans intitulé est une erreur ; écrite, le bot peut se mettre en ligne (P5-T15d : ses réponses sont gardées).
    let ask = |text: Texts<Message>| {
        let kind = BlockKind::Question {
            name: AnswerName::parse("Numéro")?,
            answer: AnswerKind::Identifier,
            text,
            fallback: Texts::new(vec![])?,
            received: Some(id(2)?),
            skipped: Skip::Never,
        };
        Ok::<_, Box<dyn std::error::Error>>(GraphOp::SetBlock { id: id(6)?, kind })
    };
    bot::apply(&mut conn, &editor()?, op(4)?, 2, ask(Texts::new(vec![])?)?, now()?).await?;
    let untitled = review(&pool, &["fr"], &allowed()?).await?;
    assert_eq!((errors(&untitled), untitled.digest), (vec![(Code::MissingText, Place::Block(id(6)?))], None));
    let title = testkit::bot::message(&[loc("fr")?], "Quel numéro ?")?;
    bot::apply(&mut conn, &editor()?, op(5)?, 3, ask(title)?, now()?).await?;
    let asked = review(&pool, &["fr"], &allowed()?).await?;
    assert_eq!((errors(&asked), asked.digest.is_some()), (vec![], true));
    Ok(())
}

/// L'éditeur lit le brouillon et ses constats ensemble ; un texte cité illisible n'empêche pas de montrer le bot.
#[tokio::test]
async fn ac_p5_t11_check_draft_reads_findings() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = domain::authz::can_follow_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Agent)?)?;
    let mut conn = pool.acquire().await?;
    let first = [loc("fr")?, loc("ar")?];
    assert_eq!(bot_review::check_draft(&mut conn, &cap, &first, &allowed()?).await?, None);
    let graph = plan(R2, "Connexion")?;
    setup(&pool, &graph).await?;
    let seen = bot_review::check_draft(&mut conn, &cap, &first, &allowed()?).await?.ok_or("brouillon")?;
    assert_eq!((seen.draft.graph(), seen.version, seen.languages.as_slice()), (graph.graph(), None, first.as_slice()));
    let review = bot_review::review(&mut conn, &first, &allowed()?).await?;
    assert_eq!(seen.findings, Some(review.findings));
    sqlx::query("UPDATE response_revisions SET body = E'\\x01'").execute(&pool).await?;
    let seen = bot_review::check_draft(&mut conn, &cap, &first, &allowed()?).await?.ok_or("brouillon")?;
    assert_eq!((seen.draft.graph(), seen.findings), (graph.graph(), None));
    Ok(())
}

/// Un parcours visible sur une page se met en ligne si la page est sous un début de la liste du serveur, et seulement là.
#[tokio::test]
async fn ac_p5_t12_flow_page_checked_against_allowed_links() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut draft = plan(R2, "Connexion")?;
    let paths = [PathPrefix::parse("/compte/aide")?, PathPrefix::parse("/comptes")?];
    for (name, path) in ["Compte", "Comptes"].into_iter().zip(paths) {
        let kind = FlowKind::Main(Trigger { channels: vec![], paths: vec![path], locales: vec![] });
        draft = draft.decide(GraphOp::NewFlow { name: Label::parse(name)?, kind })?.0;
    }
    setup(&pool, &draft).await?;
    let refused: Vec<_> = errors(&review(&pool, &["fr", "en"], &allowed()?).await?)
        .into_iter()
        .filter(|(code, _)| *code == Code::PathNotAllowed)
        .collect();
    assert_eq!(refused, [(Code::PathNotAllowed, Place::Flow(FlowId::new(3)?))]);
    Ok(())
}
