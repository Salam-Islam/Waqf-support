//! P5-T12a : `/bot/flows`, la liste modifiable des parcours du bot (BOT §16), sur une vraie base. Le navigateur est essayé dans
//! `e2e/tests/liste-parcours.spec.ts`.

use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::response::AllowedLinks;
use domain::{AgentId, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_796_000_000_000_000;
const ORIGIN: &str = "https://support.example.org";
const OP: &str = "0190a8f0-0000-4000-8000-000000000001";

/// Un sous-parcours rangé au milieu : l'écran ne compte que les parcours.
fn plan() -> Value {
    let blocks =
        |first: u32| json!([{"id": first, "type": "start", "next": first + 1}, {"id": first + 1, "type": "team"}]);
    json!({"format": 3, "responses": [], "flows": [
        {"id": 1, "name": "Application", "kind": "main", "trigger": {"channels": ["app"], "paths": [], "locales": []}, "blocks": blocks(1)},
        {"id": 2, "name": "Numéro", "kind": "sub", "exits": ["Fini"], "blocks": [{"id": 3, "type": "start", "next": 4}, {"id": 4, "type": "sub_end", "exit": 0}]},
        {"id": 3, "name": "Arabe", "kind": "main", "trigger": {"channels": [], "paths": ["/ancien"], "locales": ["ar"]}, "blocks": blocks(5)},
        {"id": 4, "name": "Accueil", "kind": "default", "blocks": blocks(7)}]})
}

struct Bench {
    app: Router,
    pool: PgPool,
    cookie: String,
    csrf: String,
    author: AgentId,
    _db: testkit::db::TestDb,
}

async fn body(res: axum::response::Response) -> R<String> {
    Ok(String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?)
}

impl Bench {
    async fn new(role: &str) -> R<Self> {
        let (pool, db) = testkit::db::fresh().await?;
        let origin = PublicOrigin::parse(ORIGIN)?;
        let settings = Settings {
            client_ip: ClientIpSource::parse("proxy", &origin)?,
            public_origin: origin,
            ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
            csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
            csrf_key_previous: None,
            conversation_prefix: domain::ConversationPrefix::parse("WS")?,
            allowed_links: AllowedLinks::parse(&["site.example.org/fr", "site.example.org/ar"])?,
            reply_cancel: domain::reply::CancelWindow::default(),
            sla: domain::sla::SlaPolicy::default(),
        };
        let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
        let app = web::router_with_bot(settings, pool.clone(), clock, None, (web::BotSource::Off, None))?;
        let id: String = sqlx::query_scalar(
            "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', 'Aïcha', $1::agent_role) RETURNING id::text",
        )
        .bind(role)
        .fetch_one(&pool)
        .await?;
        let author = AgentId::parse(&id)?;
        let (token, hash) = new_session_token()?;
        let mut tx = pool.begin().await?;
        sessions::create(&mut tx, &hash, author, Timestamp::from_unix_micros(NOW)?).await?;
        tx.commit().await?;
        let session = format!("__Host-sid={}", token.as_str());
        let login = Request::get("/login").header(header::COOKIE, &session).body(Body::empty())?;
        let res = app.clone().oneshot(login).await?;
        let set = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?.to_owned();
        let html = body(res).await?;
        let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
        let csrf = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
        let cookie = format!("{}; {session}", set.split(';').next().ok_or("cookie vide")?);
        Ok(Self { app, pool, cookie, csrf, author, _db: db })
    }

    /// Le même, avec ce bot en préparation.
    async fn with(role: &str, plan: &Value) -> R<Self> {
        let bench = Self::new(role).await?;
        bench.keep(plan).await?;
        Ok(bench)
    }

    async fn keep(&self, plan: &Value) -> R {
        sqlx::query(
            "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
             VALUES (1, 3, 0, 20, 5, $1, $2::uuid, now()) ON CONFLICT (id) DO UPDATE SET plan = excluded.plan",
        )
        .bind(plan.to_string())
        .bind(self.author.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get(&self, path: &str) -> R<(StatusCode, String)> {
        let req = Request::get(path).header(header::COOKIE, &self.cookie).header(header::ACCEPT_LANGUAGE, "fr");
        let res = self.app.clone().oneshot(req.body(Body::empty())?).await?;
        Ok((res.status(), body(res).await?))
    }

    async fn post(&self, gesture: &str, form: &[(&str, &str)]) -> R<(StatusCode, HeaderMap, String)> {
        let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
        let req = Request::post(format!("/bot/flows/{gesture}"))
            .header(header::COOKIE, &self.cookie)
            .header("HX-CSRF", &self.csrf)
            .header(header::ORIGIN, ORIGIN)
            .header(header::ACCEPT_LANGUAGE, "fr")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let res = self.app.clone().oneshot(req.body(Body::from(form))?).await?;
        let (status, headers) = (res.status(), res.headers().clone());
        Ok((status, headers, body(res).await?))
    }

    async fn flows(&self) -> R<Vec<Value>> {
        let text: String = sqlx::query_scalar("SELECT plan FROM bot_draft").fetch_one(&self.pool).await?;
        let plan: Value = serde_json::from_str(&text)?;
        Ok(plan.get("flows").and_then(Value::as_array).ok_or("parcours")?.clone())
    }

    async fn ids(&self) -> R<Vec<u64>> {
        Ok(self.flows().await?.iter().filter_map(|flow| flow["id"].as_u64()).collect())
    }

    async fn gestures(&self) -> R<Vec<String>> {
        Ok(sqlx::query_scalar("SELECT gesture FROM bot_draft_ops ORDER BY id").fetch_all(&self.pool).await?)
    }
}

/// La ligne d'un parcours dans la page.
fn row(html: &str, id: u32) -> R<&str> {
    let from = html.split_once(&format!(r#"<li id="parcours-{id}">"#)).ok_or(format!("parcours {id} absent"))?.1;
    Ok(from
        .split(r#"<li id="parcours-"#)
        .next()
        .unwrap_or(from)
        .split("</ol>")
        .next()
        .unwrap_or(from)
        .split("</ul>\n<details")
        .next()
        .unwrap_or(from))
}

/// L'état que renvoie le formulaire `gesture` de ce parcours.
fn was(html: &str, id: u32, gesture: &str) -> R<String> {
    let form = row(html, id)?.split_once(&format!("/bot/flows/{gesture}\"")).ok_or(format!("{gesture} absent"))?.1;
    let value = form.split_once(r#"name="was" value=""#).ok_or("état absent")?.1;
    Ok(value.split('"').next().ok_or("état mal formé")?.to_owned())
}

/// Le texte de la phrase d'état.
fn says(html: &str) -> &str {
    let state = html.split_once(r#"id="parcours-etat""#).and_then(|(_, rest)| rest.split_once('>'));
    state.and_then(|(_, rest)| rest.split('<').next()).unwrap_or_default()
}

#[tokio::test]
async fn ac_p5_t12_list_says_who_sees_each_flow_in_order() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let (status, html) = bench.get("/bot/flows").await?;
    assert_eq!(status, StatusCode::OK);
    let place = |id: u32| html.find(&format!(r#"id="parcours-{id}""#));
    assert!(place(1) < place(3) && place(3) < place(4), "{html}");
    assert!(row(&html, 1)?.contains("<p>Depuis : l’application</p>"), "{html}");
    assert!(row(&html, 3)?.contains("<p>Pages : \u{2066}/ancien\u{2069} ; Langues : Arabe</p>"), "{html}");
    assert!(row(&html, 4)?.contains("<p>Tous les autres visiteurs</p>"), "{html}");
    assert!(row(&html, 4)?.contains(r#"value="Accueil""#), "son nom attend dans son formulaire : {html}");
    // Une page hors de la liste du jour se dit là où on la corrige.
    assert!(row(&html, 3)?.contains("Le Début vise une page non autorisée"), "{html}");
    assert!(!row(&html, 1)?.contains("À corriger"));
    // Le sous-parcours vient après, sans rang ; le dernier n'a ni flèche ni suppression.
    assert!(place(4) < place(2) && row(&html, 2)?.contains("<h3><bdi>Numéro</bdi></h3>"), "{html}");
    assert!(!row(&html, 2)?.contains("parcours-rang") && !row(&html, 2)?.contains("parcours-place"), "{html}");
    let last = row(&html, 4)?;
    assert!(
        !last.contains("/bot/flows/up") && !last.contains("/bot/flows/remove") && !last.contains(r#"name="pages""#)
    );
    // Une flèche nomme le parcours que l'on dépasse ; au bout, il n'y en a plus.
    assert!(
        row(&html, 1)?.contains(r#"aria-label="Placer après : Arabe""#) && !row(&html, 1)?.contains("Placer avant")
    );
    assert!(
        row(&html, 3)?.contains(r#"aria-label="Placer avant : Application""#)
            && !row(&html, 3)?.contains("Placer après")
    );
    assert!(html.contains("Débuts permis : \u{2066}/fr\u{2069}, \u{2066}/ar\u{2069}"), "{html}");
    assert!(!html.contains("Il manque le parcours") && !html.contains("parcours-etat"), "{html}");
    let (_, editor) = bench.get("/bot").await?;
    assert!(editor.contains(r#"<a href="/bot/flows">"#), "{editor}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_only_who_edits_the_bot_changes_the_list() -> R {
    assert_eq!(Bench::with("viewer", &plan()).await?.get("/bot/flows").await?.0, StatusCode::NOT_FOUND);
    // Un agent suit le bot sans le modifier : il lit la liste, sans aucun geste.
    let bench = Bench::with("agent", &plan()).await?;
    let (status, html) = bench.get("/bot/flows").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(row(&html, 3)?.contains("Arabe") && !html.contains("/bot/flows/"), "{html}");
    assert!(row(&html, 2)?.contains("« <bdi>Fini</bdi> »") && !html.contains("nouveau-sous"), "{html}");
    for gesture in ["create", "edit", "up", "down", "remove", "exit-add", "exit-remove"] {
        let form = [("flow", "1"), ("was", "1 3 4"), ("kind", "main"), ("op", OP), ("name", "X"), ("channel", "app")];
        assert_eq!(bench.post(gesture, &form).await?.0, StatusCode::FORBIDDEN, "{gesture}");
    }
    assert_eq!((bench.ids().await?, bench.gestures().await?), (vec![1, 2, 3, 4], vec![]));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_empty_bot_has_no_form() -> R {
    let bench = Bench::new("admin").await?;
    let (status, html) = bench.get("/bot/flows").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Le bot n’a encore aucun parcours.") && !html.contains("hx-post=\"/bot/flows"), "{html}");
    let form = [("kind", "main"), ("op", OP), ("name", "X"), ("channel", "app")];
    let (status, _, html) = bench.post("create", &form).await?;
    assert_eq!((status, says(&html)), (StatusCode::CONFLICT, "Le bot n’a encore aucun parcours."));
    Ok(())
}

/// Les cases partent toujours dans le même ordre : ce qui n'a pas changé n'est pas réécrit, donc rien à faire approuver.
#[tokio::test]
async fn ac_p5_t12_renaming_leaves_the_trigger_alone() -> R {
    for trigger in [
        json!({"channels": ["app", "site"], "paths": [], "locales": []}),
        json!({"channels": ["site", "app"], "paths": ["/fr/b", "/fr/a"], "locales": ["ar", "fr"]}),
    ] {
        let mut plan = plan();
        plan["flows"][0]["trigger"] = trigger.clone();
        let bench = Bench::with("admin", &plan).await?;
        let (_, html) = bench.get("/bot/flows").await?;
        let was = was(&html, 1, "edit")?;
        let mut form =
            vec![("flow", "1"), ("was", was.as_str()), ("name", "Tous"), ("channel", "site"), ("channel", "app")];
        if trigger["locales"] != json!([]) {
            form.extend([("language", "fr"), ("language", "ar"), ("pages", "/fr/a\n/fr/b")]);
        }
        assert_eq!(bench.post("edit", &form).await?.0, StatusCode::OK, "{trigger}");
        let flow = bench.flows().await?.remove(0);
        assert_eq!((&flow["name"], &flow["trigger"]), (&json!("Tous"), &trigger));
    }
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_new_flow_opens_in_the_editor_once() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let form = [
        ("kind", "main"),
        ("op", OP),
        ("name", " Aide en français "),
        ("from", ""),
        ("channel", "site"),
        ("language", "fr"),
        ("language", "en"),
        ("pages", "/fr/aide\r\n\r\n /fr/compte \r\n/fr/aide"),
    ];
    let (status, headers, _) = bench.post("create", &form).await?;
    assert_eq!((status, headers["hx-redirect"].to_str()?), (StatusCode::OK, "/bot?flow=5"));
    // Renvoyé après une coupure : pas créé deux fois, et la page ne laisse pas croire que la correction est gardée.
    let again = [("kind", "main"), ("op", OP), ("name", "Autre nom"), ("channel", "app")];
    let (status, headers, html) = bench.post("create", &again).await?;
    assert_eq!((status, headers.get("hx-redirect")), (StatusCode::OK, None));
    assert!(says(&html).starts_with("Ce parcours était déjà créé."), "{html}");
    assert_eq!(bench.ids().await?, [1, 2, 3, 5, 4]);
    let flow = bench.flows().await?.remove(3);
    assert_eq!(flow["name"], "Aide en français");
    let trigger = json!({"channels": ["site"], "paths": ["/fr/aide", "/fr/compte"], "locales": ["fr", "en"]});
    assert_eq!(flow["trigger"], trigger);
    assert_eq!(flow["blocks"].as_array().map(Vec::len), Some(1));
    // La page suivante a un autre numéro : créer encore crée.
    let (_, html) = bench.get("/bot/flows").await?;
    assert!(!html.contains(OP) && html.contains(r#"name="op" value=""#));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_duplicated_flow_keeps_its_blocks() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let (_, html) = bench.get("/bot/flows?from=4").await?;
    assert!(html.contains(r#"<option value="4" selected>Une copie de « Accueil »</option>"#), "{html}");
    assert_eq!(html.matches(" selected>").count(), 1, "une seule source : {html}");
    assert!(html.contains(r#"<details class="repli" id="nouveau" open>"#), "{html}");
    let (_, html) = bench.get("/bot/flows?from=2").await?;
    assert!(html.contains(r#"<details class="repli" id="nouveau">"#), "un sous-parcours ne se copie pas ici");
    assert!(html.contains(r#"<details class="repli" id="nouveau-sous" open>"#), "{html}");
    assert!(html.contains(r#"<option value="2" selected>Une copie de « Numéro »</option>"#), "{html}");
    assert_eq!(html.matches(" selected>").count(), 1, "une seule source : {html}");
    let form = [("kind", "main"), ("op", OP), ("name", "Site"), ("from", "4"), ("channel", "site")];
    assert_eq!(bench.post("create", &form).await?.0, StatusCode::OK);
    let flow = bench.flows().await?.remove(3);
    assert_eq!((&flow["id"], &flow["kind"]), (&json!(5), &json!("main")));
    assert_eq!(flow["blocks"], json!([{"id": 20, "type": "start", "next": 21}, {"id": 21, "type": "team"}]));
    assert_eq!(bench.gestures().await?, ["copy_flow"]);
    // Un parcours supprimé depuis, ou un sous-parcours : rien n'est créé, la saisie reste.
    for from in ["9", "2"] {
        let form = [
            ("kind", "main"),
            ("op", "0190a8f0-0000-4000-8000-000000000002"),
            ("name", "Autre"),
            ("from", from),
            ("channel", "site"),
        ];
        let (status, _, html) = bench.post("create", &form).await?;
        assert_eq!(
            (status, says(&html)),
            (StatusCode::CONFLICT, "Ce parcours n’existe plus : une autre personne l’a supprimé.")
        );
        assert!(html.contains(r#"value="Autre""#), "{html}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_refused_trigger_keeps_what_was_typed() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let many: Vec<String> = (0..11).map(|n| format!("/fr/{n}")).collect();
    let many = many.join("\n");
    let site = ("channel", "site");
    let cases: [(&[(&str, &str)], &str); 9] = [
        (&[("name", ""), site], "donnez au parcours un nom court"),
        (&[("name", "Écrire à a@b.fr"), site], "donnez au parcours un nom court"),
        (&[("name", "Vide")], "choisissez au moins un critère"),
        (&[("name", "Vide"), site, ("channel", "app")], "choisissez au moins un critère"),
        (&[("name", "Page"), ("pages", "fr/aide")], "une page commence par"),
        (&[("name", "Page"), ("pages", "https://site.example.org/fr")], "une page commence par"),
        (&[("name", "Page"), ("pages", "/fr\n/français")], "une page commence par"),
        (&[("name", "Page"), ("pages", "/fr\n/frais")], "sous aucun des débuts permis"),
        (&[("name", "Page"), ("pages", &many)], "trop de pages"),
    ];
    for (typed, why) in cases {
        let form = [&[("kind", "main"), ("op", OP), ("from", "3")], typed].concat();
        let (status, _, html) = bench.post("create", &form).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{typed:?}");
        assert!(says(&html).contains(why), "{typed:?} : {}", says(&html));
        let fresh = html.split_once(r#"id="nouveau" open>"#).ok_or("formulaire fermé")?.1;
        for (name, value) in typed {
            let shown = match *name {
                "name" => format!(r#"value="{value}""#),
                "pages" => format!("\n{value}</textarea>"),
                _ => format!(r#"value="{value}" checked"#),
            };
            assert!(fresh.contains(&shown), "{shown} : {fresh}");
        }
        assert!(fresh.contains(r#"<option value="3" selected>"#));
    }
    // Une langue que la page publique ne parle pas : un formulaire qui n'est pas le nôtre.
    let form = [("kind", "main"), ("op", OP), ("name", "X"), ("language", "de")];
    assert_eq!(bench.post("create", &form).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bench.gestures().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_name_and_trigger_edited() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    let form = row(&html, 3)?;
    assert!(form.contains("\n/ancien</textarea>") && form.contains(r#"value="ar" checked"#), "{form}");
    assert_eq!(form.matches(r#"" checked"#).count(), 1, "sa langue, rien d'autre : {form}");
    assert!(form.contains(r#"value="Arabe""#), "son nom attend dans son formulaire : {form}");
    assert_eq!(form.matches(r#"name="language" value="ar""#).count(), 1, "l'arabe proposé une fois : {form}");
    let seen = was(&html, 3, "edit")?;
    // Une page déjà là reste permise, même sortie de la liste du jour ; une nouvelle non.
    let edit =
        |pages, name| [("flow", "3"), ("was", seen.as_str()), ("name", name), ("language", "ar"), ("pages", pages)];
    let (status, _, html) = bench.post("edit", &edit("/ancien\n/neuf", "Arabe")).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        row(&html, 3)?.contains(r#"<details class="repli" open>"#)
            && row(&html, 3)?.contains("\n/ancien\n/neuf</textarea>")
    );
    assert_eq!(was(&html, 3, "edit")?, seen, "la saisie garde l'état qu'elle avait vu");
    assert!(
        !row(&html, 1)?.contains(" open>") && html.contains(r#"id="nouveau">"#),
        "seul le formulaire refusé reste ouvert"
    );
    let (status, _, html) = bench.post("edit", &edit("/ancien\n/ar", "Arabophones")).await?;
    assert_eq!((status, says(&html)), (StatusCode::OK, "Le parcours est enregistré."));
    let flow = bench.flows().await?.remove(2);
    assert_eq!((&flow["name"], &flow["trigger"]["paths"]), (&json!("Arabophones"), &json!(["/ancien", "/ar"])));
    // Renvoyé après une coupure : déjà fait, sans second geste ni faux conflit.
    assert_eq!(bench.post("edit", &edit("/ancien\n/ar", "Arabophones")).await?.0, StatusCode::OK);
    assert_eq!(bench.gestures().await?, ["set_flow"]);
    // Le parcours de tous les autres se renomme, et ne reçoit aucun critère.
    let form = [("flow", "4"), ("was", &was(&html, 4, "edit")?), ("name", "Le reste"), ("channel", "app")];
    assert_eq!(bench.post("edit", &form).await?.0, StatusCode::OK);
    let flow = bench.flows().await?.remove(3);
    assert_eq!((&flow["name"], &flow["kind"]), (&json!("Le reste"), &json!("default")));
    // Dix pages, le plus permis.
    let pages: Vec<String> = (0..10).map(|n| format!("/fr/{n}")).collect();
    let (_, html) = bench.get("/bot/flows").await?;
    let (was, typed) = (was(&html, 3, "edit")?, pages.join("\n"));
    let form = [("flow", "3"), ("was", was.as_str()), ("name", "Dix"), ("pages", typed.as_str())];
    assert_eq!(bench.post("edit", &form).await?.0, StatusCode::OK);
    assert_eq!(bench.flows().await?.remove(2)["trigger"]["paths"], json!(pages));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_flow_open_to_everyone_can_be_renamed() -> R {
    let mut plan = plan();
    plan["flows"][0]["trigger"]["channels"] = json!([]);
    let bench = Bench::with("admin", &plan).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    assert!(row(&html, 3)?.contains("Jamais montré : un parcours placé avant prend tous ses visiteurs"), "{html}");
    let form = [("flow", "1"), ("was", &was(&html, 1, "edit")?), ("name", "Tous")];
    assert_eq!(bench.post("edit", &form).await?.0, StatusCode::OK);
    assert_eq!(bench.flows().await?.remove(0)["name"], "Tous");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_edit_over_a_colleague_is_asked_twice() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    let seen = was(&html, 1, "edit")?;
    // Un bloc corrigé entre-temps ne gêne pas le réglage ; un nom changé, si.
    let mut now = plan();
    now["flows"][0]["blocks"][0]["next"] = Value::Null;
    bench.keep(&now).await?;
    assert_eq!(was(&bench.get("/bot/flows").await?.1, 1, "edit")?, seen);
    now["flows"][0]["name"] = json!("Mobile");
    bench.keep(&now).await?;
    let form = |was| [("flow", "1"), ("was", was), ("name", "Téléphone"), ("channel", "app")];
    let (status, _, html) = bench.post("edit", &form(&seen)).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(says(&html).contains("une autre personne vient de modifier ce parcours"));
    let shown = row(&html, 1)?;
    assert!(shown.contains("<bdi>Mobile</bdi>") && shown.contains(r#"value="Téléphone""#), "{shown}");
    let now = was(&html, 1, "edit")?;
    assert_ne!(now, seen);
    assert_eq!(bench.post("edit", &form(&now)).await?.0, StatusCode::OK);
    assert_eq!(bench.flows().await?.remove(0)["name"], "Téléphone");
    // Supprimé entre-temps.
    let form = [("flow", "9"), ("was", now.as_str()), ("name", "X"), ("channel", "app")];
    let (status, _, html) = bench.post("edit", &form).await?;
    assert_eq!(
        (status, says(&html)),
        (
            StatusCode::CONFLICT,
            "Ce parcours n’existe plus : une autre personne l’a supprimé. Votre saisie est dans « Nouveau parcours », à vérifier avant de créer."
        )
    );
    // Ce qui était tapé attend dans le formulaire d'un nouveau parcours.
    let fresh = html.split_once(r#"id="nouveau" open"#).ok_or("formulaire fermé")?.1;
    assert!(fresh.contains(r#"value="X""#), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_priority_moves_past_the_next_flow() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let (status, _, html) = bench.post("down", &[("flow", "1"), ("was", "1 3 4")]).await?;
    assert_eq!((status, says(&html)), (StatusCode::OK, "L’ordre des parcours est changé."));
    assert_eq!(bench.ids().await?, [2, 3, 1, 4]);
    // Arrivé au bout, la seule flèche qui reste prend le clavier, et la phrase ne le prend pas.
    let focused = r#"title="Placer avant : Arabe" autofocus"#;
    assert!(row(&html, 1)?.contains(focused) && html.matches("autofocus").count() == 1, "{html}");
    // Renvoyé, ou liste changée par une autre personne : rien ne bouge deux fois.
    let (status, _, html) = bench.post("down", &[("flow", "1"), ("was", "1 3 4")]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(says(&html).contains("la liste a changé entre-temps") && html.contains(r#"value="3 1 4""#));
    let (status, _, html) = bench.post("up", &[("flow", "1"), ("was", "3 1 4")]).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(row(&html, 1)?.contains(r#"title="Placer après : Arabe" autofocus"#), "{html}");
    assert_eq!(bench.ids().await?, [2, 1, 3, 4]);
    // Au bout, sous le parcours de tous les autres, ou lui-même : refusé.
    for (gesture, flow) in [("up", "1"), ("down", "3"), ("up", "4"), ("down", "4")] {
        let status = bench.post(gesture, &[("flow", flow), ("was", "1 3 4")]).await?.0;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{gesture} {flow}");
    }
    assert_eq!(bench.gestures().await?, ["move_flow", "move_flow"]);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_flow_removed_after_it_was_seen() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    let seen = was(&html, 1, "remove")?;
    // Un bloc ajouté par une autre personne partirait sans avoir été vu.
    let mut now = plan();
    now["flows"][0]["blocks"][0]["next"] = Value::Null;
    bench.keep(&now).await?;
    let (status, _, html) = bench.post("remove", &[("flow", "1"), ("was", &seen)]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(says(&html).contains("Pas supprimé"));
    let seen = was(&html, 1, "remove")?;
    for _ in 0..2 {
        let (status, _, html) = bench.post("remove", &[("flow", "1"), ("was", &seen)]).await?;
        assert_eq!(status, StatusCode::OK, "renvoyé, c'est déjà fait");
        assert!(says(&html).starts_with("Le parcours est supprimé."));
        assert!(html.contains(r#"tabindex="-1" autofocus>Le parcours est supprimé."#), "la phrase prend le clavier");
    }
    assert_eq!((bench.ids().await?, bench.gestures().await?), (vec![2, 3, 4], vec!["remove_flow".to_owned()]));
    let (status, _, html) = bench.post("remove", &[("flow", "4"), ("was", "")]).await?;
    assert_eq!(
        (status, says(&html)),
        (StatusCode::UNPROCESSABLE_ENTITY, "Ce parcours reçoit tous les autres visiteurs : il reste dans le bot.")
    );
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_missing_default_flow_created() -> R {
    let mut plan = plan();
    plan["flows"] = json!([plan["flows"][0]]);
    let bench = Bench::with("admin", &plan).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    assert!(html.contains("Il manque le parcours de tous les autres visiteurs"), "{html}");
    let ops: Vec<_> = html.split(r#"name="op" value=""#).skip(1).filter_map(|rest| rest.split('"').next()).collect();
    assert_eq!((ops.len(), ops.iter().collect::<BTreeSet<_>>().len()), (3, 3), "un numéro par formulaire : {ops:?}");
    let (status, _, html) = bench.post("remove", &[("flow", "1"), ("was", &was(&html, 1, "remove")?)]).await?;
    assert_eq!(
        (status, says(&html)),
        (StatusCode::UNPROCESSABLE_ENTITY, "C’est le seul parcours du bot : il ne se supprime pas.")
    );
    let (status, _, html) = bench.post("create", &[("kind", "default"), ("op", OP)]).await?;
    assert_eq!((status, says(&html)), (StatusCode::OK, "Le parcours est enregistré."));
    assert!(!html.contains("Il manque le parcours"), "{html}");
    let flow = bench.flows().await?.remove(1);
    assert_eq!((&flow["name"], &flow["kind"]), (&json!("Tous les autres"), &json!("default")));
    // Demandé aussi par une autre personne : il existe, c'est bien.
    let other = "0190a8f0-0000-4000-8000-000000000003";
    let (status, _, html) = bench.post("create", &[("kind", "default"), ("op", other)]).await?;
    assert_eq!((status, says(&html)), (StatusCode::OK, "Le parcours est enregistré."));
    assert_eq!(bench.ids().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_forged_form_refused() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let cases: [(&str, &[(&str, &str)]); 10] = [
        ("restore", &[("flow", "1"), ("was", "")]),
        ("create", &[("op", OP), ("name", "X"), ("channel", "app")]),
        ("create", &[("kind", "main"), ("op", "x"), ("name", "X"), ("channel", "app")]),
        ("edit", &[("flow", "0"), ("was", ""), ("name", "X")]),
        ("edit", &[("flow", "1"), ("name", "X")]),
        ("up", &[("flow", "3")]),
        ("exit-add", &[("flow", "2"), ("exit", "X")]),
        ("exit-remove", &[("flow", "2"), ("was", "")]),
        ("exit-remove", &[("flow", "2"), ("was", ""), ("rank", "-1")]),
        ("remove", &[("was", "")]),
    ];
    for (gesture, form) in cases {
        assert_eq!(bench.post(gesture, form).await?.0, StatusCode::BAD_REQUEST, "{gesture} {form:?}");
    }
    assert_eq!(bench.ids().await?, [1, 2, 3, 4]);
    Ok(())
}

/// L'outil « Qui voit quoi ? » dans la page.
fn asker(html: &str) -> R<&str> {
    let from = html.split_once(r#"id="qui""#).ok_or("sans outil")?.1;
    Ok(from.split("</details>").next().unwrap_or(from))
}

/// Le texte de la réponse de « Qui voit quoi ? », sans balises.
fn answered(html: &str) -> R<String> {
    let from =
        html.split_once(r#"id="qui-reponse""#).and_then(|(_, rest)| rest.split_once('>')).ok_or("sans réponse")?.1;
    let to = from.split("</div>").next().ok_or("réponse mal formée")?;
    let texts = to.split('<').filter_map(|part| part.split_once('>').map_or(Some(part), |(_, text)| Some(text)));
    Ok(texts.map(str::trim).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" | "))
}

/// AC-BOT-11 : le premier parcours qui correspond, page, langue et canal compris ; ici, aucun bot n'est servi au public.
#[tokio::test]
async fn ac_p5_t12_who_sees_the_first_matching_flow() -> R {
    // Un agent suit le bot sans le modifier : il a l'outil.
    let bench = Bench::with("agent", &plan()).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    assert!(
        html.contains(r#"<details class="repli" id="qui"><summary>"#),
        "fermé tant que rien n'est demandé : {html}"
    );
    assert!(
        html.contains(r#"name="channel" value="site" checked"#)
            && html.contains(r#"name="language" value="fr" checked"#)
    );
    assert_eq!(asker(&html)?.matches(r#"" checked>"#).count(), 2, "{html}");
    for (asked, name, page) in [
        (
            "channel=app&language=ar&page=/ancien",
            "Application | Depuis : l’application",
            "Page prise en compte : \u{2066}/ancien\u{2069}",
        ),
        (
            "channel=site&language=ar&page=https://site.example.org/ancien/x?y",
            "Arabe | Pages : \u{2066}/ancien\u{2069} ; Langues : Arabe",
            "Page prise en compte : \u{2066}/ancien/x\u{2069}",
        ),
        (
            "channel=site&language=fr&page=/ancien",
            "Accueil | Tous les autres visiteurs",
            "Page prise en compte : \u{2066}/ancien\u{2069}",
        ),
        (
            "channel=site&language=ar&page=",
            "Accueil | Tous les autres visiteurs",
            "Page inconnue : les parcours limités à certaines pages sont ignorés.",
        ),
    ] {
        let (status, html) = bench.get(&format!("/bot/flows?{asked}")).await?;
        assert_eq!(status, StatusCode::OK);
        let wanted = format!(
            "Aujourd’hui | Aucun bot n’est montré aux visiteurs sur ce serveur. | Avec le bot en préparation, une fois en ligne et en marche | {name} | {page}"
        );
        assert_eq!(answered(&html)?, wanted, "{asked}");
        assert!(html.contains(r#"id="qui" open>"#) && html.contains(r#"tabindex="-1" autofocus>"#), "{html}");
        // Ce qui était tapé reste, pour changer un seul critère.
        assert_eq!(asker(&html)?.matches(r#"" checked>"#).count(), 2, "{html}");
        for typed in asked.split('&').take(2) {
            let (field, value) = typed.split_once('=').ok_or("critère")?;
            assert!(html.contains(&format!(r#"name="{field}" value="{value}" checked>"#)), "{typed} : {html}");
        }
    }
    let (_, html) = bench.get("/bot/flows?channel=site&language=ar&page=/ancien").await?;
    assert!(html.contains(r#"<a href="/bot?flow=3"><bdi>Arabe</bdi></a>"#), "{html}");
    assert_eq!(html.matches("autofocus").count(), 1, "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_unreadable_page_is_said() -> R {
    let bench = Bench::with("admin", &plan()).await?;
    let (_, html) = bench.get("/bot/flows?channel=site&language=fr&page=fr/aide").await?;
    assert!(html.contains("Adresse illisible : commencez par") && html.contains(r#"value="fr/aide""#), "{html}");
    assert!(html.contains(r#"aria-describedby="qui-aide qui-refus" aria-invalid="true" autofocus>"#), "{html}");
    assert!(html.contains(r#"id="qui" open>"#) && answered(&html).is_err(), "{html}");
    let empty = Bench::new("admin").await?.get("/bot/flows?channel=site&language=fr&page=").await?.1;
    assert!(!empty.contains(r#"id="qui""#), "rien à demander d'un bot vide : {empty}");
    Ok(())
}

/// Sans parcours pour tous les autres, le visiteur voit le formulaire.
#[tokio::test]
async fn ac_p5_t12_visitor_without_a_flow_sees_the_form() -> R {
    let mut plan = plan();
    plan["flows"] = json!([plan["flows"][0]]);
    let bench = Bench::with("admin", &plan).await?;
    let (_, html) = bench.get("/bot/flows?channel=site&language=fr&page=").await?;
    assert!(answered(&html)?.contains("Pas de parcours : il voit le formulaire de contact."), "{html}");
    Ok(())
}

/// « Accueil » appelle « Numéro », qui rend sa première sortie et pas la deuxième ; « Libre » n'est appelé par personne.
fn plan_with_subs() -> Value {
    json!({"format": 3, "responses": [], "flows": [
        {"id": 1, "name": "Accueil", "kind": "default", "blocks": [{"id": 1, "type": "start", "next": 2},
            {"id": 2, "type": "go_to", "flow": 2, "exits": [3, 3]}, {"id": 3, "type": "team"}]},
        {"id": 2, "name": "Numéro", "kind": "sub", "exits": ["Fini", "Perdu"],
            "blocks": [{"id": 4, "type": "start", "next": 5}, {"id": 5, "type": "sub_end", "exit": 0}]},
        {"id": 3, "name": "Libre", "kind": "sub", "exits": ["Fini"],
            "blocks": [{"id": 6, "type": "start", "next": 7}, {"id": 7, "type": "sub_end", "exit": 0}]}]})
}

#[tokio::test]
async fn ac_p5_t12_sub_flows_say_who_calls_them() -> R {
    let bench = Bench::with("admin", &plan_with_subs()).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    let (called, free) = (row(&html, 2)?, row(&html, 3)?);
    assert!(called.contains("<p>Sorties : « <bdi>Fini</bdi> » « <bdi>Perdu</bdi> »</p>"), "{called}");
    assert!(called.contains("<p>Appelé par : \u{2068}Accueil\u{2069}</p>") && !free.contains("Appelé par"), "{html}");
    // Appelé, il ne se supprime pas ; une sortie ne se retire que si aucune fin ne la rend, et jamais la dernière.
    assert!(!called.contains("/bot/flows/remove") && called.contains("retirez d’abord les blocs qui l’appellent"));
    assert!(free.contains("/bot/flows/remove") && !free.contains("retirez d’abord"), "{free}");
    assert_eq!(called.matches("/bot/flows/exit-remove").count(), 1, "{called}");
    assert!(called.contains(r#"name="rank" value="1""#) && called.contains("Retirer la sortie « <bdi>Perdu</bdi> »"));
    assert!(!free.contains("/bot/flows/exit-remove"), "{free}");
    assert!(free.contains("Ce sous-parcours ne sert pas"), "{free}");
    assert!(!html.contains(" open>"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_sub_flow_created_once() -> R {
    let bench = Bench::with("admin", &plan_with_subs()).await?;
    let form = [("kind", "sub"), ("op", OP), ("name", " Compte "), ("from", ""), ("exit", " Trouvé \r\n\r\nInconnu")];
    let (status, headers, _) = bench.post("create", &form).await?;
    assert_eq!((status, headers["hx-redirect"].to_str()?), (StatusCode::OK, "/bot?flow=5"));
    assert_eq!(bench.post("create", &form).await?.0, StatusCode::OK, "renvoyé après une coupure");
    let flows = bench.flows().await?;
    let new = flows.last().ok_or("parcours")?;
    assert_eq!((flows.len(), &new["name"], &new["kind"]), (4, &json!("Compte"), &json!("sub")));
    assert_eq!(new["exits"], json!(["Trouvé", "Inconnu"]));
    // Une copie garde les sorties de l'original, quoi qu'on ait tapé.
    let other = "0190a8f0-0000-4000-8000-000000000002";
    let copy = [("kind", "sub"), ("op", other), ("name", "Numéro bis"), ("from", "2"), ("exit", "Autre")];
    assert_eq!(bench.post("create", &copy).await?.1["hx-redirect"].to_str()?, "/bot?flow=6");
    let new = bench.flows().await?.pop().ok_or("parcours")?;
    assert_eq!((&new["exits"], &new["blocks"][1]["exit"]), (&json!(["Fini", "Perdu"]), &json!(0)));
    assert_eq!(bench.gestures().await?, ["new_flow", "copy_flow"]);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_refused_sub_flow_keeps_what_was_typed() -> R {
    let bench = Bench::with("admin", &plan_with_subs()).await?;
    let ten: Vec<String> = (0..10).map(|n| format!("Sortie {}", char::from(b'A' + n))).collect();
    let (ten, nine) = (ten.join("\n"), ten[..9].join("\n"));
    for (name, from, exits, status, why) in [
        ("", "", "Fini", 422, "donnez au parcours un nom court"),
        ("Compte", "", "", 422, "un sous-parcours a au moins une sortie"),
        ("Compte", "", "Fini\nfini", 422, "deux sorties portent le même nom"),
        ("Compte", "", "Fini\na@b.fr", 422, "donnez à chaque sortie un nom court"),
        ("Compte", "", ten.as_str(), 422, "trop de sorties"),
        ("Compte", "1", "Fini", 409, "Ce parcours n’existe plus"),
        ("Compte", "9", "Fini", 409, "Ce parcours n’existe plus"),
    ] {
        let form = [("kind", "sub"), ("op", OP), ("name", name), ("from", from), ("exit", exits)];
        let (got, _, html) = bench.post("create", &form).await?;
        assert!(got.as_u16() == status && says(&html).contains(why), "{exits} {from} : {got} {}", says(&html));
        let fresh = html.split_once(r#"id="nouveau-sous" open>"#).ok_or("formulaire fermé")?.1;
        assert!(fresh.contains(&format!(r#"value="{name}""#)) && fresh.contains(&format!("\n{exits}</textarea>")));
        assert!(html.contains(r#"id="nouveau">"#), "la saisie n'est pas celle d'un parcours : {html}");
    }
    assert_eq!(bench.gestures().await?, Vec::<String>::new());
    let form = [("kind", "sub"), ("op", OP), ("name", "Neuf"), ("exit", nine.as_str())];
    assert_eq!(bench.post("create", &form).await?.0, StatusCode::OK);
    let (_, html) = bench.get("/bot/flows").await?;
    assert!(!row(&html, 5)?.contains("/bot/flows/exit-add"), "plus de place : {html}");
    assert!(row(&html, 2)?.contains("/bot/flows/exit-add"), "{html}");
    Ok(())
}

/// Deux sous-parcours de même nom ne se distingueraient pas dans l'éditeur : ni créé, ni renommé ainsi, et la saisie reste.
#[tokio::test]
async fn ac_p5_t18_sub_paths_have_distinct_names() -> R {
    let bench = Bench::with("admin", &plan_with_subs()).await?;
    let says_why = "un autre sous-parcours porte déjà ce nom";
    let refused = StatusCode::UNPROCESSABLE_ENTITY;
    for (name, from) in [("numéro", ""), ("Libre", "2")] {
        let form = [("kind", "sub"), ("op", OP), ("name", name), ("from", from), ("exit", "Fini")];
        let (status, _, html) = bench.post("create", &form).await?;
        assert!(status == refused && says(&html).contains(says_why), "{name} : {status} {}", says(&html));
        assert!(html.contains(&format!(r#"value="{name}""#)), "{html}");
    }
    let (_, html) = bench.get("/bot/flows").await?;
    let seen = was(&html, 3, "edit")?;
    let edit = |name| [("flow", "3"), ("was", seen.as_str()), ("name", name), ("exit", "Fini")];
    let (status, _, html) = bench.post("edit", &edit("Numéro")).await?;
    assert!(status == refused && says(&html).contains(says_why), "{status} {}", says(&html));
    assert_eq!(bench.gestures().await?, Vec::<String>::new());
    // Son propre nom, écrit autrement, reste permis ; celui d'un parcours aussi.
    assert_eq!(bench.post("edit", &edit("LIBRE")).await?.0, StatusCode::OK);
    let form = [("kind", "sub"), ("op", OP), ("name", "Accueil"), ("from", ""), ("exit", "Fini")];
    assert_eq!(bench.post("create", &form).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_sub_flow_and_its_exits_renamed() -> R {
    let bench = Bench::with("admin", &plan_with_subs()).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    let form = row(&html, 2)?;
    assert!(
        form.contains(r#"value="Numéro""#) && form.contains(r#"value="Fini""#) && form.contains(r#"value="Perdu""#)
    );
    let seen = was(&html, 2, "edit")?;
    let edit = |exits: [&'static str; 2]| {
        [("flow", "2"), ("was", seen.as_str()), ("name", "Numéro de compte"), ("exit", exits[0]), ("exit", exits[1])]
    };
    let (status, _, html) = bench.post("edit", &edit(["Donné", "donné"])).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let form = row(&html, 2)?;
    assert!(form.contains(r#"<details class="repli" open>"#) && form.contains(r#"value="donné""#), "{form}");
    assert!(html.contains(r#"id="nouveau-sous">"#), "{html}");
    assert_eq!(bench.post("edit", &edit(["Donné", "Perdu"])[..4]).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    for _ in 0..2 {
        let (status, _, html) = bench.post("edit", &edit(["Donné", "Perdu"])).await?;
        assert_eq!((status, says(&html)), (StatusCode::OK, "Le parcours est enregistré."), "renvoyé, c'est déjà fait");
    }
    let flows = bench.flows().await?;
    assert_eq!((&flows[1]["name"], &flows[1]["exits"]), (&json!("Numéro de compte"), &json!(["Donné", "Perdu"])));
    assert_eq!(flows[0]["blocks"][1]["exits"], json!([3, 3]), "l'appel ne bouge pas");
    assert_eq!(bench.gestures().await?, ["set_flow"]);
    // Changé entre-temps, même par une sortie de plus ou une saisie refusée : c'est dit, le nom reste, les sorties sont celles du jour.
    let mut now = plan_with_subs();
    now["flows"][1]["exits"] = json!(["Perdu", "Fini", "Tard"]);
    now["flows"][0]["blocks"][1]["exits"] = json!([3, 3, 3]);
    bench.keep(&now).await?;
    let (status, _, html) = bench.post("edit", &edit(["Donné", "Perdu"])).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(says(&html).contains("a changé depuis votre lecture"), "{html}");
    let form = row(&html, 2)?;
    assert!(form.contains(r#"value="Numéro de compte""#) && !form.contains("Donné"), "{form}");
    assert_eq!(form.matches(r#"<input name="exit""#).count(), 4, "trois à renommer, une à ajouter : {form}");
    let again = was(&html, 2, "edit")?;
    let form = [
        ("flow", "2"),
        ("was", again.as_str()),
        ("name", "Numéro de compte"),
        ("exit", "A"),
        ("exit", "a"),
        ("exit", "B"),
    ];
    let (status, _, html) = bench.post("edit", &form).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!((was(&html, 2, "edit")?, was(&html, 2, "exit-add")?), (again.clone(), again.clone()));
    // Un collègue passe après le refus : la saisie corrigée ne l'écrase pas, et les sorties affichées restent utilisables.
    now["flows"][1]["name"] = json!("Autre");
    bench.keep(&now).await?;
    let (status, _, html) = bench.post("edit", &form).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{}", says(&html));
    let form = [("flow", "2"), ("was", again.as_str()), ("name", "X"), ("exit", "A"), ("exit", "B"), ("exit", "C")];
    assert_eq!(bench.post("edit", &form).await?.0, StatusCode::CONFLICT);
    // Supprimé entre-temps.
    let gone = [("flow", "9"), ("was", ""), ("name", "Parti"), ("exit", "Ici")];
    let (status, _, html) = bench.post("edit", &gone).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(says(&html).contains("dans « Nouveau sous-parcours »"), "{html}");
    let fresh = html.split_once(r#"id="nouveau-sous" open>"#).ok_or("formulaire fermé")?.1;
    assert!(fresh.contains(r#"value="Parti""#) && fresh.contains("\nIci</textarea>"), "{fresh}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_exits_added_and_removed() -> R {
    let bench = Bench::with("admin", &plan_with_subs()).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    let seen = was(&html, 2, "exit-add")?;
    let add = |exit, was| [("flow", "2"), ("was", was), ("exit", exit)];
    let (status, _, html) = bench.post("exit-add", &add("perdu", &seen)).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && says(&html).contains("deux sorties portent le même nom"));
    let refused = row(&html, 2)?;
    assert!(refused.contains(r#"value="perdu" aria-describedby="parcours-etat""#), "{refused}");
    assert_eq!(html.matches(r#"class="repli" open>"#).count(), 1, "{html}");
    let (status, _, html) = bench.post("exit-add", &add("Plus tard", &seen)).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(says(&html).starts_with("La sortie est ajoutée."), "{html}");
    let flows = bench.flows().await?;
    assert_eq!(flows[1]["exits"], json!(["Fini", "Perdu", "Plus tard"]));
    assert_eq!(flows[0]["blocks"][1]["exits"], json!([3, 3, null]));
    // Les rangs ont changé depuis cet écran : rien ne se retire à l'aveugle.
    let remove = |rank, was| [("flow", "2"), ("was", was), ("rank", rank)];
    let (status, _, html) = bench.post("exit-remove", &remove("1", &seen)).await?;
    assert!(status == StatusCode::CONFLICT && says(&html).contains("a changé depuis votre lecture"), "{html}");
    let seen = was(&html, 2, "exit-remove")?;
    for (rank, why) in [("0", "rend encore cette sortie"), ("3", "")] {
        let (status, _, html) = bench.post("exit-remove", &remove(rank, &seen)).await?;
        assert!(status == StatusCode::UNPROCESSABLE_ENTITY && says(&html).contains(why), "{rank} : {}", says(&html));
    }
    let (status, _, html) = bench.post("exit-remove", &remove("1", &seen)).await?;
    assert!(status == StatusCode::OK && says(&html).starts_with("La sortie est retirée."), "{html}");
    let flows = bench.flows().await?;
    assert_eq!(
        (&flows[1]["exits"], &flows[0]["blocks"][1]["exits"]),
        (&json!(["Fini", "Plus tard"]), &json!([3, null]))
    );
    assert_eq!(bench.gestures().await?, ["new_exit", "remove_exit"]);
    // Supprimé entre-temps, ou plus de place : le nom tapé reste.
    let (status, _, html) = bench.post("exit-add", &[("flow", "9"), ("was", ""), ("exit", "Ailleurs")]).await?;
    assert!(status == StatusCode::CONFLICT && says(&html).contains("dans « Nouveau sous-parcours »"), "{html}");
    let fresh = html.split_once(r#"id="nouveau-sous" open>"#).ok_or("formulaire fermé")?.1;
    assert!(fresh.contains("\nAilleurs</textarea>"), "{fresh}");
    let mut now = plan_with_subs();
    // Un fichier importé peut avoir deux sorties du même nom : un nom neuf s'ajoute quand même.
    now["flows"][2]["exits"] = json!(["A", "A", "C", "D", "E", "F", "G", "H"]);
    bench.keep(&now).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    let form = [("flow", "3"), ("was", &was(&html, 3, "exit-add")?), ("exit", "I")];
    let (status, _, html) = bench.post("exit-add", &form).await?;
    assert_eq!(status, StatusCode::OK, "{}", says(&html));
    let form = [("flow", "3"), ("was", &was(&html, 3, "edit")?), ("exit", "Dixième")];
    let (status, _, html) = bench.post("exit-add", &form).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && says(&html).contains("trop de sorties"), "{html}");
    assert!(row(&html, 3)?.contains(r#"value="Dixième""#), "{html}");
    // Un parcours n'a pas de sortie ; un sous-parcours en garde une, même si aucune fin ne la rend.
    let (_, html) = bench.get("/bot/flows").await?;
    let form = [("flow", "1"), ("was", &was(&html, 1, "edit")?), ("exit", "X")];
    assert_eq!(bench.post("exit-add", &form).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    let mut now = plan_with_subs();
    now["flows"][2]["blocks"] = json!([{"id": 6, "type": "start", "next": null}]);
    bench.keep(&now).await?;
    let (_, html) = bench.get("/bot/flows").await?;
    assert!(!row(&html, 3)?.contains("/bot/flows/exit-remove"), "{html}");
    let form = [("flow", "3"), ("was", &was(&html, 3, "exit-add")?), ("rank", "0")];
    let (status, _, html) = bench.post("exit-remove", &form).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && says(&html).contains("au moins une sortie"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t12_sub_flow_removed_when_nothing_calls_it() -> R {
    let bench = Bench::with("admin", &plan_with_subs()).await?;
    let (status, _, html) = bench.post("remove", &[("flow", "2"), ("was", "")]).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(says(&html).contains("un parcours appelle encore"), "{html}");
    // Changé depuis sa lecture : pas supprimé sans être revu.
    assert_eq!(bench.post("remove", &[("flow", "3"), ("was", "")]).await?.0, StatusCode::CONFLICT);
    // Le bot n'a qu'un parcours : ce n'est pas lui que l'on supprime.
    let form = [("flow", "3"), ("was", &was(&html, 3, "remove")?)];
    let (status, _, html) = bench.post("remove", &form).await?;
    assert_eq!(status, StatusCode::OK, "{}", says(&html));
    assert_eq!(bench.ids().await?, [1, 2]);
    Ok(())
}
