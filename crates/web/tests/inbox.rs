//! P1-T8a : liste de l'inbox, sur une vraie base.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<Router> {
    app_with(pool, domain::sla::SlaPolicy::default())
}

fn app_with(pool: &PgPool, sla: domain::sla::SlaPolicy) -> R<Router> {
    app_at(pool, sla, Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))
}

fn app_at(pool: &PgPool, sla: domain::sla::SlaPolicy, clock: Arc<dyn domain::ports::Clock + Send + Sync>) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla,
    };
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Un agent de rôle `role` et le cookie de sa session.
async fn signed_in(pool: &PgPool, email: &str, role: &str) -> R<(AgentId, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let agent = AgentId::parse(&id)?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, agent, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((agent, format!("__Host-sid={}", token.as_str())))
}

async fn get(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, cookie).body(Body::empty())?;
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    let body = to_bytes(res.into_body(), 1 << 22).await?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// Une conversation `subject`, au statut donné, d'un contact « Nadia » ; renvoie son numéro.
async fn conversation(pool: &PgPool, subject: &str, status: &str, assignee: Option<AgentId>) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia' || gen_random_uuid() || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, snoozed_until, status_by_kind, assignee_id)
         SELECT id, 'email', $1, $2::conv_status, now(), CASE WHEN $2 = 'snoozed' THEN now() + interval '1 day' END, CASE WHEN $2 IN ('resolved', 'spam') THEN 'system' END, $3::uuid
         FROM c RETURNING number",
    )
    .bind(subject)
    .bind(status)
    .bind(assignee.map(|a| a.to_string()))
    .fetch_one(pool)
    .await?;
    Ok(number)
}

#[tokio::test]
async fn ac_p1_t8a_requires_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let res = app(&pool)?.oneshot(Request::get("/inbox").body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()), Some("/login?next=%2Finbox"));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8a_views_match_status() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "admin").await?;
    let (other, _) = signed_in(&pool, "b@example.org", "agent").await?;
    conversation(&pool, "sujet-libre", "open", None).await?;
    conversation(&pool, "sujet-mien", "pending", Some(me)).await?;
    conversation(&pool, "sujet-amoi", "open", Some(me)).await?;
    conversation(&pool, "sujet-pause", "snoozed", Some(me)).await?;
    conversation(&pool, "sujet-autre", "open", Some(other)).await?;
    conversation(&pool, "sujet-attente", "pending", None).await?;
    conversation(&pool, "sujet-resolu", "resolved", None).await?;
    conversation(&pool, "sujet-spam", "spam", None).await?;
    conversation(&pool, "sujet-admin", "open", Some(other)).await?;
    let all = ["libre", "mien", "amoi", "pause", "autre", "attente", "resolu", "spam", "admin"];
    for (view, expected) in [
        ("unassigned", &["libre"][..]),
        ("mine", &["amoi"]),
        ("mine-pending", &["mien"]),
        ("mine-snoozed", &["pause"]),
        ("snoozed", &["pause"]),
        ("pending", &["mien", "attente"]),
        ("open", &["libre", "amoi", "autre", "admin"]),
        ("resolved", &["resolu"]),
        ("spam", &["spam"]),
    ] {
        let (status, body) = get(&app, &format!("/inbox?view={view}"), &cookie).await?;
        assert_eq!(status, StatusCode::OK, "{view}");
        for subject in all {
            let shown = body.contains(&format!("sujet-{subject}<"));
            assert_eq!(shown, expected.contains(&subject), "vue {view}, sujet {subject}");
        }
    }
    // « sensitive » n'existe plus (une étiquette suffit, 9 déc. 2026).
    assert_eq!(get(&app, "/inbox?view=sensitive", &cookie).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/inbox?view=open&after=XX-1", &cookie).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Toute l'équipe voit toutes les demandes (décision du propriétaire du 9 déc. 2026) : un `viewer` reçoit la même
/// liste et les mêmes compteurs qu'un admin.
#[tokio::test]
async fn ac_p1_t8a_every_role_sees_every_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let (other, admin) = signed_in(&pool, "a@example.org", "admin").await?;
    conversation(&pool, "sujet-admin", "open", Some(other)).await?;
    conversation(&pool, "sujet-normal", "open", None).await?;
    let (status, seen) = get(&app, "/inbox?view=open", &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(seen.contains("sujet-normal") && seen.contains("sujet-admin"), "{seen}");
    let (_, reference) = get(&app, "/inbox?view=open", &admin).await?;
    for view in ["unassigned", "pending", "open"] {
        assert_eq!(shown_count(&seen, view)?, shown_count(&reference, view)?, "{view}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8a_pagination_bounded_and_stable() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for n in 0..55 {
        conversation(&pool, &format!("page-{n:02}"), "open", None).await?;
    }
    sqlx::query("UPDATE conversations SET updated_at = '2026-01-01'::timestamptz + number * interval '1 minute'")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE conversations SET priority = 'urgent' WHERE subject = 'page-54'").execute(&pool).await?;
    let (_, first) = get(&app, "/inbox?view=open", &cookie).await?;
    let shown = |body: &str| (0..55).filter(|n| body.contains(&format!("page-{n:02}<"))).collect::<Vec<_>>();
    // L'urgente d'abord, puis la plus ancienne activité.
    assert!(first.find("page-54").zip(first.find("page-00")).is_some_and(|(urgent, old)| urgent < old));
    assert_eq!(shown(&first).len(), 50);
    let next = first.split("after=").nth(1).and_then(|rest| rest.split('"').next()).ok_or("lien suivant")?;
    let (_, second) = get(&app, &format!("/inbox?view=open&after={next}"), &cookie).await?;
    let mut all = shown(&first);
    all.extend(shown(&second));
    all.sort_unstable();
    assert_eq!(all, (0..55).collect::<Vec<_>>(), "chaque conversation une fois");
    assert!(!second.contains("after="), "dernière page");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8a_subject_escaped() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    conversation(&pool, "<script>alert(1)</script><img src=x onerror=alert(2)>", "open", None).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(body.contains("&#60;script&#62;alert(1)") || body.contains("&lt;script&gt;alert(1)"), "{body}");
    assert!(!body.contains("<script>alert") && !body.contains("<img src=x"));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8a_bidi_controls_neutralized() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let controls =
        ['\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'];
    let subject: String = controls.iter().map(|c| format!("x{c}")).collect();
    conversation(&pool, &format!("bidi-{subject}"), "open", None).await?;
    sqlx::query("UPDATE contacts SET display_name = 'Nadia' || chr(8238) || 'gpj.exe'").execute(&pool).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(!body.contains(controls), "aucun contrôle bidirectionnel affiché");
    assert!(body.contains("<bdi>bidi-xxxxxxxxx</bdi>"), "{body}");
    assert!(body.contains("<bdi>Nadiagpj.exe</bdi>"), "nom du contact isolé et sans contrôle bidirectionnel");
    Ok(())
}

/// Le compteur affiché dans le lien de la vue `view` ; `None` si le lien n'a pas de compteur, `Err` s'il est absent.
fn shown_count(body: &str, view: &str) -> Result<Option<String>, String> {
    let links: Vec<&str> = body.split(&format!("href=\"/inbox?view={view}\"")).skip(1).collect();
    if links.is_empty() {
        return Err(format!("lien de {view} absent"));
    }
    // « Toutes » est dans la navigation (sans compteur) et sur son onglet (avec).
    Ok(links.iter().find_map(|rest| {
        let link = rest.split("</a>").next()?;
        link.split("<span class=\"count\">").nth(1)?.split("</span>").next().map(str::to_owned)
    }))
}

fn listed(body: &str) -> usize {
    body.matches("<li class=\"conversation\"").count()
}

#[tokio::test]
async fn ac_p1_t8d_view_counts_match_lists() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let (other, _) = signed_in(&pool, "b@example.org", "agent").await?;
    for (subject, status, who) in [
        ("libre-1", "open", None),
        ("libre-2", "open", None),
        ("mien-ouvert", "open", Some(me)),
        ("mien-attente", "pending", Some(me)),
        ("mien-reporte", "snoozed", Some(me)),
        ("mien-resolu", "resolved", Some(me)),
        ("autre-ouvert", "open", Some(other)),
        ("autre-attente", "pending", Some(other)),
        ("attente-libre", "pending", None),
        ("reporte-libre", "snoozed", None),
        ("resolu-1", "resolved", None),
        ("resolu-2", "resolved", None),
        ("spam-1", "spam", None),
    ] {
        conversation(&pool, subject, status, who).await?;
    }
    let (_, home) = get(&app, "/inbox?view=open", &cookie).await?;
    let mut total = 0;
    for view in ["unassigned", "mine", "pending", "open"] {
        let (status, list) = get(&app, &format!("/inbox?view={view}"), &cookie).await?;
        assert_eq!(status, StatusCode::OK, "{view}");
        let shown = shown_count(&home, view)?.ok_or_else(|| format!("compteur absent pour {view}"))?;
        assert_eq!(shown, listed(&list).to_string(), "compteur de la vue {view}");
        total += listed(&list);
    }
    assert!(total >= 10, "le jeu de données couvre bien plusieurs vues : {total}");
    for view in ["resolved", "spam"] {
        assert_eq!(shown_count(&home, view)?, None, "pas de compteur pour {view} (croissance sans borne)");
    }
    Ok(())
}

#[test]
fn ac_p1_t8d_count_capped() {
    for (count, label) in [(0, "0"), (12, "12"), (999, "999"), (1000, "999+"), (250_000, "999+"), (-1, "0")] {
        assert_eq!(domain::inbox::count_label(count), label, "{count}");
    }
}

#[tokio::test]
async fn ac_p1_t8d_shortcut_help_present() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let number = conversation(&pool, "ouverte", "open", None).await?;
    let resolved = conversation(&pool, "close", "resolved", None).await?;
    let dialog = "<dialog id=\"shortcuts-help\"";
    for path in ["/inbox?view=open".to_owned(), format!("/c/WS-{number}")] {
        let (_, body) = get(&app, &path, &agent).await?;
        assert!(body.contains(dialog), "{path} : dialogue d'aide");
        assert!(body.contains("id=\"shortcuts-enabled\""), "{path} : case à cocher");
        assert!(body.contains("id=\"shortcuts-open\""), "{path} : bouton visible (WCAG 2.1.4)");
        assert!(body.contains("<form method=\"dialog\">"), "{path} : fermeture du dialogue");
    }
    let (_, login) = get(&app, "/login", "").await?;
    assert!(!login.contains("shortcuts-"), "pas d'aide sur /login");
    // `data-shortcut="e"` : seulement sur « Résoudre », donc seulement quand il est proposé.
    let (_, open) = get(&app, &format!("/c/WS-{number}"), &agent).await?;
    assert_eq!(open.matches("data-shortcut=\"e\"").count(), 1);
    let button = open.split("data-shortcut=\"e\" title=\"").nth(1).and_then(|rest| rest.split("</button>").next());
    assert!(button.is_some_and(|label| label.ends_with("Résoudre")), "{button:?}");
    let (_, closed) = get(&app, &format!("/c/WS-{resolved}"), &agent).await?;
    assert!(!closed.contains("data-shortcut"), "rien à résoudre sur une conversation résolue");
    let (_, read_only) = get(&app, &format!("/c/WS-{number}"), &viewer).await?;
    assert!(!read_only.contains("data-shortcut"), "un viewer ne résout rien");
    Ok(())
}

/// P1-T20b : une demande reportée n'était dans aucune vue sauf « Ma boîte » de son agent ; la vue « En pause » les
/// montre toutes, avec un compteur, et n'en montre pas d'autres.
#[tokio::test]
async fn ac_p1_t20_snoozed_view_lists_and_counts() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    conversation(&pool, "sujet-reporte-libre", "snoozed", None).await?;
    conversation(&pool, "sujet-reporte-mien", "snoozed", Some(me)).await?;
    conversation(&pool, "sujet-ouvert", "open", None).await?;
    conversation(&pool, "sujet-attente", "pending", None).await?;
    let (status, body) = get(&app, "/inbox?view=snoozed", &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("sujet-reporte-libre<") && body.contains("sujet-reporte-mien<"), "{body}");
    assert!(!body.contains("sujet-ouvert<") && !body.contains("sujet-attente<"), "{body}");
    assert_eq!(listed(&body), 2);
    assert!(body.contains(r#"href="/inbox?view=snoozed""#), "lien de la vue dans la zone des vues");
    assert_eq!(shown_count(&body, "snoozed")?.as_deref(), Some("2"));
    Ok(())
}

/// Une demande ouverte de sujet `subject`, reçue `age_h` heures avant l'horloge de l'application, sans réponse.
async fn opened_hours_ago(pool: &PgPool, subject: &str, age_h: i64) -> R<()> {
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                    SELECT id, 'email', $1, 'open', now() FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT id, 'inbound', contact_id, 'Salam', 'epoch'::timestamptz + ($2 - $3 * 3600000000) * interval '1 microsecond'
         FROM v",
    )
    .bind(subject)
    .bind(NOW)
    .bind(age_h)
    .execute(pool)
    .await?;
    Ok(())
}

/// P2-T4c (F-INBOX-1, F-SLA-1) : « En retard (SLA) » et « Bientôt en retard » listent leurs demandes avec un
/// compteur, et la ligne porte la marque écrite en mots dans chaque vue.
#[tokio::test]
async fn ac_p2_t4_sla_views_list_count_and_mark() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    opened_hours_ago(&pool, "sujet-neuf", 1).await?;
    let (_, calm) = get(&app, "/inbox?view=open", &cookie).await?;
    assert_eq!(shown_count(&calm, "late")?, None, "aucun compteur à zéro");
    assert_eq!(shown_count(&calm, "soon")?, None, "aucun compteur à zéro");
    opened_hours_ago(&pool, "sujet-retard", 30).await?;
    opened_hours_ago(&pool, "sujet-bientot", 22).await?;
    let (status, late) = get(&app, "/inbox?view=late", &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        late.contains("sujet-retard<") && !late.contains("sujet-bientot<") && !late.contains("sujet-neuf<"),
        "{late}"
    );
    assert_eq!(shown_count(&late, "late")?.as_deref(), Some("1"));
    let (status, soon) = get(&app, "/inbox?view=soon", &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(soon.contains("sujet-bientot<") && !soon.contains("sujet-retard<"), "{soon}");
    assert_eq!(shown_count(&soon, "soon")?.as_deref(), Some("1"));
    let (_, open) = get(&app, "/inbox?view=open", &cookie).await?;
    assert_eq!(open.matches("class=\"mark mark-late\"").count(), 1, "une seule ligne en retard");
    assert_eq!(open.matches("class=\"mark mark-soon\"").count(), 1, "une seule ligne bientôt en retard");
    assert!(open.contains("</svg>En retard</span>") && open.contains("</svg>Bientôt en retard</span>"), "{open}");
    Ok(())
}

/// Une horloge qui avance d'une heure à chaque lecture.
struct Hurried(std::sync::atomic::AtomicI64);

impl domain::ports::Clock for Hurried {
    fn now(&self) -> Timestamp {
        let at = self.0.fetch_add(3_600_000_000, std::sync::atomic::Ordering::SeqCst);
        Timestamp::from_unix_micros(at).unwrap_or(Timestamp::EPOCH)
    }
}

/// P2-T56e : le compteur « En retard » et sa liste sont lus au même instant. Une échéance tombe ici à chaque heure : lus l'un
/// après l'autre, le compteur annoncerait une demande que la liste ne montre pas.
#[tokio::test]
async fn ac_p2_t56_late_list_shows_what_is_counted() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let clock = Arc::new(Hurried(std::sync::atomic::AtomicI64::new(NOW)));
    let app = app_at(&pool, domain::sla::SlaPolicy::default(), clock)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for age in 4..24 {
        opened_hours_ago(&pool, &format!("sujet-{age}-heures"), age).await?;
    }
    let (status, late) = get(&app, "/inbox?view=late", &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    let listed = late.matches("-heures<").count();
    assert!((1..20).contains(&listed), "{listed}");
    assert_eq!(shown_count(&late, "late")?, Some(listed.to_string()));
    Ok(())
}

/// P2-T8a : tant que personne n'a enregistré de réglage, les objectifs de `waqf.toml` valent sur les écrans.
#[tokio::test]
async fn ac_p2_t8a_configured_targets_until_first_save() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let long = domain::sla::SlaTargets::from_hours(100, 200)?;
    let app = app_with(&pool, domain::sla::SlaPolicy::default().with(domain::conversation::Priority::Normal, long))?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    opened_hours_ago(&pool, "sujet-trente-heures", 30).await?;
    let (_, late) = get(&app, "/inbox?view=late", &cookie).await?;
    assert_eq!(shown_count(&late, "late")?, None, "objectif de 100 h : {late}");
    opened_hours_ago(&pool, "sujet-cent-dix-heures", 110).await?;
    let (_, late) = get(&app, "/inbox?view=late", &cookie).await?;
    assert_eq!(shown_count(&late, "late")?.as_deref(), Some("1"));
    Ok(())
}

/// P1-T22c : « En retard » est en tête de liste seulement s'il y en a ; sinon elle attend dans « Trier et filtrer ».
#[tokio::test]
async fn ac_p1_t22_late_is_shown_only_when_there_are_some() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    opened_hours_ago(&pool, "sujet-neuf", 1).await?;
    let (_, calm) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(!calm.contains("class=\"liste-retard\""), "{calm}");
    assert_eq!(calm.matches("id=\"view-late\"").count(), 1, "{calm}");
    opened_hours_ago(&pool, "sujet-retard", 30).await?;
    let (_, late) = get(&app, "/inbox?view=mine", &cookie).await?;
    let head = late.split("class=\"liste-retard\"").nth(1).ok_or("retard absent de la tête")?;
    let head = head.split("</p>").next().unwrap_or_default();
    assert!(head.contains("En retard") && head.contains("<span class=\"count\">1</span>"), "{head}");
    assert_eq!(late.matches("id=\"view-late\"").count(), 1, "une seule place : {late}");
    Ok(())
}

/// Un bulletin et son texte français ; `published`, `resolved` et `ends` en heures autour de `NOW`.
async fn bulletin(pool: &PgPool, title: &str, severity: i16, times: [Option<i64>; 3], more: &str) -> R<()> {
    let [published, resolved, ends] = times;
    sqlx::query(
        "WITH b AS (
           INSERT INTO bulletins (severity, status, published_at, resolved_at, ends_at, created_by, created_at)
           SELECT $2, CASE WHEN $5::bigint IS NOT NULL THEN 'resolved' WHEN $4::bigint IS NULL THEN 'investigating'
                      ELSE 'identified' END::bulletin_status,
                  to_timestamp($3 + $4::bigint * 3600), to_timestamp($3 + $5::bigint * 3600),
                  to_timestamp($3 + $6::bigint * 3600), (SELECT min(id::text)::uuid FROM agents), to_timestamp($3)
           RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message, workaround)
         SELECT id, 'fr', $1, 'Nous <cherchons>.', nullif($7, '') FROM b
         UNION ALL SELECT id, 'ar', 'عطل', 'نبحث', NULL FROM b",
    )
    .bind(title)
    .bind(severity)
    .bind(NOW / 1_000_000)
    .bind(published)
    .bind(resolved)
    .bind(ends)
    .bind(more)
    .execute(pool)
    .await?;
    Ok(())
}

/// Le bloc des incidents en cours, s'il est dans la page.
fn incidents(html: &str) -> Option<&str> {
    let (_, rest) = html.split_once(r#"<details class="incidents""#)?;
    rest.split_once("</details>").map(|(block, _)| block)
}

/// F-BULLETIN-2, AC-BULLETIN-2 : les incidents en cours sont en tête de la liste, sur la liste et à côté d'une demande.
#[tokio::test]
async fn ac_p4_t4_current_incidents_above_the_requests() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let (_, admin) = signed_in(&pool, "a@example.org", "admin").await?;
    let number = conversation(&pool, "Horaires", "open", None).await?;
    bulletin(&pool, "Brouillon", 4, [None, None, None], "").await?;
    bulletin(&pool, "Clos", 4, [Some(-5), Some(-1), None], "").await?;
    bulletin(&pool, "Échu", 4, [Some(-5), None, Some(0)], "").await?;
    let (_, html) = get(&app, "/inbox?view=open", &viewer).await?;
    assert_eq!(incidents(&html), None, "rien en cours : aucun bloc");

    bulletin(&pool, "Lenteur", 1, [Some(-1), None, None], "").await?;
    bulletin(&pool, "Écran noir", 3, [Some(-2), None, Some(2)], "Redémarrer & attendre").await?;
    for uri in ["/inbox?view=open".to_owned(), format!("/c/WS-{number}")] {
        let (status, html) = get(&app, &uri, &viewer).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        let block = incidents(&html).ok_or("bloc absent")?;
        let (summary, body) = block.split_once("</summary>").ok_or("titre absent")?;
        assert!(
            summary.contains("Incidents en cours") && summary.contains(r#"<span class="count">2</span>"#),
            "{summary}"
        );
        let (grave, minor) = (body.find("Écran noir").ok_or("grave")?, body.find("Lenteur").ok_or("mineur")?);
        assert!(grave < minor, "le plus grave d'abord");
        assert!(body.contains("Cause trouvée") && body.contains("Nous &#60;cherchons&#62;."), "{body}");
        assert!(body.contains("Redémarrer &#38; attendre"), "{body}");
        assert_eq!(body.matches("Que faire en attendant").count(), 1, "sans contournement, rien n'est annoncé");
        assert_eq!(body.matches("Fin prévue").count(), 1);
        assert!(body.contains(r#"datetime="2026-11-30T"#), "{body}");
        for hidden in ["Brouillon", "Clos", "Échu", "/kb/bulletins"] {
            assert!(!block.contains(hidden), "{uri} : {hidden}");
        }
    }
    // Qui prépare les bulletins y va d'ici ; le texte suit la langue de l'agent.
    // Le lien des bulletins : à qui peut les écrire, pas à qui répond seulement.
    let (_, agent) = signed_in(&pool, "g@example.org", "agent").await?;
    let (_, html) = get(&app, "/inbox?view=open", &agent).await?;
    assert!(incidents(&html).is_some_and(|b| !b.contains("/kb/bulletins")));
    let (_, html) = get(&app, "/inbox?view=open", &admin).await?;
    assert!(incidents(&html).is_some_and(|b| b.contains(r#"href="/kb/bulletins""#)));
    let (_, html) = get(&app, "/inbox?view=open", &format!("{admin}; __Host-waqf-lang=ar")).await?;
    let block = incidents(&html).ok_or("bloc arabe")?;
    assert!(block.contains(r#"lang="ar" dir="rtl""#) && block.contains("عطل") && !block.contains("Lenteur"), "{block}");
    // Sans texte dans la langue de l'agent : le français.
    let (_, html) = get(&app, "/inbox?view=open", &format!("{admin}; __Host-waqf-lang=en")).await?;
    assert!(incidents(&html).is_some_and(|b| b.contains("Lenteur") && b.contains("Current incidents")));

    // P4-T4f : les produits concernés, dans la langue de l'agent ; rien pour un bulletin sans produit.
    sqlx::query(
        "WITH item AS (
           INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
           VALUES ('product', 'ecran', 'Écran mural', 'شاشة', 'Wall screen', 1),
                  ('product', 'horloge', 'Horloge', 'ساعة', 'Clock', 2) RETURNING id)
         INSERT INTO bulletin_products (bulletin_id, item_id)
         SELECT t.bulletin_id, item.id FROM bulletin_texts t, item WHERE t.title = 'Écran noir'",
    )
    .execute(&pool)
    .await?;
    for (lang, line) in [
        ("fr", "Produits concernés : <bdi>Écran mural</bdi>, <bdi>Horloge</bdi>"),
        ("ar", "المنتجات المعنية: <bdi>شاشة</bdi>، <bdi>ساعة</bdi>"),
    ] {
        let (_, html) = get(&app, "/inbox?view=open", &format!("{viewer}; __Host-waqf-lang={lang}")).await?;
        let block = incidents(&html).ok_or("bloc avec produits")?;
        assert_eq!(block.matches(line).count(), 1, "{block}");
    }

    // Un bulletin abîmé ne coupe pas l'accès aux demandes.
    sqlx::query("ALTER TABLE bulletin_texts DROP CONSTRAINT bulletin_texts_title_check").execute(&pool).await?;
    sqlx::query("UPDATE bulletin_texts SET title = ''").execute(&pool).await?;
    let (status, html) = get(&app, "/inbox?view=open", &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(incidents(&html).is_none() && html.contains("Horaires"));
    Ok(())
}

async fn message(pool: &PgPool, number: i64, kind: &str, delivery: &str, body: &str, age: i32) -> R<()> {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery, created_at)
         SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
                CASE WHEN $2 <> 'inbound' THEN (SELECT id FROM agents LIMIT 1) END,
                $3, $4::message_delivery, now() - make_interval(mins => $5)
         FROM conversations c WHERE c.number = $1",
    )
    .bind(number)
    .bind(kind)
    .bind(body)
    .bind(delivery)
    .bind(age)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ac_p1_t22_failed_reply_marked_in_the_list() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let refused = conversation(&pool, "refusee", "open", None).await?;
    message(&pool, refused, "inbound", "none", "Bonjour", 10).await?;
    message(&pool, refused, "public_reply", "failed", "Salam", 5).await?;
    let mark = "Échec d&#39;envoi";
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(body.contains(mark) || body.contains("Échec d'envoi"), "{body}");
    // L'avis de non-remise, reçu après le refus, ne la lève pas.
    message(&pool, refused, "inbound", "none", "Adresse inconnue", 4).await?;
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         SELECT id, sha256('avis'), sha256('brut'), 'mailer-daemon@example.net', '{}', 'bounce' FROM messages WHERE body_text = 'Adresse inconnue'",
    )
    .execute(&pool)
    .await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(body.contains(mark) || body.contains("Échec d'envoi"), "{body}");
    // Une réponse partie ou un email venu après lève la marque.
    message(&pool, refused, "inbound", "none", "Toujours là", 1).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(!body.contains(mark) && !body.contains("Échec d'envoi"), "{body}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t22_preview_shows_no_bold_marks() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "gras", "open", None).await?;
    message(&pool, n, "inbound", "none", "Calcul 2**3**4", 2).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(body.contains("Calcul 2**3**4"), "un texte reçu reste tel quel : {body}");
    message(&pool, n, "public_reply", "sent", "Un **mot** et **deux mots** ici", 1).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(body.contains("Un mot et deux mots ici"), "{body}");
    // Coupé à la limite au milieu d'un gras : pas d'étoiles seules.
    message(&pool, n, "public_reply", "sent", &format!("Salam **{}**", "a".repeat(200)), 0).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(body.contains("Salam aaaa") && !body.contains("Salam **"), "{body}");
    Ok(())
}

/// P1-T30 : l'aperçu d'une ligne commence par la demande, pas par la salutation ; le message, lui, garde tout.
#[tokio::test]
async fn ac_p1_t30_list_skips_the_greeting() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "salut", "open", None).await?;
    for (kind, delivery, body, kept, age) in [
        ("inbound", "none", "Salam aleykoum,\n\nEcran noir", "Ecran noir", 2),
        ("public_reply", "sent", "Bonjour,\n\nVoici **la** marche", "Voici la marche", 1),
    ] {
        message(&pool, n, kind, delivery, body, age).await?;
        let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
        let preview =
            html.split("class=\"preview\"").nth(1).and_then(|rest| rest.split("</p>").next()).ok_or("aperçu absent")?;
        assert!(preview.contains(kept) && !preview.contains("Salam") && !preview.contains("Bonjour"), "{preview}");
        let (_, html) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
        assert!(html.contains(body.split(',').next().unwrap_or_default()), "{html}");
    }
    Ok(())
}
