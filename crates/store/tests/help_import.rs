//! P4-T3a : reprise des articles d'un ancien outil (F-HC-4, AC-HC-1). Jeu inventé : `kb/tests/fixtures/articles-import`.

mod common;

use std::path::Path;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::article::{ArticleState, EditStep};
use domain::article_image::cited;
use domain::authz::CanImportContent;
use domain::import_key::ImportKey;
use domain::{AgentId, ArticleId, EmailAddress, Timestamp, limits};
use kb::help_import::{HelpFile, read};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::pool::PoolConnection;
use store::articles::{self, Article, ArticlesError, Freshness, Link};
use store::help_import::{self, Outcome, Refusal, Report};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_798_000_000_000_001;
const SAMPLE: &str = include_str!("../../kb/tests/fixtures/articles-import/articles.json");

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

struct Desk {
    conn: PoolConnection<sqlx::Postgres>,
    cap: CanImportContent,
}

async fn desk(pool: &PgPool) -> R<Desk> {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'A@example.org', 'A', 'admin')")
        .bind(AGENT)
        .execute(pool)
        .await?;
    let cap = testkit::erasure::content_capability(AgentId::parse(AGENT)?);
    Ok(Desk { conn: pool.acquire().await?, cap })
}

/// Une image du jeu d'essai, lue comme le fait la commande.
fn image(name: &ImportKey) -> Option<Vec<u8>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kb/tests/fixtures/articles-import/images");
    std::fs::read(dir.join(name.as_str())).ok()
}

impl Desk {
    async fn import(&mut self, file: &HelpFile) -> R<Result<Report, ArticlesError>> {
        let (report, done) = help_import::import(&mut self.conn, &self.cap, file, image, now()?).await;
        Ok(done.map(|()| report))
    }
    async fn count(&mut self, sql: &'static str) -> R<i64> {
        Ok(sqlx::query_scalar(sql).fetch_one(&mut *self.conn).await?)
    }
    async fn find(&mut self, key: &str, lang: &str) -> R<Article> {
        let id: String = sqlx::query_scalar("SELECT id::text FROM articles WHERE import_key = $1 AND locale = $2")
            .bind(key)
            .bind(lang)
            .fetch_one(&mut *self.conn)
            .await?;
        Ok(articles::get(&mut self.conn, ArticleId::parse(&id)?).await?)
    }
}

const ARTICLES: &str = "SELECT count(*) FROM articles";
const IMAGES: &str = "SELECT count(*) FROM article_images";

/// AC-HC-1 : tous les articles, dans toutes leurs langues, en brouillon, avec leurs images et leurs liens ; une seconde
/// passe ne crée aucun doublon et ne réécrit rien.
#[tokio::test]
async fn ac_p4_t3_import_keeps_every_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let file = read(SAMPLE.as_bytes())?;
    let report = desk.import(&file).await??;
    assert_eq!((report.imported(), report.refused()), (8, 0), "{report}");
    assert_eq!(
        report.to_string(),
        "à revoir : article note-3 (en) : lien pas affiché : « Old page »\n8 repris, 0 déjà là, 0 refusé(s)"
    );
    for article in file.articles.iter().flatten() {
        let original = desk.find(article.key.as_str(), article.texts[0].locale.as_str()).await?;
        for (at, text) in article.texts.iter().enumerate() {
            let found = desk.find(article.key.as_str(), text.locale.as_str()).await?;
            let (slug, written) = text.content.as_ref().map_err(|_| "texte refusé")?;
            assert_eq!((&found.slug, &found.text.title), (slug, &written.title));
            assert_eq!((found.state, found.collection), (ArticleState::Draft { live: None }, original.collection));
            let link = if at == 0 { Link::Original } else { Link::Pending { of: original.id } };
            assert_eq!(found.link, link);
        }
    }
    let fr = desk.find("1001", "fr").await?;
    let media = cited(&fr.text.body)?;
    assert_eq!(media.len(), 1);
    assert_eq!(
        fr.text.body.as_str(),
        format!(
            "Ouvrez la page, puis [réglez l'écran](/fr/ecrans/ecran-vide).\n\n![La page des réglages](/media/{})\n\n\
             Voir aussi [le site d'exemple](https://www.example.org/aide).",
            media[0].as_uuid()
        )
    );
    // Une image citée par trois langues n'est rangée qu'une fois.
    assert_eq!(cited(&desk.find("1001", "ar").await?.text.body)?, media);
    assert_eq!(desk.count(IMAGES).await?, 2);
    // Sans page en arabe, un lien mène à la langue d'origine ; dans la même langue sinon.
    let link = |article: &Article, to: &str| article.text.body.as_str().contains(to);
    assert!(link(&desk.find("1001", "ar").await?, "](/fr/ecrans/ecran-vide)"));
    assert!(link(&desk.find("1002", "en").await?, "](/en/premiers-pas/create-account)"));

    let rows = "SELECT count(*) FROM articles WHERE revision = 0";
    let again = desk.import(&file).await??;
    assert_eq!(again.to_string(), "0 repris, 8 déjà là, 0 refusé(s)");
    assert_eq!((desk.count(rows).await?, desk.count(IMAGES).await?), (6, 2));
    let counts: Vec<String> = sqlx::query_scalar(
        "SELECT details ->> 'count' FROM audit.audit_log WHERE action = 'help_center.imported' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(counts, ["8", "0"]);
    Ok(())
}

fn text(lang: &str, slug: &str, body: &str) -> Value {
    json!({"lang": lang, "slug": slug, "title": "T", "body": body})
}

fn article(id: &str, texts: &[Value]) -> Value {
    json!({"id": id, "collection": "c", "origin": "fr", "texts": texts})
}

fn file(articles: &[Value]) -> R<HelpFile> {
    let shelf = json!([{"slug": "c", "titles": [{"lang": "fr", "title": "C"}]}]);
    Ok(read(json!({"format": 1, "collections": shelf, "articles": articles}).to_string().as_bytes())?)
}

/// Le rapport nomme chaque refus ; rien d'un texte refusé ne reste, et le reste passe. Corrigé puis relancé, seul ce qui
/// manquait arrive, rattaché au même original.
#[tokio::test]
async fn ac_p4_t3_import_report_names_every_refusal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let deep = "*a **b ".repeat(20) + &"b** a* ".repeat(20);
    let broken = [
        article(
            "ok",
            &[
                text("fr", "ok", "x"),
                text("ar", "É", "x"),
                text("en", "ok", "![a](images/reglages.png) ![b](images/no.png)"),
            ],
        ),
        article("taken", &[text("fr", "ok", "![a](images/reglages.png)"), text("en", "taken", "x")]),
        article("lost", &[text("fr", "lost", "[x](article:gone)")]),
        article("half", &[text("fr", "half", "[x](images/a.png)")]),
        article("deep", &[text("fr", "deep", &deep)]),
        json!({"id": "shelf", "collection": "unknown", "origin": "fr", "texts": [text("fr", "shelf", "x")]}),
        json!({"id": "shape"}),
        json!({}),
    ];
    let report = desk.import(&file(&broken)?).await??;
    assert_eq!(
        report.to_string(),
        "refusé : article ok (ar) : adresse de page invalide\n\
         refusé : article ok (en) : image « no.png » absente ou illisible dans le dossier\n\
         refusé : article taken (fr) : adresse déjà prise dans cette langue\n\
         refusé : article taken (en) : le texte d'origine n'est pas repris : corriger, puis relancer\n\
         refusé : article lost (fr) : lien vers l'article « gone », absent du fichier ou refusé à la lecture\n\
         refusé : article half (fr) : lien vers une image du dossier ou un article mal écrit\n\
         refusé : article deep (fr) : affichage impossible : listes, citations ou mises en forme trop imbriquées\n\
         refusé : article shelf (fr) : collection inconnue\n\
         refusé : article n° 7 (shape) : clé inconnue, manquante ou de mauvais type\n\
         refusé : article n° 8 : clé inconnue, manquante ou de mauvais type\n\
         2 repris, 0 déjà là, 10 refusé(s)"
    );
    assert_eq!((desk.count(ARTICLES).await?, desk.count(IMAGES).await?), (1, 0));

    // L'original a été corrigé et publié entre-temps : il reste tel quel.
    let original = desk.find("ok", "fr").await?;
    sqlx::query("UPDATE articles SET title = 'Corrigé' WHERE id = $1::uuid")
        .bind(original.id.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let fixed =
        [article("ok", &[text("fr", "ok", "y"), text("ar", "ok", "x"), text("en", "ok", "![a](images/reglages.png)")])];
    let report = desk.import(&file(&fixed)?).await??;
    assert_eq!(report.to_string(), "2 repris, 2 déjà là, 0 refusé(s)");
    assert_eq!(desk.find("ok", "en").await?.link, Link::Pending { of: original.id });
    assert_eq!(desk.find("ok", "fr").await?.text.title.as_str(), "Corrigé");
    assert_eq!(desk.count(IMAGES).await?, 1);
    Ok(())
}

/// Un fichier corrigé qui change la langue d'origine ne coupe pas l'article en deux.
#[tokio::test]
async fn ac_p4_t3_changed_origin_keeps_one_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    desk.import(&file(&[article("a", &[text("fr", "a", "x")])])?).await??;
    let mut changed = article("a", &[text("fr", "a", "x"), text("en", "a", "x")]);
    changed["origin"] = json!("en");
    desk.import(&file(&[changed])?).await??;
    let original = desk.find("a", "fr").await?;
    assert_eq!((original.link, desk.find("a", "en").await?.link), (Link::Original, Link::Pending { of: original.id }));
    Ok(())
}

/// Une image refusée (trop lourde, autre format) et une collection de trop se disent aussi.
#[tokio::test]
async fn ac_p4_t3_bad_image_and_full_shelves_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let one = file(&[article("a", &[text("fr", "a", "![x](images/x)")])])?;
    for (content, said) in [
        (b"texte".to_vec(), "image « x » : format d'image non accepté"),
        (vec![0; limits::ARTICLE_IMAGE_MAX_BYTES + 1], "image « x » : image trop lourde"),
    ] {
        let read = |_: &ImportKey| Some(content.clone());
        let (report, done) = help_import::import(&mut desk.conn, &desk.cap, &one, read, now()?).await;
        done?;
        assert!(report.to_string().contains(&format!("refusé : article a (fr) : {said}")), "{report}");
    }
    sqlx::query(
        "INSERT INTO kb_collections (slug, titles) SELECT 's' || n, '{\"fr\":\"S\"}' FROM generate_series(2, $1) n",
    )
    .bind(i32::try_from(limits::KB_COLLECTIONS_MAX)?)
    .execute(&pool)
    .await?;
    let shelf = json!([{"slug": "neuve", "titles": [{"lang": "fr", "title": "N"}]}, {"slug": "X"}]);
    let full = read(json!({"format": 1, "collections": shelf, "articles": []}).to_string().as_bytes())?;
    let report = desk.import(&full).await??;
    let outcomes: Vec<(&str, bool)> = report
        .lines
        .iter()
        .map(|l| (l.about.as_str(), l.outcome == Outcome::Refused(Refusal::Store(ArticlesError::TooMany))))
        .collect();
    assert_eq!(outcomes, [("collection neuve", true), ("collection n° 2", false)]);
    Ok(())
}

/// Un lien suit l'adresse de sa cible en base ; une cible refusée, ou reprise ailleurs, est signalée dans le texte qui la
/// cite, car il n'est plus jamais réécrit.
#[tokio::test]
async fn ac_p4_t3_link_to_a_refused_article_reported() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let citing = |id: &str| article(id, &[text("fr", id, "[x](article:b)"), text("ar", id, "[x](article:b)")]);
    let target = |slug: &str, ar: &str| article("b", &[text("fr", slug, "x"), text("ar", ar, "x")]);
    // « b » (fr) est refusé au rangement, et « b » (ar) à la lecture : son lien visait la page française.
    let first = [article("other", &[text("fr", "ok", "x")]), citing("a"), target("ok", "É")];
    assert_eq!(
        desk.import(&file(&first)?).await??.to_string(),
        "refusé : article b (fr) : adresse déjà prise dans cette langue\n\
         refusé : article b (ar) : le texte d'origine n'est pas repris : corriger, puis relancer\n\
         à revoir : article a (fr) : lien vers l'article « b », pas repris à cette adresse\n\
         à revoir : article a (ar) : lien vers l'article « b », pas repris à cette adresse\n\
         4 repris, 0 déjà là, 2 refusé(s)"
    );
    desk.import(&file(&[target("b-2", "b-2")])?).await??;
    // L'équipe a changé l'adresse depuis : c'est elle qui sert, pas celle du fichier.
    sqlx::query("UPDATE articles SET slug = 'b-3' WHERE import_key = 'b' AND locale = 'fr'").execute(&pool).await?;
    let report = desk.import(&file(&[citing("d"), target("b-2", "b-2")])?).await??;
    assert_eq!(report.to_string(), "2 repris, 3 déjà là, 0 refusé(s)");
    assert!(desk.find("d", "fr").await?.text.body.as_str().ends_with("/b-3)"));
    Ok(())
}

/// P4-T3b : les anciennes adresses entrent avec leur texte ; déjà prise, une adresse refuse le texte entier.
#[tokio::test]
async fn ac_p4_t3_old_addresses_come_with_their_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let with = |slug: &str, old: &[&str]| {
        let mut text = text("fr", slug, "x");
        text["old_paths"] = json!(old);
        article(slug, &[text])
    };
    let all = [with("a", &["/fr/articles/1-%C3%A9", "/articles/1"]), with("b", &["/articles/2", "/articles/1"])];
    assert_eq!(
        desk.import(&file(&all)?).await??.to_string(),
        "refusé : article b (fr) : ancienne adresse déjà prise par un autre texte\n2 repris, 0 déjà là, 1 refusé(s)"
    );
    let kept: Vec<String> = sqlx::query_scalar(
        "SELECT from_path FROM redirects r JOIN articles a ON a.id = r.article_id WHERE a.import_key = 'a' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(kept, ["/articles/1", "/fr/articles/1-é"]);
    assert_eq!((desk.count("SELECT count(*) FROM redirects").await?, desk.count(ARTICLES).await?), (2, 1));
    // Un article déjà repris reçoit les adresses qui manquent, jamais celle d'un autre.
    let again = [with("a", &["/articles/1", "/articles/3"]), with("b", &["/articles/2"])];
    assert_eq!(
        desk.import(&file(&again)?).await??.to_string(),
        "déjà là : article a (fr) : 1 ancienne(s) adresse(s) ajoutée(s)\n1 repris, 2 déjà là, 0 refusé(s)"
    );
    let again = [with("a", &["/articles/2", "/articles/4"]), with("b", &["/articles/2"])];
    assert_eq!(
        desk.import(&file(&again)?).await??.to_string(),
        "refusé : article a (fr) : ancienne adresse déjà prise par un autre texte\n0 repris, 2 déjà là, 1 refusé(s)"
    );
    assert_eq!(desk.count("SELECT count(*) FROM redirects").await?, 4);
    let changed = as_role(&mut desk.conn, "app_rw", "UPDATE redirects SET from_path = '/x'").await?;
    assert_eq!(changed.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    Ok(())
}

/// Un import arrêté en route rend quand même le rapport de ce qui est repris, noté à l'audit ; relancer reprend la suite.
#[tokio::test]
async fn ac_p4_t3_interrupted_import_keeps_its_report() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION pg_temp.stop() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'occupé' USING ERRCODE = '55P03'; END $$;
         CREATE TRIGGER stop BEFORE INSERT ON articles FOR EACH ROW WHEN (NEW.slug = 'b') EXECUTE FUNCTION pg_temp.stop()",
    )
    .execute(&mut *desk.conn)
    .await?;
    let all = file(&[article("a", &[text("fr", "a", "[x](http://e.org)")]), article("b", &[text("fr", "b", "x")])])?;
    let (report, done) = help_import::import(&mut desk.conn, &desk.cap, &all, image, now()?).await;
    assert_eq!(done, Err(ArticlesError::Busy));
    assert_eq!(
        report.to_string(),
        "à revoir : article a (fr) : lien pas affiché : « x »\n2 repris, 0 déjà là, 0 refusé(s)"
    );
    const NOTED: &str = "SELECT count(*) FROM audit.audit_log WHERE action = 'help_center.imported'";
    assert_eq!(desk.count(NOTED).await?, 1);
    // Arrêté avant d'avoir rien repris : rien à noter.
    assert_eq!(desk.import(&all).await?, Err(ArticlesError::Busy));
    assert_eq!(desk.count(NOTED).await?, 1);
    sqlx::query("DROP TRIGGER stop ON articles").execute(&mut *desk.conn).await?;
    assert_eq!(desk.import(&all).await??.to_string(), "1 repris, 2 déjà là, 0 refusé(s)");
    assert_eq!(desk.count(NOTED).await?, 2);
    Ok(())
}

/// Sans place pour une image de plus, le rapport dit d'attendre les copies.
#[tokio::test]
async fn ac_p4_t3_full_image_shelf_says_to_wait() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    sqlx::query(
        "INSERT INTO article_images (source, author_id, created_at) SELECT 'x', $1::uuid, now() FROM generate_series(1, $2)",
    )
    .bind(AGENT)
    .bind(i32::try_from(limits::ARTICLE_IMAGES_STORED_USUAL)?)
    .execute(&pool)
    .await?;
    let report = desk.import(&file(&[article("a", &[text("fr", "a", "![x](images/reglages.png)")])])?).await??;
    assert!(report.to_string().contains("article a (fr) : plus de place pour les images en attente"), "{report}");
    Ok(())
}

/// Le compte doit être actif et avoir les deux droits ; sinon rien n'est repris.
#[tokio::test]
async fn ac_p4_t3_import_needs_an_active_publisher() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    let sample = read(SAMPLE.as_bytes())?;
    let email = EmailAddress::parse("a@example.org")?;
    assert_eq!(help_import::account(&mut desk.conn, &email).await?, Some(AgentId::parse(AGENT)?));
    assert_eq!(help_import::account(&mut desk.conn, &EmailAddress::parse("b@example.org")?).await?, None);
    for grants in ["{}", "{kb_edit}", "{kb_publish}"] {
        sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
        sqlx::query("DELETE FROM agent_grants").execute(&pool).await?;
        sqlx::query(
            "INSERT INTO agent_grants (agent_id, grant_name, granted_at)
             SELECT $1::uuid, g, now() FROM unnest($2::text::agent_grant[]) AS g",
        )
        .bind(AGENT)
        .bind(grants)
        .execute(&pool)
        .await?;
        assert_eq!(desk.import(&sample).await?, Err(ArticlesError::Denied), "{grants}");
        // La transaction abandonnée ne finit qu'à la requête suivante : sans elle, le compte resterait verrouillé.
        assert_eq!(desk.count(ARTICLES).await?, 0);
    }
    sqlx::query("UPDATE agents SET role = 'admin', disabled_at = now()").execute(&pool).await?;
    assert_eq!(desk.import(&sample).await?, Err(ArticlesError::Denied));
    assert_eq!(help_import::account(&mut desk.conn, &email).await?, None);
    assert_eq!(desk.count("SELECT count(*) FROM kb_collections").await?, 0);
    Ok(())
}

/// Une traduction reprise ne se publie pas avant d'être comparée à son original ; elle suit ensuite la règle commune.
#[tokio::test]
async fn ac_p4_t3_imported_translation_compared_before_going_public() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    desk.import(&read(SAMPLE.as_bytes())?).await??;
    let (edit, publish) = (desk.cap.edit_help_center(), desk.cap.publish_help_center());
    let (original, translation) = (desk.find("note-3", "en").await?, desk.find("1002", "en").await?);
    let source = desk.find("1002", "fr").await?;
    assert_eq!(original.link, Link::Original);

    let at = (translation.id, translation.revision);
    let at = (at.0, articles::revise(&mut desk.conn, &edit, at, &translation.text, None, now()?).await?);
    let at = (at.0, articles::edit_step(&mut desk.conn, &edit, at, EditStep::Submit, now()?).await?);
    assert_eq!(articles::publish(&mut desk.conn, &publish, at, now()?).await, Err(ArticlesError::Pending));
    let listed = store::article_shelf::list(&mut desk.conn).await?.articles;
    let link = listed.iter().find(|a| a.id == translation.id).map(|a| a.link);
    assert_eq!(link, Some(Link::Pending { of: source.id }));

    sqlx::query("UPDATE article_images SET state = 'ready', source = NULL, png = 'x', width = 1, height = 1, settled_at = now()")
        .execute(&pool)
        .await?;
    let first = (
        source.id,
        articles::edit_step(&mut desk.conn, &edit, (source.id, source.revision), EditStep::Submit, now()?).await?,
    );
    let version = articles::publish(&mut desk.conn, &publish, first, now()?).await?;
    let at = (at.0, articles::revise(&mut desk.conn, &edit, at, &translation.text, Some(version), now()?).await?);
    let linked = desk.find("1002", "en").await?.link;
    assert_eq!(linked, Link::Translation { of: source.id, source: version, freshness: Freshness::UpToDate });
    // Comparée une fois, elle ne revient pas en arrière.
    let back = articles::revise(&mut desk.conn, &edit, at, &translation.text, None, now()?).await;
    assert_eq!(back, Err(ArticlesError::Source));
    let at = (at.0, articles::edit_step(&mut desk.conn, &edit, at, EditStep::Submit, now()?).await?);
    articles::publish(&mut desk.conn, &publish, at, now()?).await?;
    Ok(())
}

/// La base refuse aussi : une traduction sans source en ligne ou sans identifiant repris, un doublon, un identifiant changé.
#[tokio::test]
async fn ac_p4_t3_database_keeps_the_import_rules() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    desk.import(&read(SAMPLE.as_bytes())?).await??;
    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT id, 1, title, body_md, author_id, now() FROM articles WHERE import_key = '1001' AND locale = 'en'",
    )
    .execute(&pool)
    .await?;
    for (sql, code) in [
        ("UPDATE articles SET live_version = 1 WHERE import_key = '1001' AND locale = 'en'", CHECK_VIOLATION),
        ("UPDATE articles SET import_key = NULL WHERE import_key = '1001' AND locale = 'en'", CHECK_VIOLATION),
        ("UPDATE articles SET import_key = '.a' WHERE import_key = 'note-3'", CHECK_VIOLATION),
        ("UPDATE articles SET import_key = '1001' WHERE import_key = 'note-3'", "23505"),
    ] {
        assert_eq!(sqlstate(sqlx::query(sql).execute(&pool).await)?.as_deref(), Some(code), "{sql}");
    }
    let changed = as_role(&mut desk.conn, "app_rw", "UPDATE articles SET import_key = 'x'").await?;
    assert_eq!(changed.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    Ok(())
}

/// P2-T58 : une reprise apporte les images de toute une équipe : la limite par personne ne l'arrête pas.
#[tokio::test]
async fn ac_p2_t58_import_ignores_the_limit_per_person() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut desk = desk(&pool).await?;
    sqlx::query("UPDATE service_settings SET person_images = 10").execute(&pool).await?;
    sqlx::query("INSERT INTO article_images (source, author_id, created_at) SELECT 'x', $1::uuid, now() FROM generate_series(1, 50)")
        .bind(AGENT)
        .execute(&pool)
        .await?;
    let report = desk.import(&read(SAMPLE.as_bytes())?).await??;
    assert_eq!((report.imported(), report.refused()), (8, 0), "{report}");
    assert_eq!(desk.count(IMAGES).await?, 52);
    Ok(())
}
