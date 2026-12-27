//! P5-T12a : `/bot/flows`, la liste modifiable des parcours du bot (BOT §16), sur une vraie base. Le navigateur est essayé dans
//! `e2e/tests/liste-parcours.spec.ts`.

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
    Ok(from.split(r#"<li id="parcours-"#).next().unwrap_or(from).split("</ol>").next().unwrap_or(from))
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
    assert_eq!(html.matches(r#"<li><a href="/bot?flow="#).count(), 1, "un seul sous-parcours : {html}");
    // Le sous-parcours n'a pas de rang ; le dernier n'a ni flèche ni suppression.
    assert!(place(2).is_none() && html.contains(r#"<a href="/bot?flow=2"><bdi>Numéro</bdi></a>"#), "{html}");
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
    for gesture in ["create", "edit", "up", "down", "remove"] {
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
    assert!(ops.len() == 2 && ops[0] != ops[1], "un numéro par formulaire : {ops:?}");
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
    let cases: [(&str, &[(&str, &str)]); 7] = [
        ("restore", &[("flow", "1"), ("was", "")]),
        ("create", &[("op", OP), ("name", "X"), ("channel", "app")]),
        ("create", &[("kind", "main"), ("op", "x"), ("name", "X"), ("channel", "app")]),
        ("edit", &[("flow", "0"), ("was", ""), ("name", "X")]),
        ("edit", &[("flow", "1"), ("name", "X")]),
        ("up", &[("flow", "3")]),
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
