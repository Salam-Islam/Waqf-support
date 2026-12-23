//! P5-T3b1 : relecture avant mise en ligne (BOT §6.1) : état des réponses citées lu dans la bibliothèque, liens
//! revérifiés avec la liste du jour, constats complets, empreinte du contenu seulement pour un plan prêt. Textes
//! inventés.

use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::{
    Code, Edit, Finding, Label, Level, Line, Message, Outline, Place, Texts, TopicId, TopicKind, TopicMark,
};
use domain::response::AllowedLinks;
use domain::role::Role;
use domain::{AgentId, BotOpId, Locale, ResponseId, Timestamp};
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

/// Accueil ; thème 1 avec les sujets 2 (réponse R1), 3 (demande délicate, réponse `second`) et 4 (équipe).
fn plan(second: &str, label: &str) -> R<Outline> {
    let id = TopicId::new;
    let lines = vec![
        Line::Welcome { message: texts(Message::parse, "Bonjour.", "Hello.")? },
        Line::Theme {
            id: id(1)?,
            label: texts(Label::parse, "Compte", "Account")?,
            message: texts(Message::parse, "Quel souci ?", "Which issue?")?,
        },
        Line::Topic {
            id: id(2)?,
            label: texts(Label::parse, label, "Login")?,
            kind: TopicKind::Answer(ResponseId::parse(R1)?),
            mark: TopicMark::Ordinary,
        },
        Line::Topic {
            id: id(3)?,
            label: texts(Label::parse, "Adresse", "Address")?,
            kind: TopicKind::Answer(ResponseId::parse(second)?),
            mark: TopicMark::Sensitive,
        },
        Line::Topic {
            id: id(4)?,
            label: texts(Label::parse, "Autre", "Other")?,
            kind: TopicKind::Team,
            mark: TopicMark::Ordinary,
        },
    ];
    Ok(Outline::from_lines(lines, 5)?)
}

async fn setup(pool: &PgPool, outline: &Outline) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(pool)
        .await?;
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &editor()?, op(1)?, outline, now()?).await?;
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
    let topic = |n| Ok::<_, Box<dyn std::error::Error>>(Place::Line(TopicId::new(n)?));
    let ok = review(&pool, &["fr", "en"], &allowed()?).await?;
    assert_eq!(errors(&ok), []);
    assert!(ok.digest.is_some());
    // Réponse archivée, puis réservée aux agents : erreur sur le sujet qui la cite, pas d'empreinte.
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(R2).execute(&pool).await?;
    let archived = review(&pool, &["fr", "en"], &allowed()?).await?;
    assert_eq!(errors(&archived), [(Code::ResponseArchived, topic(3)?)]);
    assert_eq!(archived.digest, None);
    sqlx::query("UPDATE responses SET archived_at = NULL, scope = 'agents' WHERE id = $1::uuid")
        .bind(R2)
        .execute(&pool)
        .await?;
    assert_eq!(errors(&review(&pool, &["fr", "en"], &allowed()?).await?), [(Code::ResponseAgentsOnly, topic(3)?)]);
    // Un sujet délicat ne cite qu'une procédure officielle (F-SENSITIVE-3).
    sqlx::query("UPDATE responses SET scope = 'public', official = false WHERE id = $1::uuid")
        .bind(R2)
        .execute(&pool)
        .await?;
    assert_eq!(errors(&review(&pool, &["fr", "en"], &allowed()?).await?), [(Code::SensitiveNotOfficial, topic(3)?)]);
    sqlx::query("UPDATE responses SET official = true WHERE id = $1::uuid").bind(R2).execute(&pool).await?;
    // Lien qui n'est plus dans la liste du jour.
    let other = AllowedLinks::parse(&["ailleurs.example.org/"])?;
    let refused = review(&pool, &["fr", "en"], &other).await?;
    assert_eq!(errors(&refused), [(Code::ResponseLinkRefused, topic(2)?)]);
    assert_eq!(refused.digest, None);
    // Langue servie sans texte de réponse.
    let missing = review(&pool, &["fr", "en", "ar"], &allowed()?).await?;
    assert!(errors(&missing).contains(&(Code::MissingAnswerText, topic(2)?)));
    assert_eq!(missing.digest, None);
    // Le texte d'une réponse que le bot ne montre pas n'est pas relu : un ancien texte hors règles ne bloque pas tout.
    revise(&pool, R2, "fr", 2, "Texte \u{202e}piégé.", None).await?;
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(R2).execute(&pool).await?;
    assert_eq!(errors(&review(&pool, &["fr", "en"], &allowed()?).await?), [(Code::ResponseArchived, topic(3)?)]);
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
    assert_eq!(errors(&ghost), [(Code::ResponseMissing, Place::Line(TopicId::new(3)?))]);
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
    // Chacun de ces changements change l'empreinte : lien seul, marque officielle, bouton, marque d'un sujet.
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
    let label = Edit::SetLabel { id: TopicId::new(2)?, locale: loc("fr")?, label: Label::parse("Accès")? };
    bot::apply(&mut conn, &editor()?, op(2)?, 0, label, now()?).await?;
    changed(&pool).await?;
    let mark = Edit::SetMark { id: TopicId::new(2)?, mark: TopicMark::Sensitive };
    bot::apply(&mut conn, &editor()?, op(3)?, 1, mark, now()?).await?;
    changed(&pool).await?;
    // L'empreinte suit le format 1 du fichier d'échange : un nouveau format change aussi l'étiquette de l'encodage.
    assert_eq!(kb::bot_format::FORMAT, 1);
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
