//! P1-T21e1 : page « Demandes », recherche et regroupement unique (SPEC F-SEARCH-2, CIBLE écran 09) ; P2-T5a :
//! normalisation et filtres `tag:` `lang:` `from:` (F-SEARCH-1). Données inventées,
//! domaines example.*.
use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, HelpCenter, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<Router> {
    help_app(pool, HelpCenter::Off)
}

fn help_app(pool: &PgPool, help: HelpCenter) -> R<Router> {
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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_help(settings, pool.clone(), clock, help)?)
}

/// Session d'un agent : cookies de session et de CSRF.
struct Agent {
    cookies: String,
    id: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $3, $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .bind(email.split('@').next().unwrap_or_default())
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, domain::AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    let session = format!("__Host-sid={}", token.as_str());
    let res = app.clone().oneshot(Request::get("/inbox").header(header::COOKIE, &session).body(Body::empty())?).await?;
    let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let csrf = csrf.split(';').next().ok_or("cookie vide")?.to_owned();
    Ok(Agent { cookies: format!("{csrf}; {session}"), id })
}

/// Une demande d'un contact nouveau ; renvoie son numéro. `age` : secondes de la dernière activité avant `NOW`.
async fn conv(
    pool: &PgPool,
    name: &str,
    subject: &str,
    assignee: Option<&str>,
    lang: Option<&str>,
    age: i64,
) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT lower($1) || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, assignee_id, language, updated_at)
         SELECT c.id, 'email', $2, 'open', now(), $3::uuid, $4, to_timestamp($5::bigint) FROM c RETURNING number",
    )
    .bind(name)
    .bind(subject)
    .bind(assignee)
    .bind(lang)
    .bind(NOW / 1_000_000 - age)
    .fetch_one(pool)
    .await?)
}

async fn said(pool: &PgPool, n: i64, body: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, $2 FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(body)
    .execute(pool)
    .await?;
    Ok(())
}

async fn tag(pool: &PgPool, slug: &str, fr: &str) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color)
         VALUES ($1, jsonb_build_object('fr', $2::text, 'ar', 'وسم ' || $2::text, 'en', $2::text), '#2e7d32')
         RETURNING id::text",
    )
    .bind(slug)
    .bind(fr)
    .fetch_one(pool)
    .await?)
}

async fn put(pool: &PgPool, n: i64, tag: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO conversation_tags (conversation_id, tag_id) SELECT id, $2::uuid FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(tag)
    .execute(pool)
    .await?;
    Ok(())
}

async fn get(app: &Router, uri: &str, who: Option<&Agent>, lang: &str) -> R<(StatusCode, String)> {
    let mut req = Request::get(uri).header(header::ACCEPT_LANGUAGE, lang);
    if let Some(who) = who {
        req = req.header(header::COOKIE, &who.cookies);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Les groupes de la page, dans l'ordre : (titre sans balises, numéros montrés, numéros derrière « N autres »).
fn groups(html: &str) -> Vec<(String, Vec<String>, Vec<String>)> {
    let numbers = |part: &str| -> Vec<String> {
        part.split(r#"class="res" href="/c/"#).skip(1).filter_map(|p| p.split('"').next().map(str::to_owned)).collect()
    };
    let text = |part: &str| -> String {
        let mut out = String::new();
        let mut inside = false;
        for c in part.chars() {
            match c {
                '<' => inside = true,
                '>' => inside = false,
                c if !inside => out.push(c),
                _ => {}
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    html.split(r#"<section class="groupe""#)
        .skip(1)
        .map(|part| {
            let part = part.split("</section>").next().unwrap_or_default();
            let title =
                part.split("<h2").nth(1).and_then(|h| h.split("</h2>").next()).map(|h| text(&format!("<h2{h}")));
            let (shown, rest) = part.split_once("<details").unwrap_or((part, ""));
            (title.unwrap_or_default(), numbers(shown), numbers(rest))
        })
        .collect()
}

fn ws(n: i64) -> String {
    format!("WS-{n}")
}

#[tokio::test]
async fn ac_p1_t21_search_requires_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (status, _) = get(&app, "/search", None, "fr").await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // Lecture seule (D1) : un observateur cherche aussi.
    let viewer = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    let (status, html) = get(&app, "/search", Some(&viewer), "fr").await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains(r#"id="search-q""#) && html.contains(r#"role="search""#), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_search_rejects_bad_parameters() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    for uri in ["/search?by=mosque", "/search?by=", "/search?period=7d", "/search?by=tag&by=person"] {
        assert_eq!(get(&app, uri, Some(&agent), "fr").await?.0, StatusCode::BAD_REQUEST, "{uri}");
    }
    // Trop long : la page le dit, garde le texte et ne cherche rien.
    let long = "e".repeat(domain::limits::SEARCH_TEXT_MAX_CHARS + 1);
    conv(&pool, "Omar", &long, None, None, 60).await?;
    let (status, html) = get(&app, &format!("/search?q={long}"), Some(&agent), "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="alert""#) && html.contains(&format!(r#"value="{long}""#)), "{html}");
    assert!(groups(&html).is_empty(), "{html}");
    // Que des espaces : pas de recherche, champ vide (et pas d'alerte).
    let html = get(&app, "/search?q=+++", Some(&agent), "fr").await?.1;
    assert!(html.contains(r#"name="q" value="""#) && !html.contains(r#"role="alert""#), "{html}");
    // Très long : lu seulement jusqu'à quatre fois la borne, et rendu tel quel au plus.
    let huge = "e".repeat(10_000);
    let html = get(&app, &format!("/search?q={huge}"), Some(&agent), "fr").await?.1;
    let shown = domain::limits::SEARCH_TEXT_MAX_CHARS * 4;
    assert!(html.contains(&format!(r#"value="{}""#, "e".repeat(shown))), "{html}");
    assert!(!html.contains(&"e".repeat(shown + 1)), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_search_groups_one_way_at_a_time() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "yanis@example.org", "agent").await?;
    let screen = tag(&pool, "screen", "affichage").await?;
    let boxtag = tag(&pool, "box", "boîtier").await?;
    // Du plus récent au plus ancien : a, b, c, d, e ; f ne parle pas d'écran ; g est trop vieille pour la période.
    let a = conv(&pool, "Omar", "Écran éteint depuis hier", Some(&agent.id), Some("fr"), 60).await?;
    let b = conv(&pool, "Nour", "L'écran reste noir", Some(&other.id), Some("ar"), 120).await?;
    let c = conv(&pool, "Sofiane", "Question", None, Some("fr"), 180).await?;
    said(&pool, c, "Mon écran ne s'allume plus <script>").await?;
    let d = conv(&pool, "Bilal", "Écran et boîtier", None, None, 240).await?;
    let e = conv(&pool, "Inès", "Plus rien à l'écran", None, Some("fr"), 300).await?;
    let f = conv(&pool, "Karim", "Facture", None, Some("fr"), 360).await?;
    let g = conv(&pool, "Yasmine", "Vieil écran", None, Some("fr"), 40 * 86_400).await?;
    for n in [a, b, c, d] {
        put(&pool, n, &screen).await?;
    }
    put(&pool, d, &boxtag).await?;
    let q = "/search?q=%C3%A9cran";
    // Par étiquette (par défaut) : du plus grand groupe au plus petit, trois demandes puis les autres repliées ; une
    // demande à deux étiquettes est dans les deux groupes ; « sans étiquette » en dernier.
    let (status, html) = get(&app, q, Some(&agent), "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        groups(&html),
        [
            ("affichage · 4 4 en cours".to_owned(), vec![ws(a), ws(b), ws(c)], vec![ws(d)]),
            ("boîtier · 1 1 en cours".to_owned(), vec![ws(d)], vec![]),
            ("sans étiquette · 1 1 en cours".to_owned(), vec![ws(e)], vec![]),
        ],
        "{html}"
    );
    assert!(!html.contains(&format!("/c/{}", ws(f))) && !html.contains(&format!("/c/{}", ws(g))), "{html}");
    // Le regroupement choisi est marqué ; les autres le changent en gardant les mots.
    assert!(html.contains(r#"href="/search?q=%C3%A9cran&#38;by=person&amp;period=recent""#), "{html}");
    // Ces groupes sont les agents à qui la demande est assignée, pas les contacts : même mot que le filtre (P1-T22j).
    assert!(html.contains(">assignation</a>") && !html.contains(">personne</a>"), "{html}");
    assert!(html.contains(r#"aria-current="true">étiquette"#), "{html}");
    // Colonne d'état : « à moi », le nom du collègue, « libre ».
    for (n, state) in [(a, "à moi"), (b, "<bdi>yanis</bdi>"), (c, "libre")] {
        let row = html.split(&format!(r#"href="/c/{}""#, ws(n))).nth(1).and_then(|r| r.split("</li>").next());
        let row = row.ok_or("ligne absente")?;
        assert!(row.contains(&format!(r#"<span class="q">{state}</span>"#)), "{row}");
    }
    // Par personne : « à moi » pour moi, le nom d'un collègue, « libres » pour personne (toujours en dernier).
    let titles: Vec<String> =
        groups(&get(&app, &format!("{q}&by=person"), Some(&agent), "fr").await?.1).into_iter().map(|g| g.0).collect();
    assert_eq!(titles, ["à moi · 1 1 en cours", "yanis · 1 1 en cours", "libres · 3 3 en cours"]);
    // Par langue : le nom de la langue, écrit dans sa langue.
    let html = get(&app, &format!("{q}&by=language"), Some(&agent), "fr").await?.1;
    let titles: Vec<String> = groups(&html).into_iter().map(|g| g.0).collect();
    assert_eq!(titles, ["Français · 3 3 en cours", "العربية · 1 1 en cours", "langue inconnue · 1 1 en cours"]);
    assert!(html.contains(r#"<bdi lang="ar">العربية</bdi>"#), "{html}");
    // Sans regroupement : une seule liste, sans titre, toutes montrées.
    let all = groups(&get(&app, &format!("{q}&by=none"), Some(&agent), "fr").await?.1);
    assert_eq!(all, [(String::new(), vec![ws(a), ws(b), ws(c), ws(d), ws(e)], vec![])]);
    // Toute la période : la vieille demande revient.
    let all = groups(&get(&app, &format!("{q}&by=none&period=all"), Some(&agent), "fr").await?.1);
    assert_eq!(all.first().map(|g| g.1.len()), Some(6));
    // Aperçu : le dernier message du contact, échappé, de la première demande d'abord.
    let html = get(&app, &format!("{q}&by=none"), Some(&agent), "fr").await?.1;
    assert!(html.contains("Mon écran ne s&#39;allume plus &#60;script&#62;"), "{html}");
    assert!(!html.contains("<script>\n") && !html.contains("plus <script>"), "{html}");
    assert!(html.contains(&format!(r#"id="apercu-open" href="/c/{}""#, ws(a))), "{html}");
    // Par personne, une demande résolue va dans son propre groupe, même si elle m'est attribuée.
    let h = conv(&pool, "Hamza", "Écran réparé", Some(&agent.id), Some("fr"), 400).await?;
    sqlx::query("UPDATE conversations SET status = 'resolved', status_by_kind = 'system' WHERE number = $1")
        .bind(h)
        .execute(&pool)
        .await?;
    let titles: Vec<String> =
        groups(&get(&app, &format!("{q}&by=person"), Some(&agent), "fr").await?.1).into_iter().map(|g| g.0).collect();
    assert_eq!(
        titles,
        ["à moi · 1 1 en cours", "yanis · 1 1 en cours", "résolues ou fermées · 1 0 en cours", "libres · 3 3 en cours"]
    );
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_search_reachable_from_queue_and_palette() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    let (_, html) = get(&app, "/inbox?view=mine", Some(&agent), "fr").await?;
    assert!(html.contains(r#"id="go-search" class="icon-button" href="/search""#), "{html}");
    assert!(
        html.contains(r#"id="palette-view-search" aria-selected="false" data-run="go" data-href="/search""#),
        "{html}"
    );
    Ok(())
}

/// Numéros des demandes montrées par la page, dans l'ordre, sans doublon.
fn shown(html: &str) -> Vec<String> {
    let mut out: Vec<String> =
        groups(html).into_iter().flat_map(|(_, shown, rest)| shown.into_iter().chain(rest)).collect();
    out.dedup();
    out
}

#[tokio::test]
async fn ac_p2_t5_search_page_normalizes_and_filters() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    let arabic = conv(&pool, "Bilal", "وقت الأَذان في المَسْجِد", None, Some("ar"), 60).await?;
    let french = conv(&pool, "Omar", "Écran de la Mosquée", None, Some("fr"), 120).await?;
    let id = tag(&pool, "panne-ecran", "Panne").await?;
    put(&pool, french, &id).await?;
    let n = |n: i64| format!("WS-{n}");
    let page = |q: &str| format!("/search?q={}&by=none", url_encode(q));
    assert_eq!(shown(&get(&app, &page("اذان"), Some(&agent), "ar").await?.1), [n(arabic)]);
    assert_eq!(shown(&get(&app, &page("مسجد"), Some(&agent), "ar").await?.1), [n(arabic)]);
    assert_eq!(shown(&get(&app, &page("mosquee"), Some(&agent), "fr").await?.1), [n(french)]);
    assert_eq!(shown(&get(&app, &page("tag:panne-ecran"), Some(&agent), "fr").await?.1), [n(french)]);
    assert_eq!(shown(&get(&app, &page("lang:ar"), Some(&agent), "fr").await?.1), [n(arabic)]);
    assert_eq!(shown(&get(&app, &page("from:omar@example.net"), Some(&agent), "fr").await?.1), [n(french)]);
    // Le numéro d'une demande, seul, la fait trouver (P1-T22j).
    assert_eq!(shown(&get(&app, &page(&n(arabic)), Some(&agent), "fr").await?.1), [n(arabic)]);
    // Le champ garde ce qui a été tapé, filtres compris.
    let html = get(&app, &page("écran tag:panne-ecran"), Some(&agent), "fr").await?.1;
    assert!(html.contains(r#"value="écran tag:panne-ecran""#) && !html.contains(r#"role="alert""#), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t5_search_page_refuses_bad_filters() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    conv(&pool, "Omar", "Écran", None, Some("fr"), 60).await?;
    let cases = [
        ("tag:Panne", "fr", "Filtre tag: mal formé"),
        ("lang:arabe", "fr", "Filtre lang: mal formé"),
        ("from:omar", "fr", "Filtre from: mal formé"),
        ("tag:a tag:b", "fr", "Filtre tag: répété"),
        ("lang:ar lang:fr", "en", "lang: filter repeated"),
        ("from:a@example.org from:b@example.org", "fr", "Filtre from: répété"),
        ("from:omar", "ar", "المرشح \u{2066}from:\u{2069} غير صحيح"),
    ];
    for (q, lang, message) in cases {
        let (status, html) = get(&app, &format!("/search?q={}", url_encode(q)), Some(&agent), lang).await?;
        assert_eq!(status, StatusCode::OK, "{q}");
        assert!(html.contains(r#"role="alert""#) && html.contains(message), "{q} : {html}");
        assert!(html.contains(&format!(r#"value="{q}""#)) && html.contains(r#"aria-invalid="true""#), "{q} : {html}");
        // Rien n'est cherché, et « aucune demande » n'est pas annoncé.
        assert!(groups(&html).is_empty() && !html.contains(r#"class="list-empty""#), "{q} : {html}");
    }
    Ok(())
}

fn url_encode(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

#[tokio::test]
async fn ac_p2_t5_search_page_nothing_to_search() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    conv(&pool, "Omar", "Écran", None, Some("fr"), 60).await?;
    for (lang, message) in [("fr", "Rien à chercher"), ("ar", "لا شيء للبحث عنه"), ("en", "Nothing to search")]
    {
        let (status, html) = get(&app, &format!("/search?q={}", url_encode("َ ـ")), Some(&agent), lang).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(r#"role="alert""#) && html.contains(message), "{lang} : {html}");
        assert!(groups(&html).is_empty(), "{html}");
    }
    Ok(())
}

/// Un article de la collection `ecran` ; publié si `live`. Renvoie son identifiant.
async fn article(pool: &PgPool, author: &str, (lang, slug): (&str, &str), title: &str, live: bool) -> R<String> {
    sqlx::query(
        "INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{\"fr\":\"Écran\"}') ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "WITH n AS (SELECT gen_random_uuid() AS id)
         INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT n.id, (SELECT id FROM kb_collections), n.id, $1, $2, $3, 'La veille.', $4::uuid, now() FROM n
         RETURNING id::text",
    )
    .bind(lang)
    .bind(slug)
    .bind(title)
    .bind(author)
    .fetch_one(pool)
    .await?;
    if live {
        sqlx::query(
            "INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
             VALUES ($1::uuid, 1, $2, 'La veille.', $3::uuid, now())",
        )
        .bind(&id)
        .bind(title)
        .bind(author)
        .execute(pool)
        .await?;
        sqlx::query("UPDATE articles SET status = 'published', live_version = 1 WHERE id = $1::uuid")
            .bind(&id)
            .execute(pool)
            .await?;
    }
    Ok(id)
}

/// La section « Articles d'aide » de la page, vide si elle n'y est pas.
fn help_section(html: &str) -> &str {
    let after = html.split_once(r#"<section class="aide-articles""#).map(|(_, after)| after);
    after.and_then(|after| after.split("</section>").next()).unwrap_or_default()
}

#[tokio::test]
async fn ac_p2_t29_search_shows_published_help_articles_apart() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = help_app(&pool, HelpCenter::Public)?;
    let viewer = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    conv(&pool, "Omar", "veille de l'écran", None, None, 60).await?;
    article(&pool, &viewer.id, ("fr", "veille"), "Veille <script>x()</script> & \"fin\"", true).await?;
    article(&pool, &viewer.id, ("ar", "sukun"), "veille السكون", true).await?;
    article(&pool, &viewer.id, ("fr", "secret"), "Veille secrète", false).await?;

    let html = get(&app, "/search?q=veille", Some(&viewer), "fr").await?.1;
    let section = help_section(&html);
    assert!(section.contains("Articles d’aide"), "{html}");
    assert!(section.contains(r#"href="/fr/ecran/veille""#) && section.contains(r#"href="/ar/ecran/sukun""#), "{html}");
    assert!(section.contains(r#"<bdi lang="ar" dir="rtl">veille السكون</bdi>"#), "{section}");
    assert!(section.contains("&#60;script&#62;") && !html.contains("<script>x()"), "{section}");
    assert!(!html.contains("secr"), "{section}");
    // La liste des demandes ne change pas : la section n'ajoute aucune ligne au clavier.
    assert!(!section.contains(r#"class="res""#), "{section}");
    assert_eq!(groups(&html).iter().map(|g| g.1.len()).sum::<usize>(), 1, "{html}");

    let section = get(&app, "/search?q=veille+lang%3Aar", Some(&viewer), "fr").await?.1;
    let section = help_section(&section);
    assert!(section.contains("/ar/ecran/sukun") && !section.contains("/fr/ecran/veille"), "{section}");

    // Sans mot, rien trouvé, filtre de demande, recherche refusée : pas de section.
    for q in ["", "lang%3Afr", "introuvable", "veille+tag%3Aecran", "veille+from%3Aomar%40example.net", "tag%3A"] {
        let html = get(&app, &format!("/search?q={q}"), Some(&viewer), "fr").await?.1;
        assert!(!html.contains("aide-articles"), "{q} : {html}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t29_help_center_off_links_only_editors_inside() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = help_app(&pool, HelpCenter::Off)?;
    let viewer = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let id = article(&pool, &admin.id, ("fr", "veille"), "Veille", true).await?;
    let html = get(&app, "/search?q=veille", Some(&viewer), "fr").await?.1;
    assert!(!html.contains("aide-articles"), "{html}");
    let html = get(&app, "/search?q=veille", Some(&admin), "fr").await?.1;
    assert!(help_section(&html).contains(&format!(r#"href="/kb/{id}""#)), "{html}");
    assert!(!html.contains("/fr/ecran/veille"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t29_article_failure_leaves_requests_alone() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = help_app(&pool, HelpCenter::Public)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    conv(&pool, "Omar", "veille de l'écran", None, None, 60).await?;
    article(&pool, &agent.id, ("fr", "veille"), "Veille", true).await?;
    // Table retenue : la lecture des articles est coupée par la base, la page répond quand même.
    let mut held = pool.begin().await?;
    sqlx::query("LOCK TABLE kb_collections IN ACCESS EXCLUSIVE MODE").execute(&mut *held).await?;
    let asked = std::time::Instant::now();
    let (status, html) = get(&app, "/search?q=veille", Some(&agent), "fr").await?;
    assert!(asked.elapsed() < domain::limits::HELP_READ_TIMEOUT * 2, "{:?}", asked.elapsed());
    held.rollback().await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(!html.contains("aide-articles"), "{html}");
    assert_eq!(groups(&html).iter().map(|g| g.1.len()).sum::<usize>(), 1, "{html}");
    Ok(())
}
