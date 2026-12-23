//! P4-T1g2 : historique d'un article (`/kb/{id}/history`). Données inventées, `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::article::{ArticleBody, ArticleSlug, ArticleText, ArticleTitle, ArticleVersion};
use domain::authz::{can_edit_help_center, can_publish_help_center};
use domain::rights::{Extra, Extras};
use domain::{AgentId, ArticleId, CollectionId, Locale, Role, Timestamp, limits};
use sqlx::PgPool;
use store::articles::{self, NewArticle, Place};
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn app(pool: &PgPool) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    Ok(web::router(settings, pool.clone(), Arc::new(FakeClock::new(now()?)))?)
}

async fn agent(pool: &PgPool, email: &str, name: &str, extras: &[&str]) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ($1, $2, 'agent') RETURNING id),
              g AS (INSERT INTO agent_grants (agent_id, grant_name, granted_at)
                    SELECT a.id, n::agent_grant, now() FROM a, unnest($3::text[]) AS n)
         SELECT id::text FROM a",
    )
    .bind(email)
    .bind(name)
    .bind(extras.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>())
    .fetch_one(pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

/// Une personne connectée qui lit les pages.
struct Reader {
    app: Router,
    cookie: String,
}

impl Reader {
    async fn of(pool: &PgPool, id: AgentId) -> R<Self> {
        let (token, hash) = new_session_token()?;
        let mut tx = pool.begin().await?;
        sessions::create(&mut tx, &hash, id, now()?).await?;
        tx.commit().await?;
        Ok(Self { app: app(pool)?, cookie: format!("__Host-sid={}", token.as_str()) })
    }

    async fn get_in(&self, uri: &str, lang: &str) -> R<(StatusCode, String)> {
        let req = Request::get(uri).header(header::COOKIE, &self.cookie).header(header::ACCEPT_LANGUAGE, lang);
        let res = self.app.clone().oneshot(req.body(Body::empty())?).await?;
        let status = res.status();
        Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
    }

    async fn get(&self, uri: &str) -> R<(StatusCode, String)> {
        self.get_in(uri, "fr").await
    }

    /// La page, qui doit répondre.
    async fn page(&self, uri: &str) -> R<String> {
        let (status, html) = self.get(uri).await?;
        assert_eq!(status, StatusCode::OK, "{uri} : {html}");
        Ok(html)
    }
}

/// Une base avec une rédactrice (D13) et un article brouillon.
struct Desk {
    pool: PgPool,
    who: AgentId,
    reader: Reader,
    id: ArticleId,
    path: String,
}

impl Desk {
    async fn new(pool: &PgPool, lang: &str, title: &str, body: &str) -> R<Self> {
        let who = agent(pool, "w@example.org", "Aïcha", &["kb_edit", "kb_publish"]).await?;
        let sql = "INSERT INTO kb_collections (slug, titles, position)
                   VALUES ('start', '{\"fr\": \"Démarrer\"}', 1) RETURNING id::text";
        let collection: String = sqlx::query_scalar(sql).fetch_one(pool).await?;
        let new = NewArticle {
            place: Place::Original(CollectionId::parse(&collection)?),
            locale: Locale::parse(lang)?,
            slug: ArticleSlug::parse("a")?,
            text: ArticleText { title: ArticleTitle::parse(title)?, body: ArticleBody::parse(body)? },
        };
        let edit = can_edit_help_center(&principal(who)?)?;
        let id = articles::create(&mut *pool.acquire().await?, &edit, &new, now()?).await?;
        let path = format!("/kb/{}/history", id.as_uuid().hyphenated());
        Ok(Self { pool: pool.clone(), who, reader: Reader::of(pool, who).await?, id, path })
    }

    /// Publie la copie de travail.
    async fn publish(&self) -> R {
        let mut conn = self.pool.acquire().await?;
        let at = (self.id, articles::get(&mut conn, self.id).await?.revision);
        let edit = can_edit_help_center(&principal(self.who)?)?;
        articles::edit_step(&mut conn, &edit, at, domain::article::EditStep::Submit, now()?).await?;
        let at = (self.id, articles::get(&mut conn, self.id).await?.revision);
        articles::publish(&mut conn, &can_publish_help_center(&principal(self.who)?)?, at, now()?).await?;
        Ok(())
    }

    /// Fige une version, écrite directement en base.
    async fn version(&self, number: i32, title: &str, body: &str) -> R {
        sqlx::query(
            "INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
             VALUES ($1::uuid, $2, $3, $4, $5::uuid, now())",
        )
        .bind(self.id.as_uuid().to_string())
        .bind(number)
        .bind(title)
        .bind(body)
        .bind(self.who.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn sql(&self, sql: &'static str) -> R {
        sqlx::query(sql).execute(&self.pool).await?;
        Ok(())
    }
}

fn principal(who: AgentId) -> R<domain::authz::Principal> {
    let extras = Extras::from_list(&[Extra::EditHelpCenter, Extra::PublishHelpCenter]);
    Ok(testkit::active_principal_with(who, Role::Agent, extras)?)
}

/// Les lignes ajoutées et retirées, telles qu'elles sont dites.
fn added(text: &str) -> String {
    let said = r#"<ins><span aria-hidden="true">+ </span><span class="visually-hidden" lang="fr">Ajouté : </span>"#;
    format!("<div>{said}{text}</ins></div>")
}

fn removed(text: &str) -> String {
    let said = r#"<del><span aria-hidden="true">− </span><span class="visually-hidden" lang="fr">Retiré : </span>"#;
    format!("<div>{said}{text}</del></div>")
}

/// D13 seul ouvre l'historique ; un article, un numéro ou un paramètre qui n'existe pas donne 404.
#[tokio::test]
async fn ac_p4_t1g_history_needs_its_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre", "Texte.").await?;
    desk.publish().await?;
    let path = &desk.path;
    let other = Reader::of(&pool, agent(&pool, "o@example.org", "Autre", &[]).await?).await?;
    for uri in [path.clone(), format!("{path}/1")] {
        assert_eq!(desk.reader.get(&uri).await?.0, StatusCode::OK, "{uri}");
        assert_eq!(other.get(&uri).await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    let unknown = "/kb/00000000-0000-0000-0000-000000000000/history";
    let mut missing =
        vec![unknown.to_owned(), format!("{unknown}/1"), "/kb/x/history".to_owned(), "/kb/x/history/1".to_owned()];
    for tail in ["?before=x", "?before=0", "/0", "/x", "/2", "/1?with=2", "/1?with=x", "/2?with=1", "/1?with=1"] {
        missing.push(format!("{path}{tail}"));
    }
    for uri in missing {
        assert_eq!(desk.reader.get(&uri).await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    // L'article mène à son historique.
    let article = desk.reader.page(path.trim_end_matches("/history")).await?;
    assert!(article.contains(&format!(r#"href="{path}""#)), "{article}");
    Ok(())
}

/// De la plus récente à la plus ancienne, avec date, auteur, relecteur, source et version en ligne.
#[tokio::test]
async fn ac_p4_t1g_history_lists_versions() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Premier titre", "Texte.").await?;
    let empty = desk.reader.page(&desk.path).await?;
    assert!(
        empty.contains("Aucune version publiée pour l&#39;instant.") && !empty.contains("<nav aria-label=\"Pages"),
        "{empty}"
    );
    desk.publish().await?;
    desk.version(2, "Second titre", "Texte.").await?;
    let one = desk.reader.page(&desk.path).await?;
    assert!(
        !one.contains("Relue par") && !one.contains("Traduit la version") && !one.contains("Aucune version"),
        "{one}"
    );
    agent(&pool, "r@example.org", "Bilal", &[]).await?;
    desk.sql(
        "UPDATE article_versions SET reviewed_by = (SELECT id FROM agents WHERE email = 'r@example.org'),
                source_version = 7 WHERE number = 2",
    )
    .await?;
    let html = desk.reader.page(&desk.path).await?;
    let items: Vec<&str> = html.split(r#"<ul class="cles""#).nth(1).ok_or("liste")?.split("<li>").skip(1).collect();
    let [second, first] = items.as_slice() else { return Err(html.clone().into()) };
    assert!(second.contains("Version 2</a>") && second.contains("Second titre"), "{second}");
    assert!(second.contains(&format!(r#"href="{}/2""#, desk.path)), "{second}");
    assert!(
        second.contains(r#"Relue par <bdi>Bilal</bdi>"#) && second.contains("Traduit la version 7 de l&#39;original"),
        "{second}"
    );
    assert!(!second.contains("En ligne"), "{second}");
    assert!(first.contains("En ligne") && first.contains("Premier titre"), "{first}");
    assert!(first.contains(r#"<time datetime="2026-11-30">30 novembre 2026</time>"#), "{first}");
    assert!(first.contains(r#"Écrite par <bdi>Aïcha</bdi>"#), "{first}");
    Ok(())
}

/// Page suivante par `before` ; une ligne abîmée est comptée et dite, et sa comparaison aussi.
#[tokio::test]
async fn ac_p4_t1g_history_pages_and_broken_rows() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre", "Texte.").await?;
    let size = i32::try_from(limits::ARTICLE_VERSIONS_PAGE_SIZE)?;
    for number in 1..=size + 1 {
        desk.version(number, "Titre", "Texte.").await?;
    }
    let first = desk.reader.page(&desk.path).await?;
    assert!(first.contains(&format!(r#"href="{}?before=2">Plus anciennes"#, desk.path)), "{first}");
    assert!(!first.contains("Les plus récentes"), "{first}");
    // Une page au-delà de la dernière version n'est pas un article jamais publié.
    let beyond = desk.reader.page(&format!("{}?before=1", desk.path)).await?;
    assert!(!beyond.contains("Aucune version publiée") && beyond.contains("Les plus récentes"), "{beyond}");
    // La liste de choix va jusqu'au dernier numéro, même si sa ligne est abîmée.
    let last = format!(r#"<option value="{}">"#, size + 1);
    desk.sql("UPDATE article_versions SET title = ' T' WHERE number = 51").await?;
    let choices = desk.reader.page(&format!("{}/1", desk.path)).await?;
    assert!(choices.contains(&last), "{choices}");
    desk.sql("UPDATE article_versions SET title = 'Titre' WHERE number = 51").await?;

    let rest = desk.reader.page(&format!("{}?before=2", desk.path)).await?;
    assert!(rest.contains("Version 1</a>") && !rest.contains("Version 2</a>"), "{rest}");
    assert!(rest.contains("Les plus récentes") && !rest.contains("Plus anciennes"), "{rest}");

    desk.sql("UPDATE article_versions SET title = ' T' WHERE number = 3").await?;
    let damaged = desk.reader.page(&desk.path).await?;
    assert!(damaged.contains("Une version ne se lit pas") && !damaged.contains("Version 3</a>"), "{damaged}");
    for uri in ["/3", "/4", "/2?with=3"] {
        let html = desk.reader.page(&format!("{}{uri}", desk.path)).await?;
        assert!(html.contains("Une de ces deux versions ne se lit pas") && !html.contains("<ins>"), "{uri} : {html}");
    }
    Ok(())
}

/// La précédente par défaut, une autre version ou la copie de travail au choix, toujours de l'ancien au nouveau.
#[tokio::test]
async fn ac_p4_t1g_compare_marks_changes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre de travail", "brouillon <b>").await?;
    let lines = |middle: &str| format!("un\ndeux\ntrois\nquatre\ncinq\n\n{middle}");
    desk.version(1, "Ancien", &lines("six")).await?;
    desk.version(2, "Nouveau", &lines("sept")).await?;
    desk.version(3, "Nouveau", &lines("sept")).await?;

    let first = desk.reader.page(&format!("{}/1", desk.path)).await?;
    assert!(first.contains("Version 1, la première publiée : tout est ajouté"), "{first}");
    assert!(first.contains(&added("Ancien")) && first.contains(&added("un")) && !first.contains("<del>"), "{first}");

    let second = desk.reader.page(&format!("{}/2", desk.path)).await?;
    assert!(second.contains("Changements de la version 1 à la version 2"), "{second}");
    assert!(second.contains(&removed("Ancien")) && second.contains(&added("Nouveau")), "{second}");
    assert!(second.contains(&removed("six")) && second.contains(&added("sept")), "{second}");
    // Trois lignes de contexte : la ligne vide reste visible, les trois premières sont comptées.
    assert!(second.contains("3 lignes identiques cachées") && second.contains("<div><br></div><div><del>"), "{second}");
    assert!(second.contains("<div>quatre</div>") && !second.contains("<div>trois</div>"), "{second}");
    assert!(second.contains(r#"<option value="" selected>La version précédente</option>"#), "{second}");
    assert!(second.contains(r#"<option value="3">Version 3</option>"#), "{second}");
    assert!(!second.contains(r#"<option value="2""#), "{second}");
    // Le choix « précédente » envoie un paramètre vide.
    let empty = desk.reader.page(&format!("{}/2?with=", desk.path)).await?;
    let main = |html: &str| html.split("<main").nth(1).map(str::to_owned);
    assert_eq!(main(&empty), main(&second));

    // Un numéro plus grand vient après, quel que soit l'ordre demandé.
    let ahead = desk.reader.page(&format!("{}/1?with=3", desk.path)).await?;
    assert!(ahead.contains("Changements de la version 1 à la version 3"), "{ahead}");
    assert!(ahead.contains(&removed("six")) && ahead.contains(&added("sept")), "{ahead}");
    assert!(ahead.contains(r#"<option value="3" selected>"#), "{ahead}");
    let behind = desk.reader.page(&format!("{}/3?with=1", desk.path)).await?;
    assert!(behind.contains(&removed("six")) && behind.contains(&added("sept")), "{behind}");

    let same = desk.reader.page(&format!("{}/3", desk.path)).await?;
    assert!(same.contains("Aucune différence.") && !same.contains("cachée") && !same.contains("<h2>"), "{same}");

    let draft = desk.reader.page(&format!("{}/3?with=draft", desk.path)).await?;
    assert!(draft.contains("Changements de la version 3 à la copie de travail"), "{draft}");
    assert!(draft.contains(&removed("sept")) && draft.contains(&added("brouillon &#60;b&#62;")), "{draft}");
    assert!(draft.contains(&added("Titre de travail")) && !draft.contains("<b>"), "{draft}");
    assert!(draft.contains(r#"<option value="draft" selected>"#), "{draft}");

    desk.sql("UPDATE article_versions SET title = 'Autre' WHERE number = 3").await?;
    let title_only = desk.reader.page(&format!("{}/3", desk.path)).await?;
    assert!(title_only.contains("Le texte est identique.") && title_only.contains(&added("Autre")), "{title_only}");
    Ok(())
}

/// Autorité, produits, plateformes, versions de l'application et période : ce qui a changé est dit.
#[tokio::test]
async fn ac_p4_t1g_compare_lists_settings() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre", "Texte.").await?;
    desk.version(1, "Titre", "Texte.").await?;
    desk.version(2, "Titre", "Texte.").await?;
    desk.sql(
        "UPDATE article_versions SET authority = 'official', products = '{app,widget}', platforms = '{ios}',
                app_version_range = '>=6.2', valid_from = '2027-01-01Z', valid_until = '2027-03-01Z' WHERE number = 2",
    )
    .await?;
    let html = desk.reader.page(&format!("{}/2", desk.path)).await?;
    for (label, before, after) in [
        ("Autorité", "Équipe du support", "Éditeur du produit"),
        ("Produits", "Tous les produits", "app, widget"),
        ("Plateformes", "Toutes les plateformes", "ios"),
        ("Versions de l&#39;application", "Toutes les versions", "&#62;=6.2"),
        ("Période de validité", "Sans limite", "à partir du 1er janvier 2027 jusqu&#39;au (non compris) 1er mars 2027"),
    ] {
        let item = html.split("<li>").find(|item| item.contains(&format!("<span>{label}</span>")));
        let item = item.ok_or_else(|| format!("{label} : {html}"))?;
        assert!(item.contains(&format!("<bdi>{before}</bdi></del>")), "{item}");
        assert!(item.contains(&format!("<bdi>{after}</bdi></ins>")), "{item}");
    }
    assert!(html.contains("Le texte est identique.") && !html.contains("<h2>Titre</h2>"), "{html}");
    Ok(())
}

/// Un article arabe lu par une interface arabe : sens et langue de l'article, mots d'ajout et de retrait en arabe.
#[tokio::test]
async fn ac_p4_t1g_history_in_arabic() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "ar", "عنوان", "نص").await?;
    desk.version(1, "عنوان", "نص قديم").await?;
    desk.version(2, "عنوان", "نص جديد").await?;
    let (status, html) = desk.reader.get_in(&format!("{}/2", desk.path), "ar").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"<div class="response-text diff" lang="ar" dir="rtl">"#), "{html}");
    assert!(html.contains("محذوف: </span>نص قديم</del>") && html.contains("مضاف: </span>نص جديد</ins>"), "{html}");
    let (_, list) = desk.reader.get_in(&desk.path, "ar").await?;
    assert!(list.contains(r#"<p lang="ar" dir="rtl"><bdi>عنوان</bdi></p>"#), "{list}");
    // Le même article lu par une interface en français : il garde son sens, les mots de l'écran le leur.
    let french = desk.reader.page(&format!("{}/2", desk.path)).await?;
    assert!(french.contains(r#"<html lang="fr" dir="ltr">"#), "{french}");
    assert!(french.contains(r#"<div class="response-text diff" lang="ar" dir="rtl">"#), "{french}");
    assert!(french.contains(r#"<span class="visually-hidden" lang="fr">Retiré : </span>نص قديم</del>"#), "{french}");
    Ok(())
}

/// La version de l'original qu'une traduction cite fait partie de ce qui change, contre une version ou la copie de travail ;
/// deux bornes du même jour sont dites avec leur heure.
#[tokio::test]
async fn ac_p4_t1g_compare_says_source_and_hour() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre", "Texte.").await?;
    desk.version(1, "Titre", "Texte.").await?;
    desk.version(2, "Titre", "Texte.").await?;
    desk.sql("UPDATE article_versions SET source_version = number + 6, valid_from = '2027-01-01 08:00Z'").await?;
    desk.sql("UPDATE article_versions SET valid_from = '2027-01-01 10:30Z' WHERE number = 2").await?;
    let html = desk.reader.page(&format!("{}/2", desk.path)).await?;
    assert!(!html.contains("Aucune différence"), "{html}");
    assert!(html.contains("<bdi>Traduit la version 7 de l&#39;original</bdi></del>"), "{html}");
    assert!(html.contains("<bdi>Traduit la version 8 de l&#39;original</bdi></ins>"), "{html}");
    assert!(html.contains("<bdi>à partir du 1er janvier 2027 08:00 UTC</bdi></del>"), "{html}");
    assert!(html.contains("<bdi>à partir du 1er janvier 2027 10:30 UTC</bdi></ins>"), "{html}");
    // Deux jours différents suffisent : l'heure ne s'affiche pas.
    desk.sql("UPDATE article_versions SET valid_from = '2027-01-02 10:30Z' WHERE number = 2").await?;
    let html = desk.reader.page(&format!("{}/2", desk.path)).await?;
    assert!(html.contains("<bdi>à partir du 2 janvier 2027</bdi></ins>"), "{html}");
    // La copie de travail d'un original ne cite aucune version.
    let draft = desk.reader.page(&format!("{}/2?with=draft", desk.path)).await?;
    assert!(draft.contains("<bdi>Aucune</bdi></ins>"), "{draft}");
    Ok(())
}

/// La copie de travail d'une traduction dit la version de l'original qu'elle cite.
#[tokio::test]
async fn ac_p4_t1g_compare_draft_of_translation() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre", "Texte.").await?;
    desk.publish().await?;
    let new = NewArticle {
        place: Place::Translation { of: desk.id, source: ArticleVersion::new(1)? },
        locale: Locale::parse("en")?,
        slug: ArticleSlug::parse("b")?,
        text: ArticleText { title: ArticleTitle::parse("Title")?, body: ArticleBody::parse("Text.")? },
    };
    let edit = can_edit_help_center(&principal(desk.who)?)?;
    let id = articles::create(&mut *pool.acquire().await?, &edit, &new, now()?).await?;
    let translated = Desk { id, path: format!("/kb/{}/history", id.as_uuid().hyphenated()), ..desk };
    translated.version(1, "Title", "Text.").await?;
    let html = translated.reader.page(&format!("{}/1?with=draft", translated.path)).await?;
    assert!(html.contains("<bdi>Traduit la version 1 de l&#39;original</bdi></ins>"), "{html}");
    assert!(!html.contains("Aucune différence"), "{html}");
    Ok(())
}

/// Au plus `ARTICLE_DIFF_ROWS_MAX` lignes à l'écran ; les autres sont comptées et dites.
#[tokio::test]
async fn ac_p4_t1g_compare_bounds_shown_lines() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre", "Texte.").await?;
    let lines = |prefix: &str, count: usize| (0..count).map(|n| format!("{prefix}{n}")).collect::<Vec<_>>().join("\n");
    let half = limits::ARTICLE_DIFF_ROWS_MAX / 2;
    desk.version(1, "Titre", &lines("a", half)).await?;
    desk.version(2, "Titre", &lines("b", half)).await?;
    desk.version(3, "Titre", &lines("c", half + 200)).await?;
    let shown = |html: &str| html.matches("<div><ins>").count() + html.matches("<div><del>").count();
    let full = desk.reader.page(&format!("{}/2", desk.path)).await?;
    assert_eq!(shown(&full), limits::ARTICLE_DIFF_ROWS_MAX);
    assert!(!full.contains("pas affichée"), "{full}");
    let cut = desk.reader.page(&format!("{}/3", desk.path)).await?;
    assert_eq!(shown(&cut), limits::ARTICLE_DIFF_ROWS_MAX);
    assert!(cut.contains("200 lignes de plus ne sont pas affichées."), "{cut}");
    Ok(())
}

/// Une base qui ne répond plus est une panne (500), jamais un historique vide.
#[tokio::test]
async fn ac_p4_t1g_history_database_down_is_500() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::new(&pool, "fr", "Titre", "Texte.").await?;
    desk.sql("ALTER TABLE article_versions RENAME TO article_versions_hors_service").await?;
    for uri in [desk.path.clone(), format!("{}/1", desk.path)] {
        assert_eq!(desk.reader.get(&uri).await?.0, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
    }
    Ok(())
}

/// Ajout et retrait : un fond des jetons, ni barré ni souligné.
#[tokio::test]
async fn ac_p4_t1g_compare_marks_are_tinted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let res = app(&pool)?.oneshot(Request::get("/static/waqf.css").body(Body::empty())?).await?;
    let css = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    for rule in [
        ".diff :is(ins, del) { text-decoration: none; }",
        ".diff ins { background: var(--fait-fond); }",
        ".diff del { background: var(--alerte-fond); }",
    ] {
        assert!(css.contains(rule), "{rule}");
    }
    Ok(())
}
