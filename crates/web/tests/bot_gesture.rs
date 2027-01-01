//! P5-T7 : `POST /bot`, modifier un bloc du bot champ par champ (BOT §17), sur une vraie base. Le navigateur (clavier, coupure,
//! clic pendant l'enregistrement) est essayé dans `e2e/tests/modifier.spec.ts`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::response::AllowedLinks;
use domain::{AgentId, Timestamp, limits};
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

/// Chaque sorte de champ, textes inventés.
fn plan() -> Value {
    json!({"format": 3, "responses": [], "flows": [{"id": 1, "name": "Accueil", "kind": "default", "blocks": [
        {"id": 1, "type": "start", "next": 2},
        {"id": 2, "type": "question", "name": "Prénom", "answer": "short_text", "text": {"fr": "Votre prénom ?"}, "fallback": {"fr": "vous"}, "received": 3, "skipped": 8},
        {"id": 3, "type": "message", "text": {"fr": "Merci {{2}}.\nBienvenue."}, "next": 4},
        {"id": 4, "type": "buttons", "text": {"fr": "Quel souci ?"}, "buttons": [{"label": {"fr": "Compte"}, "next": 5}, {"label": {}, "next": null}]},
        {"id": 5, "type": "link", "text": {"fr": "Voir"}, "url": "https://aide.example.org/p", "next": 6},
        {"id": 6, "type": "video", "text": {"fr": "Film"}, "url": "https://www.youtube.com/watch?v=dQw4w9_Wg-Q", "next": 7},
        {"id": 7, "type": "image", "text": {"fr": "Écran noir"}, "image": "0190a8f0-0000-7000-8000-0000000000d1", "next": 9},
        {"id": 8, "type": "question", "name": "Ville", "answer": "date", "text": {"fr": "Votre ville ?"}, "fallback": {}, "received": 9},
        {"id": 9, "type": "team"}]}]})
}

struct Bench {
    app: Router,
    pool: PgPool,
    cookie: String,
    csrf: String,
    _db: testkit::db::TestDb,
}

async fn body(res: axum::response::Response) -> R<String> {
    Ok(String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?)
}

async fn agent(pool: &PgPool, role: &str) -> R<(AgentId, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', 'Aïcha', $1::agent_role) RETURNING id::text",
    )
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
            allowed_links: AllowedLinks::parse(&["aide.example.org/"])?,
            reply_cancel: domain::reply::CancelWindow::default(),
            sla: domain::sla::SlaPolicy::default(),
        };
        let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
        let app = web::router_with_bot(settings, pool.clone(), clock, None, (web::BotSource::Off, None))?;
        let (author, session) = agent(&pool, role).await?;
        sqlx::query(
            "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
             VALUES (1, 3, 0, 10, 2, $1, $2::uuid, now())",
        )
        .bind(plan().to_string())
        .bind(author.to_string())
        .execute(&pool)
        .await?;
        let login = Request::get("/login").header(header::COOKIE, &session).body(Body::empty())?;
        let res = app.clone().oneshot(login).await?;
        let set = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?.to_owned();
        let html = body(res).await?;
        let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
        Ok(Self {
            csrf: after.split('"').next().ok_or("jeton mal formé")?.to_owned(),
            cookie: format!("{}; {session}", set.split(';').next().ok_or("cookie vide")?),
            app,
            pool,
            _db: db,
        })
    }

    async fn get(&self, path: &str) -> R<(StatusCode, String)> {
        let req = Request::get(path).header(header::COOKIE, &self.cookie).header(header::ACCEPT_LANGUAGE, "fr");
        let res = self.app.clone().oneshot(req.body(Body::empty())?).await?;
        Ok((res.status(), body(res).await?))
    }

    async fn send(&self, form: &[(&str, &str)]) -> R<(StatusCode, String)> {
        let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
        let req = Request::post("/bot")
            .header(header::COOKIE, &self.cookie)
            .header("HX-CSRF", &self.csrf)
            .header(header::ORIGIN, ORIGIN)
            .header(header::ACCEPT_LANGUAGE, "fr")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let res = self.app.clone().oneshot(req.body(Body::from(form))?).await?;
        Ok((res.status(), body(res).await?))
    }

    /// Le champ `field` du bloc `id` passe de `was` à `typed`.
    async fn set(&self, op: u32, id: &str, field: &str, was: &str, typed: &str) -> R<(StatusCode, String)> {
        let op = format!("0190a8f0-0000-4000-8000-{op:012}");
        let form = [("gesture", "set"), ("flow", "1"), ("layer", "texts"), ("op", &op), ("block", id)];
        self.send(&[&form[..], &[("field", field), ("was", was), ("value", typed)]].concat()).await
    }

    async fn kept(&self) -> R<Value> {
        let text: String = sqlx::query_scalar("SELECT plan FROM bot_draft").fetch_one(&self.pool).await?;
        Ok(serde_json::from_str(&text)?)
    }

    async fn block(&self, id: usize) -> R<Value> {
        Ok(self.kept().await?.pointer(&format!("/flows/0/blocks/{}", id - 1)).ok_or("bloc inconnu")?.clone())
    }

    async fn gestures(&self) -> R<i64> {
        Ok(sqlx::query_scalar("SELECT count(*) FROM bot_draft_ops").fetch_one(&self.pool).await?)
    }
}

/// Chaque champ montré s'enregistre, et lui seul change.
#[tokio::test]
async fn ac_p5_t7_every_field_is_saved() -> R {
    let bench = Bench::new("admin").await?;
    let mut expected = plan();
    let cases = [
        ("2", "name", "Prénom", "Nom", "/name", json!("Nom")),
        ("2", "answer", "short", "email", "/answer", json!("email")),
        ("2", "text-ar", "", "ما اسمكم؟", "/text/ar", json!("ما اسمكم؟")),
        ("2", "fallback-fr", "vous", " cher visiteur ", "/fallback/fr", json!("cher visiteur")),
        (
            "3",
            "text-fr",
            "Merci {{Nom}}.\nBienvenue.",
            "Bonjour {{ nom }}.\nÀ bientôt.",
            "/text/fr",
            json!("Bonjour {{2}}.\nÀ bientôt."),
        ),
        ("4", "text-fr", "Quel souci ?", "Votre souci ?", "/text/fr", json!("Votre souci ?")),
        ("4", "button-0-fr", "Compte", "Mon compte", "/buttons/0/label/fr", json!("Mon compte")),
        ("4", "button-1-en", "", "Other", "/buttons/1/label/en", json!("Other")),
        ("5", "label-fr", "Voir", "Voir la page", "/text/fr", json!("Voir la page")),
        (
            "5",
            "address",
            "https://aide.example.org/p",
            " https://aide.example.org/q ",
            "/url",
            json!("https://aide.example.org/q"),
        ),
        ("6", "label-fr", "Film", "La vidéo", "/text/fr", json!("La vidéo")),
        (
            "6",
            "address",
            "https://www.youtube.com/watch?v=dQw4w9_Wg-Q",
            "https://youtu.be/abcdefghijk",
            "/url",
            json!("https://www.youtube.com/watch?v=abcdefghijk"),
        ),
        ("7", "label-fr", "Écran noir", "Un écran noir", "/text/fr", json!("Un écran noir")),
        ("8", "answer", "date", "identifier", "/answer", json!("identifier")),
    ];
    for (rank, (id, field, was, typed, at, after)) in cases.iter().enumerate() {
        let (status, html) = bench.set(u32::try_from(rank)?, id, field, was, typed).await?;
        assert_eq!(status, StatusCode::OK, "{id} {field} : {html}");
        // La réponse est la page à jour, avec le champ tel qu'il sera relu.
        assert!(html.contains(&format!(r#"id="champ-{id}-{field}""#)), "{id} {field}");
        let block = &mut expected["flows"][0]["blocks"][id.parse::<usize>()? - 1];
        let (parent, key) = at.rsplit_once('/').ok_or("chemin")?;
        block.pointer_mut(parent).and_then(Value::as_object_mut).ok_or("parent")?.insert(key.to_owned(), after.clone());
        assert_eq!(bench.kept().await?["flows"], expected["flows"], "{id} {field}");
    }
    // Un texte effacé manque, sans rien d'autre.
    let (status, _) = bench.set(100, "3", "text-fr", "Bonjour {{Nom}}.\nÀ bientôt.", "  ").await?;
    assert_eq!((status, bench.block(3).await?["text"].clone()), (StatusCode::OK, json!({})));
    assert_eq!(bench.gestures().await?, 15);
    Ok(())
}

/// Un champ par langue servie, celle de l'écran d'abord ; une autre langue n'a son champ que là où elle est écrite. Un texte
/// long s'écrit sur plusieurs lignes, un libellé sur une seule.
#[tokio::test]
async fn ac_p5_t7_one_field_per_language() -> R {
    let bench = Bench::new("admin").await?;
    let (status, html) = bench.set(0, "4", "text-tr", "", "Sorun nedir?").await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let at = |field: &str| html.find(&format!(r#"id="champ-4-{field}""#));
    let order: Vec<_> = ["text-fr", "text-ar", "text-en", "text-tr"].map(at).into_iter().collect();
    assert!(order.iter().all(Option::is_some) && order.is_sorted(), "{order:?}");
    assert_eq!(at("button-0-tr"), None);
    for field in ["4-text-fr", "4-button-0-fr"] {
        assert_eq!(html.matches(&format!(r#"id="champ-{field}""#)).count(), 1, "{field}");
    }
    for (field, tag) in [("7-label-fr", "textarea"), ("5-label-fr", "input"), ("4-text-fr", "textarea")] {
        assert!(html.contains(&format!(r#"<{tag} id="champ-{field}""#)), "{field}");
    }
    Ok(())
}

/// « Passer » : la retirer enlève sa suite, la remettre laisse une sortie à relier ; la garder ne touche à rien.
#[tokio::test]
async fn ac_p5_t7_skip_keeps_or_drops_its_way() -> R {
    let bench = Bench::new("admin").await?;
    assert_eq!(bench.set(1, "2", "skip", "may", "may").await?.0, StatusCode::OK);
    assert_eq!((bench.block(2).await?["skipped"].clone(), bench.gestures().await?), (json!(8), 0));
    assert_eq!(bench.set(2, "2", "skip", "may", "never").await?.0, StatusCode::OK);
    assert_eq!(bench.block(2).await?.get("skipped"), None);
    assert_eq!(bench.set(3, "2", "skip", "never", "may").await?.0, StatusCode::OK);
    assert_eq!(bench.block(2).await?.get("skipped"), Some(&json!(3)), "au même endroit que « répondu »");
    assert_eq!(bench.set(4, "2", "skip", "may", "never").await?.0, StatusCode::OK);
    assert_eq!(bench.set(5, "2", "skip", "never", "never").await?.0, StatusCode::OK);
    assert_eq!(bench.gestures().await?, 3);
    Ok(())
}

/// Un refus dit pourquoi, en une phrase qui ne répète jamais la saisie, et n'écrit rien.
#[tokio::test]
async fn ac_p5_t7_refusals_are_explained() -> R {
    let bench = Bench::new("admin").await?;
    let long = "a".repeat(61);
    let cases = [
        ("3", "text-fr", "Merci {{Prénom}}.\nBienvenue.", "Écrivez à aide@example.org", "Pas d’adresse email"),
        ("3", "text-fr", "Merci {{Prénom}}.\nBienvenue.", "Voyez https://exemple.example", "ajoutez un bloc « Lien »"),
        ("3", "text-fr", "Merci {{Prénom}}.\nBienvenue.", "Merci {{Surnom}}.", "Aucune question du bot"),
        ("3", "text-fr", "Merci {{Prénom}}.\nBienvenue.", "Merci {{Prénom.", "Aucune question du bot"),
        ("3", "text-fr", "Merci {{Prénom}}.\nBienvenue.", "{{Prénom}}", "Il manque un texte"),
        ("3", "text-fr", "Merci {{Prénom}}.\nBienvenue.", "Merci\u{202E}.", "Un caractère"),
        ("3", "text-ar", "", "Привет", "écriture de cette langue"),
        ("4", "button-0-fr", "Compte", &long, "Trop long"),
        ("7", "label-fr", "Écran noir", "Un écran\nnoir", "une seule ligne"),
        ("5", "address", "https://aide.example.org/p", "http://aide.example.org/p", "commence par https://"),
        ("5", "address", "https://aide.example.org/p", "https://ailleurs.example/p", "sites autorisés"),
        ("6", "address", "https://www.youtube.com/watch?v=dQw4w9_Wg-Q", "https://aide.example.org/film", "YouTube"),
        ("2", "name", "Prénom", "Ville", "porte déjà ce nom"),
        ("2", "name", "Prénom", "Pré{nom", "Un caractère"),
        ("2", "answer", "short", "couleur", "n’existe pas"),
        ("2", "skip", "may", "peut-être", "n’existe pas"),
    ];
    for (rank, (id, field, was, typed, why)) in cases.iter().enumerate() {
        let (status, said) = bench.set(u32::try_from(rank)?, id, field, was, typed).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{id} {field} {typed} : {said}");
        assert!(said.contains(why) && !said.contains('<') && !said.contains(typed), "{id} {field} {typed} : {said}");
    }
    assert_eq!((bench.kept().await?["flows"].clone(), bench.gestures().await?), (plan()["flows"].clone(), 0));
    Ok(())
}

/// Le même geste renvoyé après une coupure ne compte qu'une fois ; un champ changé entre-temps n'est jamais écrasé en silence.
#[tokio::test]
async fn ac_p5_t7_offline_gestures_applied_once() -> R {
    let bench = Bench::new("admin").await?;
    for _ in 0..2 {
        assert_eq!(bench.set(1, "4", "text-fr", "Quel souci ?", "Un.").await?.0, StatusCode::OK);
    }
    assert_eq!(bench.gestures().await?, 1);
    // Un autre champ du même bloc, depuis une page plus vieille : rien ne se gêne.
    assert_eq!(bench.set(2, "4", "text-en", "", "One.").await?.0, StatusCode::OK);
    let (status, said) = bench.set(3, "4", "text-fr", "Quel souci ?", "Deux.").await?;
    assert!(status == StatusCode::CONFLICT && said.contains("Modifié entre-temps"), "{status} {said}");
    assert_eq!(bench.block(4).await?["text"], json!({"en": "One.", "fr": "Un."}));
    assert_eq!(bench.set(4, "4", "text-fr", "Un.", "Deux.").await?.0, StatusCode::OK);
    // Bloc, bouton ou réglage disparus, et bot vidé : la page est à relire.
    for (id, field) in [("90", "text-fr"), ("4", "button-7-fr"), ("4", "name"), ("9", "text-fr")] {
        assert_eq!(bench.set(5, id, field, "", "Trois.").await?.0, StatusCode::CONFLICT, "{id} {field}");
    }
    sqlx::query("DELETE FROM bot_draft").execute(&bench.pool).await?;
    assert_eq!(bench.set(6, "4", "text-fr", "Deux.", "Trois.").await?.0, StatusCode::CONFLICT);
    Ok(())
}

/// Une page qui n'est pas la nôtre, ou trop vieille : rien n'est deviné.
#[tokio::test]
async fn ac_p5_t7_unreadable_gesture_refused() -> R {
    let bench = Bench::new("admin").await?;
    let whole = [
        ("op", "0190a8f0-0000-4000-8000-000000000001"),
        ("gesture", "set"),
        ("block", "3"),
        ("field", "text-fr"),
        ("was", ""),
        ("value", "a"),
    ];
    for rank in 0..whole.len() {
        let mut form = whole.to_vec();
        form.remove(rank);
        assert_eq!(bench.send(&form).await?.0, StatusCode::BAD_REQUEST, "sans {}", whole[rank].0);
    }
    for (name, wrong) in [
        ("op", "1"),
        ("gesture", "drop"),
        ("block", "0"),
        ("block", "x"),
        ("field", "title"),
        ("field", "text-"),
        ("field", "size-fr"),
        ("field", "button-fr"),
        ("field", "button-x-fr"),
    ] {
        let form = whole.map(|(known, value)| (known, if known == name { wrong } else { value }));
        assert_eq!(bench.send(&form).await?.0, StatusCode::BAD_REQUEST, "{name} = {wrong}");
    }
    let huge = "a".repeat(domain::limits::BOT_EDIT_MAX_BYTES);
    assert_eq!(bench.set(1, "3", "text-fr", "", &huge).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(bench.gestures().await?, 0);
    Ok(())
}

/// Seul qui peut modifier le bot (D10) a des champs et peut écrire.
#[tokio::test]
async fn ac_p5_t7_only_for_who_edits_the_bot() -> R {
    let bench = Bench::new("agent").await?;
    assert_eq!(bench.set(1, "4", "text-fr", "Quel souci ?", "Un.").await?.0, StatusCode::FORBIDDEN);
    assert_eq!(bench.set(1, "4", "note", "", "Un.").await?.0, StatusCode::FORBIDDEN);
    assert_eq!(bench.gestures().await?, 0);
    let page = async |bench: &Bench, uri: &str| -> R<String> {
        let req = Request::get(uri).header(header::COOKIE, &bench.cookie).header(header::ACCEPT_LANGUAGE, "fr");
        body(bench.app.clone().oneshot(req.body(Body::empty())?).await?).await
    };
    let html = page(&bench, "/bot").await?;
    assert!(
        html.contains("Quel souci ?") && !html.contains("data-champ") && !html.contains("waqf-gestes.js"),
        "{html}"
    );
    let bench = Bench::new("admin").await?;
    let html = page(&bench, "/bot").await?;
    assert!(html.contains("data-champ") && html.contains("waqf-gestes.js"), "{html}");
    Ok(())
}

impl Bench {
    /// La forme du bot : `form` sur le bloc `id`, le reste comme la page l'envoie.
    async fn shape(&self, op: u32, id: &str, form: &[(&str, &str)]) -> R<(StatusCode, String)> {
        let op = format!("0190a8f0-0000-4000-8000-{op:012}");
        self.send(&[&[("flow", "1"), ("layer", "texts"), ("op", &op), ("block", id)], form].concat()).await
    }

    async fn at(&self, path: &str) -> R<Value> {
        Ok(self.kept().await?.pointer(&format!("/flows/0/blocks/{path}")).ok_or("absent")?.clone())
    }
}

/// Relier une sortie, la délier ; un lien qui tourne en rond, ou vers le Début, est refusé avec sa raison.
#[tokio::test]
async fn ac_p5_t7_exit_linked_where_asked() -> R {
    let bench = Bench::new("admin").await?;
    let link = |exit, was, to| [("gesture", "link"), ("exit", exit), ("was", was), ("to", to)];
    assert_eq!(bench.shape(1, "4", &link("1", "", "7")).await?.0, StatusCode::OK);
    assert_eq!(bench.at("3/buttons/1/next").await?, json!(7));
    assert_eq!(bench.shape(2, "4", &link("1", "", "7")).await?.0, StatusCode::OK, "déjà fait");
    assert_eq!(bench.gestures().await?, 1);
    assert_eq!(bench.shape(3, "4", &link("1", "7", "")).await?.0, StatusCode::OK);
    assert_eq!(bench.at("3/buttons/1/next").await?, Value::Null);
    for (exit, was, to, status, why) in [
        ("1", "", "3", StatusCode::UNPROCESSABLE_ENTITY, "en rond"),
        ("1", "", "4", StatusCode::UNPROCESSABLE_ENTITY, "en rond"),
        ("1", "", "1", StatusCode::UNPROCESSABLE_ENTITY, "cette forme"),
        ("1", "", "90", StatusCode::UNPROCESSABLE_ENTITY, "cette forme"),
        ("1", "5", "7", StatusCode::CONFLICT, "entre-temps"),
        ("2", "", "7", StatusCode::CONFLICT, "entre-temps"),
        ("0", "", "7", StatusCode::CONFLICT, "entre-temps"),
        ("x", "", "7", StatusCode::BAD_REQUEST, ""),
        ("1", "x", "7", StatusCode::BAD_REQUEST, ""),
        ("1", "", "0", StatusCode::BAD_REQUEST, ""),
    ] {
        let (got, said) = bench.shape(4, "4", &link(exit, was, to)).await?;
        assert!(got == status && said.contains(why), "{exit} {was} {to} : {got} {said}");
    }
    assert_eq!(bench.gestures().await?, 2);
    Ok(())
}

/// Chaque sorte se pose sur la sortie, entre les deux blocs, sans texte ; une fin prend la sortie libre.
#[tokio::test]
async fn ac_p5_t7_block_added_on_an_exit() -> R {
    let add = |exit, was, kind, address| {
        [("gesture", "add"), ("exit", exit), ("was", was), ("kind", kind), ("address", address)]
    };
    for (kind, address, made) in [
        ("message", "", json!({"id": 10, "type": "message", "text": {}, "next": 5})),
        (
            "buttons",
            "",
            json!({"id": 10, "type": "buttons", "text": {}, "buttons": [{"label": {}, "next": 5}, {"label": {}, "next": null}]}),
        ),
        (
            "question",
            "",
            json!({"id": 10, "type": "question", "name": "Réponse", "answer": "short_text", "text": {}, "fallback": {}, "received": 5}),
        ),
        (
            "link",
            " https://aide.example.org/x ",
            json!({"id": 10, "type": "link", "text": {}, "url": "https://aide.example.org/x", "next": 5}),
        ),
        (
            "video",
            "https://youtu.be/dQw4w9_Wg-Q",
            json!({"id": 10, "type": "video", "text": {}, "url": "https://www.youtube.com/watch?v=dQw4w9_Wg-Q", "next": 5}),
        ),
    ] {
        let bench = Bench::new("admin").await?;
        let (status, html) = bench.shape(1, "4", &add("0", "5", kind, address)).await?;
        assert_eq!(status, StatusCode::OK, "{kind} : {html}");
        assert_eq!(bench.at("9").await?, made);
        assert_eq!(bench.at("3/buttons/0/next").await?, json!(10));
        // La page le montre là où mène la sortie : le script y ouvre le bloc.
        assert!(html.contains(r#"id="fiche-10""#) && html.contains(r#"data-rang="0" data-etait="10""#), "{html}");
        // Renvoyé après une coupure : un seul bloc.
        assert_eq!(bench.shape(1, "4", &add("0", "5", kind, address)).await?.0, StatusCode::OK);
        assert_eq!(bench.gestures().await?, 1);
    }
    let bench = Bench::new("admin").await?;
    assert_eq!(bench.shape(1, "4", &add("1", "", "team", "")).await?.0, StatusCode::OK);
    assert_eq!(bench.at("9").await?, json!({"id": 10, "type": "team"}));
    // Deux questions neuves ne portent pas le même nom.
    for (op, was, name) in [(2, "9", "Réponse"), (3, "11", "Réponse 2"), (4, "12", "Réponse 3")] {
        let (status, said) = bench.shape(op, "7", &add("0", was, "question", "")).await?;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(bench.at(&format!("{}/name", op + 8)).await?, json!(name));
    }
    for (kind, address, was, status, why) in [
        ("team", "", "10", StatusCode::UNPROCESSABLE_ENTITY, "finit le parcours"),
        ("link", "", "", StatusCode::CONFLICT, "entre-temps"),
        ("link", "", "10", StatusCode::UNPROCESSABLE_ENTITY, "commence par https://"),
        ("link", "https://ailleurs.example/p", "10", StatusCode::UNPROCESSABLE_ENTITY, "sites autorisés"),
        ("video", "https://aide.example.org/x", "10", StatusCode::UNPROCESSABLE_ENTITY, "YouTube"),
        ("start", "", "10", StatusCode::BAD_REQUEST, ""),
    ] {
        let (got, said) = bench.shape(9, "4", &add("1", was, kind, address)).await?;
        assert!(got == status && said.contains(why), "{kind} {address} : {got} {said}");
    }
    Ok(())
}

/// Une seule suite : le chemin se referme. Plusieurs : les entrées se délient. Le Début reste.
#[tokio::test]
async fn ac_p5_t7_removed_block_keeps_the_way() -> R {
    let bench = Bench::new("admin").await?;
    let remove = |was| [("gesture", "remove"), ("was", was)];
    assert_eq!(bench.shape(1, "5", &remove("7")).await?.0, StatusCode::CONFLICT);
    assert_eq!(bench.shape(2, "1", &remove("2")).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bench.shape(3, "5", &remove("6")).await?.0, StatusCode::OK);
    assert_eq!(bench.at("3/buttons/0/next").await?, json!(6));
    // Renvoyé : le bloc n'est plus là, et c'est bien ce qui était demandé.
    assert_eq!(bench.shape(3, "5", &remove("6")).await?.0, StatusCode::OK);
    assert_eq!(bench.shape(4, "5", &remove("6")).await?.0, StatusCode::CONFLICT);
    assert_eq!(bench.shape(5, "2", &remove("3 8")).await?.0, StatusCode::OK);
    assert_eq!(bench.at("0/next").await?, Value::Null);
    assert_eq!(bench.gestures().await?, 2);
    Ok(())
}

/// La palette dit de chaque sorte son nom et à quoi elle sert ; un nom déjà pris est numéroté, même quand c'est la seule question.
#[tokio::test]
async fn ac_p5_t7_palette_explains_each_kind() -> R {
    let bench = Bench::new("admin").await?;
    let (status, html) = bench.set(1, "2", "name", "Prénom", "Réponse").await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    for (icon, name, what) in [
        ("block-message", "Message", "Un texte à lire"),
        ("block-buttons", "Boutons", "Le visiteur choisit"),
        ("block-question", "Champ à remplir", "Le visiteur écrit"),
        ("link", "Lien", "Une page d’un site"),
        ("block-video", "Vidéo", "Une vidéo YouTube"),
        ("mail", "Écrire à l’équipe", "Le formulaire de contact"),
    ] {
        let face = format!("#{icon}\"/></svg><span><b>{name}</b> {what}");
        assert!(html.contains(&face), "{face}");
    }
    assert_eq!(bench.shape(2, "8", &[("gesture", "remove"), ("was", "9")]).await?.0, StatusCode::OK);
    let add = [("gesture", "add"), ("exit", "0"), ("was", "9"), ("kind", "question"), ("address", "")];
    assert_eq!(bench.shape(3, "7", &add).await?.0, StatusCode::OK);
    assert_eq!(bench.at("8/name").await?, json!("Réponse 2"));
    Ok(())
}

/// Annuler puis rétablir depuis la page : elle dit ce que l'on peut défaire, et le bloc touché s'ouvre dans son parcours.
#[tokio::test]
async fn ac_p5_t7_undone_from_the_page() -> R {
    let bench = Bench::new("admin").await?;
    let step = |way, was| [("gesture", way), ("was", was)];
    let link = [("gesture", "link"), ("exit", "1"), ("was", ""), ("to", "7")];
    let (_, html) = bench.shape(1, "4", &link).await?;
    assert!(
        html.contains(r#"data-recule="undo" data-was="1""#)
            && html.contains(r#"data-recule="redo" data-was="" disabled"#)
    );
    let (status, html) = bench.shape(2, "4", &step("undo", "1")).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains(r#"data-ouvre="4""#), "{html}");
    assert!(
        html.contains(r#"data-recule="undo" data-was="" disabled"#)
            && html.contains(r#"data-recule="redo" data-was="2""#)
    );
    assert_eq!(bench.at("3/buttons/1/next").await?, Value::Null);
    // Renvoyé après une coupure : pas annulé deux fois.
    assert_eq!(bench.shape(2, "4", &step("undo", "1")).await?.0, StatusCode::OK);
    assert_eq!(bench.gestures().await?, 2);
    assert_eq!(bench.shape(3, "4", &step("redo", "2")).await?.0, StatusCode::OK);
    assert_eq!(bench.at("3/buttons/1/next").await?, json!(7));
    for (way, was, status) in [
        ("undo", "1", StatusCode::CONFLICT),
        ("undo", "x", StatusCode::BAD_REQUEST),
        ("ecrire", "3", StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(bench.shape(4, "4", &step(way, was)).await?.0, status, "{way} {was}");
    }
    // Le dernier geste d'une autre personne : refusé, avec son nom.
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES (uuidv7(), 'samira@example.org', 'Samira', 'agent')",
    )
    .execute(&bench.pool)
    .await?;
    sqlx::query(
        "UPDATE bot_draft_ops SET author_id = (SELECT id FROM agents WHERE display_name = 'Samira') WHERE revision = 3",
    )
    .execute(&bench.pool)
    .await?;
    let (status, said) = bench.shape(5, "4", &step("undo", "3")).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && said.contains("Samira"), "{status} {said}");
    Ok(())
}

/// Un bouton de plus, déplacé, retiré : ses textes et sa suite le suivent ; l'état des boutons doit être celui de l'écran.
#[tokio::test]
async fn ac_p5_t7_buttons_reworked() -> R {
    let bench = Bench::new("admin").await?;
    let state = |html: &str| -> R<String> {
        let rest = html.split_once(r#"data-boutons=""#).ok_or("aucun bouton")?.1;
        Ok(rest.split_once('"').ok_or("illisible")?.0.to_owned())
    };
    let send = |change, rank, was| [("gesture", "buttons"), ("change", change), ("rank", rank), ("was", was)];
    let before = bench.at("3/buttons").await?;
    let first = bench.at("3/buttons/0").await?;
    let (_, html) = bench.shape(1, "4", &[("gesture", "link"), ("exit", "1"), ("was", ""), ("to", "")]).await?;
    let offers = |html: &str, change: &str| html.matches(&format!(r#"data-change="{change}""#)).count();
    assert_eq!((offers(&html, "add"), offers(&html, "remove")), (1, 0), "deux boutons au moins");
    let was = state(&html)?;
    let (status, html) = bench.shape(2, "4", &send("add", "", &was)).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(bench.at("3/buttons/2").await?, json!({"label": {}, "next": null}));
    assert_eq!((offers(&html, "add"), offers(&html, "remove")), (1, 3));
    let was = state(&html)?;
    let (_, html) = bench.shape(3, "4", &send("down", "0", &was)).await?;
    assert_eq!(bench.at("3/buttons/1").await?, first);
    let old = state(&html)?;
    let (_, html) = bench.shape(4, "4", &send("up", "1", &old)).await?;
    assert_eq!(bench.at("3/buttons/0").await?, first);
    // Une page en retard, un bouton qui n'existe pas, un bloc sans boutons.
    assert_eq!(bench.shape(5, "4", &send("remove", "2", &old)).await?.0, StatusCode::CONFLICT);
    let was = state(&html)?;
    assert_eq!(bench.shape(5, "4", &send("up", "9", &was)).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bench.shape(5, "5", &send("add", "", &was)).await?.0, StatusCode::CONFLICT);
    let was = state(&html)?;
    assert_eq!(bench.shape(5, "4", &send("up", "", &was)).await?.0, StatusCode::BAD_REQUEST);
    let (_, html) = bench.shape(6, "4", &send("remove", "2", &was)).await?;
    assert_eq!(bench.at("3/buttons").await?, before);
    let was = state(&html)?;
    let (status, said) = bench.shape(7, "4", &send("remove", "0", &was)).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && said.contains("au moins deux"), "{status} {said}");
    let mut full = bench.shape(8, "4", &[("gesture", "link"), ("exit", "1"), ("was", ""), ("to", "")]).await?.1;
    for op in 9..16 {
        assert_eq!(offers(&full, "add"), 1, "{op}");
        let was = state(&full)?;
        full = bench.shape(op, "4", &[("gesture", "buttons"), ("change", "add"), ("rank", ""), ("was", &was)]).await?.1;
    }
    assert_eq!((offers(&full, "add"), offers(&full, "remove")), (0, 9));
    assert!(full.contains("Ce bloc a tous les boutons permis"), "{full}");
    Ok(())
}

/// Le geste défait est montré dans son parcours, même demandé depuis un autre.
#[tokio::test]
async fn ac_p5_t7_undo_shows_its_flow() -> R {
    let bench = Bench::new("admin").await?;
    let mut two = plan();
    let other = json!({"id": 2, "name": "Autre", "kind": "main", "trigger": {"channels": [], "paths": ["/autre"], "locales": []},
        "blocks": [{"id": 10, "type": "start", "next": null}]});
    two["flows"].as_array_mut().ok_or("parcours")?.insert(0, other);
    sqlx::query("UPDATE bot_draft SET plan = $1, next_id = 11, next_flow = 3")
        .bind(two.to_string())
        .execute(&bench.pool)
        .await?;
    let link = [("gesture", "link"), ("exit", "1"), ("was", ""), ("to", "7")];
    assert_eq!(bench.shape(1, "4", &link).await?.0, StatusCode::OK);
    let op = "0190a8f0-0000-4000-8000-000000000002";
    let undo = [("gesture", "undo"), ("flow", "2"), ("layer", "texts"), ("op", op), ("was", "1")];
    let (status, html) = bench.send(&undo).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains(r#"data-flow="1""#) && html.contains(r#"data-ouvre="4""#), "{html}");
    Ok(())
}

/// Une réponse, un article, une liste, un classement : on choisit parmi ce qui peut servir ; rien d'archivé, de privé ni de pas
/// publié n'entre dans le bot, même demandé à la main.
#[tokio::test]
async fn ac_p5_t7_link_unusable_response_refused() -> R {
    let id = |n: u32| format!("0190a8f0-0000-7000-8000-{n:012}");
    let bench = Bench::new("admin").await?;
    let sql = "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at, archived_at)
         SELECT v.id::uuid, v.title, v.scope, a.id, now(), now(), CASE WHEN v.gone THEN now() END FROM (SELECT min(id::text)::uuid AS id FROM agents) a,
         (VALUES ('0190a8f0-0000-7000-8000-000000000001', 'Son accès <b>', 'public', false), ('0190a8f0-0000-7000-8000-000000000002', 'Interne', 'agents', false),
                 ('0190a8f0-0000-7000-8000-000000000003', 'Ancienne', 'public', true)) AS v (id, title, scope, gone);
       INSERT INTO bot_lists (id, name, created_at, archived_at) VALUES ('0190a8f0-0000-7000-8000-000000000004', 'Idées', now(), NULL),
         ('0190a8f0-0000-7000-8000-000000000005', 'Vieilles idées', now(), now());
       INSERT INTO tags (id, slug, label, color, archived_at) VALUES
         ('0190a8f0-0000-7000-8000-000000000006', 'acces', '{\"fr\":\"Accès\",\"ar\":\"الدخول\",\"en\":\"Access\"}', '#2743b8', NULL),
         ('0190a8f0-0000-7000-8000-000000000007', 'vieux', '{\"fr\":\"Vieux\",\"ar\":\"قديم\",\"en\":\"Old\"}', '#2743b8', now());
       INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired) VALUES
         ('product', 'ecran', 'Écran', 'شاشة', 'Screen', 1, false), ('product', 'borne', 'Borne', 'محطة', 'Kiosk', 2, true), ('theme', 'son', 'Son', 'صوت', 'Sound', 1, false)";
    sqlx::raw_sql(sql).execute(&bench.pool).await?;
    let author: String = sqlx::query_scalar("SELECT id::text FROM agents LIMIT 1").fetch_one(&bench.pool).await?;
    let (first, second) = (id(8), id(9));
    let page =
        |id, original, lang, title| testkit::articles::Page { id, original, lang, slug: "a", title, body: "Texte." };
    testkit::articles::publish(&bench.pool, &author, page(&first, &first, "fr", "Régler le son")).await?;
    testkit::articles::publish(&bench.pool, &author, page(&second, &first, "ar", "ضبط الصوت")).await?;
    let mark = |n| format!("tag:{}", id(n));
    for (kind, offers, never, made) in [
        (
            "answer",
            vec![(id(1), "Son accès &#60;b&#62;")],
            vec![id(2), id(3), "x".to_owned()],
            json!({"id": 10, "type": "answer", "response": id(1)}),
        ),
        (
            "article",
            vec![(id(8), "Régler le son")],
            vec![id(9), id(3)],
            json!({"id": 10, "type": "article", "article": id(8), "next": null}),
        ),
        ("list", vec![(id(4), "Idées")], vec![id(5)], json!({"id": 10, "type": "list", "list": id(4), "text": {}})),
        (
            "mark",
            vec![
                (mark(6), "Étiquette : Accès"),
                ("product:ecran".to_owned(), "Produit : Écran"),
                ("priority:high".to_owned(), "Priorité : haute"),
            ],
            vec![mark(7), "product:borne".to_owned(), "product:son".to_owned(), "priority:x".to_owned(), id(6)],
            json!({"id": 10, "type": "mark", "tag": id(6), "next": null}),
        ),
    ] {
        let (status, html) = bench.get(&format!("/bot/choices?kind={kind}")).await?;
        assert_eq!(status, StatusCode::OK, "{html}");
        for (value, name) in &offers {
            assert!(html.contains(&format!(r#"<option value="{value}">{name}</option>"#)), "{kind} {value} : {html}");
        }
        sqlx::raw_sql("DELETE FROM bot_draft_ops").execute(&bench.pool).await?;
        sqlx::query("UPDATE bot_draft SET plan = $1, next_id = 10")
            .bind(plan().to_string())
            .execute(&bench.pool)
            .await?;
        let add = |address| [("gesture", "add"), ("exit", "1"), ("was", ""), ("kind", kind), ("address", address)];
        for value in never.iter().map(String::as_str).chain([""]) {
            assert!(value.is_empty() || !html.contains(&format!("\"{value}\"")), "{kind} {value} : {html}");
            let (status, said) = bench.shape(1, "4", &add(value)).await?;
            assert!(
                status == StatusCode::UNPROCESSABLE_ENTITY && said.contains("plus disponible"),
                "{kind} {value} : {status} {said}"
            );
        }
        let (first, _) = offers.first().ok_or("rien d'offert")?;
        let (status, html) = bench.shape(2, "4", &add(first)).await?;
        assert_eq!(status, StatusCode::OK, "{kind} : {html}");
        assert_eq!(bench.at("9").await?, made, "{kind}");
        assert!(html.contains(&format!(r#"data-autre="{kind}" data-de="10" data-etait="{first}""#)), "{html}");
        // Changé pour le même choix : rien à écrire ; pour un choix refusé : rien d'écrit.
        let choose = |was, value| [("gesture", "choose"), ("was", was), ("value", value)];
        assert_eq!(bench.shape(3, "10", &choose(first, first)).await?.0, StatusCode::OK);
        let bad = never.first().ok_or("rien de refusé")?;
        assert_eq!(bench.shape(4, "10", &choose(first, bad)).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(bench.gestures().await?, 1);
        if let Some((other, _)) = offers.get(1) {
            assert_eq!(bench.shape(5, "10", &choose(bad, other)).await?.0, StatusCode::CONFLICT);
            assert_eq!(bench.shape(6, "10", &choose(first, other)).await?.0, StatusCode::OK);
            assert_eq!(bench.at("9/product").await?, json!("ecran"));
            assert_eq!(bench.shape(7, "10", &choose(other, "priority:high")).await?.0, StatusCode::OK);
            assert_eq!(bench.at("9/priority").await?, json!("high"));
        }
    }
    assert_eq!(
        bench.shape(8, "3", &[("gesture", "choose"), ("was", ""), ("value", &id(1))]).await?.0,
        StatusCode::CONFLICT
    );
    for path in ["/bot/choices", "/bot/choices?kind=message", "/bot/choices?kind=x"] {
        assert_eq!(bench.get(path).await?.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(Bench::new("agent").await?.get("/bot/choices?kind=answer").await?.0, StatusCode::FORBIDDEN);
    Ok(())
}

/// L'image d'un bloc : envoyée d'abord, posée ensuite par son numéro ; ni inconnue, ni refusée par la copie.
#[tokio::test]
async fn ac_p5_t7_image_block_from_a_sent_file() -> R {
    let id = |n: u32| format!("0190a8f0-0000-7000-8000-{n:012}");
    let bench = Bench::new("admin").await?;
    let sql = r"INSERT INTO article_images (id, source, author_id, created_at)
         SELECT v.id::uuid, '\x01', a.id, now() FROM (SELECT min(id::text)::uuid AS id FROM agents) a,
         (VALUES ('0190a8f0-0000-7000-8000-000000000001'), ('0190a8f0-0000-7000-8000-000000000002'), ('0190a8f0-0000-7000-8000-000000000003')) AS v (id);
       UPDATE article_images SET state = 'ready', source = NULL, png = '\x01', width = 1, height = 1, settled_at = now()
         WHERE id = '0190a8f0-0000-7000-8000-000000000002';
       UPDATE article_images SET state = 'refused', source = NULL, refusal = 'unreadable', settled_at = now()
         WHERE id = '0190a8f0-0000-7000-8000-000000000003'";
    sqlx::raw_sql(sql).execute(&bench.pool).await?;
    let add = |address| [("gesture", "add"), ("exit", "1"), ("was", ""), ("kind", "image"), ("address", address)];
    let nevers = [id(3), id(4), "x".to_owned(), String::new()];
    for never in &nevers {
        let (status, said) = bench.shape(1, "4", &add(never)).await?;
        assert!(
            status == StatusCode::UNPROCESSABLE_ENTITY && said.contains("Envoyez-la de nouveau"),
            "{never} : {said}"
        );
    }
    // Sa copie se prépare encore : le bloc arrive, la vérification le dira.
    let (one, two, refused) = (id(1), id(2), id(3));
    let (status, html) = bench.shape(2, "4", &add(&one)).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(bench.at("9").await?, json!({"id": 10, "type": "image", "text": {}, "image": id(1), "next": null}));
    assert!(html.contains(&format!(r#"<a href="/media/{}" target="_blank""#, id(1))), "{html}");
    assert!(html.contains(&format!(r#"data-autre="image" data-de="10" data-etait="{}""#, id(1))), "{html}");
    let choose = |value| [("gesture", "choose"), ("was", one.as_str()), ("value", value)];
    assert_eq!(bench.shape(3, "10", &choose(&refused)).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bench.shape(4, "10", &choose(&two)).await?.0, StatusCode::OK);
    assert_eq!(bench.at("9/image").await?, json!(two));
    assert_eq!(bench.get("/bot/choices?kind=image").await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Un bloc déplacé : la page le montre ailleurs, le bot ne change pas ; « Ranger » n'est offert que s'il sert.
#[tokio::test]
async fn ac_p5_t7_place_is_not_a_gesture() -> R {
    let bench = Bench::new("admin").await?;
    let place = |places| [("gesture", "place"), ("places", places)];
    let tidy = |html: &str| html.contains(r#"<button type="button" id="ranger" class="button-link">"#);
    let (_, html) = bench.get("/bot").await?;
    assert!(html.contains("data-deplace") && html.contains(r#"id="ranger""#) && !tidy(&html));
    let (status, html) = bench.shape(1, "4", &place("4:80:-40 9:0:8")).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains(r#"data-dx="80" data-dy="-40""#) && html.contains(r#"data-dx="0" data-dy="8""#), "{html}");
    assert!(tidy(&html));
    assert_eq!(bench.gestures().await?, 0);
    let many = vec!["4:8:8"; 151].join(" ");
    for bad in ["", "4", "4:8", "4:8:8:8", "0:8:8", "4:x:8", "4:20001:0", "4:8:8  9:8:8", many.as_str()] {
        assert_eq!(bench.shape(2, "4", &place(bad)).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(bench.shape(2, "4", &place("77:8:8")).await?.0, StatusCode::CONFLICT);
    let (_, html) = bench.shape(3, "4", &place("4:0:0 9:0:0")).await?;
    assert!(!tidy(&html) && !html.contains(r#"data-dx="80""#));
    // Qui ne modifie pas le bot ne déplace rien.
    let (_, html) = Bench::new("agent").await?.get("/bot").await?;
    assert!(!html.contains("data-deplace") && !html.contains(r#"id="ranger""#));
    Ok(())
}

/// Une note de l'équipe se lit sur le bloc, dans le plan et dans le panneau, sans rien changer au bot ; ni les versions en ligne ni l'exemple
/// n'en ont.
#[tokio::test]
async fn ac_p5_t7_note_is_not_a_gesture() -> R {
    let bench = Bench::new("admin").await?;
    let (_, bare) = bench.get("/bot").await?;
    assert!(
        bare.contains(r#"id="champ-3-note""#) && !bare.contains("bloc-note") && !bare.contains("plan-note"),
        "{bare}"
    );
    // Renvoyée après une coupure : déjà gardée.
    for _ in 0..2 {
        let (status, html) = bench.set(1, "3", "note", "", " À revoir avec <b>Aïcha</b> ").await?;
        assert_eq!(status, StatusCode::OK, "{html}");
        for place in [r#"<p class="bloc-note">"#, r#"<small class="plan-note">"#, r#"id="champ-3-note""#] {
            let after = html.split(place).nth(1).ok_or("note absente")?;
            assert!(
                after.chars().take(700).collect::<String>().contains("À revoir avec &#60;b&#62;Aïcha&#60;/b&#62;"),
                "{place} {html}"
            );
        }
        assert_eq!(html.matches("bloc-note").count(), 1);
    }
    assert_eq!((bench.kept().await?, bench.gestures().await?), (plan(), 0));
    // La note du début et celle du passage à l'équipe : aussi.
    for id in ["1", "9"] {
        assert_eq!(bench.set(2, id, "note", "", "Ici").await?.0, StatusCode::OK, "{id}");
    }
    let (status, said) = bench.set(3, "3", "note", "", "Autre").await?;
    assert!(status == StatusCode::CONFLICT && said.contains("Modifié entre-temps"), "{status} {said}");
    let (status, said) = bench.set(4, "4", "note", "", &"é".repeat(limits::BOT_NOTE_MAX_CHARS + 1)).await?;
    assert!(
        status == StatusCode::UNPROCESSABLE_ENTITY && said.contains("500 caractères") && !said.contains("éé"),
        "{said}"
    );
    assert_eq!(bench.set(5, "90", "note", "", "Perdue").await?.0, StatusCode::CONFLICT);
    // L'exemple et l'aperçu n'en disent rien.
    for path in ["/bot?version=example", "/bot/preview"] {
        let (_, html) = bench.get(path).await?;
        assert!(!html.contains("À revoir avec") && !html.contains("bloc-note"), "{path}");
    }
    // Qui suit le brouillon la lit, sans champ pour l'écrire.
    let reader = agent(&bench.pool, "agent").await?.1;
    let req =
        Request::get("/bot").header(header::COOKIE, reader).header(header::ACCEPT_LANGUAGE, "fr").body(Body::empty())?;
    let html = body(bench.app.clone().oneshot(req).await?).await?;
    assert!(
        html.contains("bloc-note") && html.matches("À revoir avec").count() >= 3 && !html.contains("champ-3-note"),
        "{html}"
    );
    // Vidée : retirée.
    let (_, html) = bench.set(6, "3", "note", "À revoir avec <b>Aïcha</b>", "  ").await?;
    assert!(!html.contains("À revoir avec"), "{html}");
    Ok(())
}

/// Un bot vide se commence d'un bouton : un parcours et son Début. Un double clic, ou une seconde personne, n'en fait pas deux.
#[tokio::test]
async fn ac_p5_t7_start_an_empty_bot() -> R {
    let bench = Bench::new("admin").await?;
    let button = r#"<input type="hidden" name="gesture" value="start">"#;
    assert!(!bench.get("/bot").await?.1.contains(button), "déjà commencé");
    // Rien n'est remplacé.
    let before = bench.kept().await?;
    assert_eq!(bench.send(&[("gesture", "start")]).await?.0, StatusCode::OK);
    assert_eq!(bench.kept().await?, before);
    sqlx::query("DELETE FROM bot_draft").execute(&bench.pool).await?;
    assert!(bench.get("/bot").await?.1.contains(button));
    for _ in 0..2 {
        assert_eq!(bench.send(&[("gesture", "start")]).await?.0, StatusCode::OK);
        let flows = serde_json::json!([{ "id": 1, "name": "Accueil", "kind": "default", "blocks": [{ "id": 1, "type": "start", "next": null }] }]);
        assert_eq!(bench.kept().await?.pointer("/flows"), Some(&flows));
    }
    let (_, html) = bench.get("/bot").await?;
    assert!(html.contains(r#"id="ajoute-1-0""#) && !html.contains(button));
    // Une autre personne a cliqué la première.
    let (other, _) = agent(&bench.pool, "agent").await?;
    sqlx::query("UPDATE bot_draft_ops SET author_id = $1::uuid").bind(other.to_string()).execute(&bench.pool).await?;
    assert_eq!(bench.send(&[("gesture", "start")]).await?.0, StatusCode::OK);
    assert_eq!(bench.gestures().await?, 1);
    // Un bot vidé de ses parcours n'est pas un bot à commencer : le bouton n'y ferait rien.
    sqlx::query(r#"UPDATE bot_draft SET plan = '{"format": 3, "responses": [], "flows": []}'"#)
        .execute(&bench.pool)
        .await?;
    assert!(!bench.get("/bot").await?.1.contains(button));
    // Une version, même arrêtée : le bot existe déjà.
    sqlx::query("DELETE FROM bot_draft").execute(&bench.pool).await?;
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, created_at)
         VALUES (1, 'first', '{fr}', '{}', '{}', sha256('a'), sha256('b'), now())",
    )
    .execute(&bench.pool)
    .await?;
    assert!(!bench.get("/bot").await?.1.contains(button));
    // Qui ne modifie pas le bot ne le commence pas.
    let other = Bench::new("agent").await?;
    sqlx::query("DELETE FROM bot_draft").execute(&other.pool).await?;
    assert!(!other.get("/bot").await?.1.contains(button));
    assert_eq!(other.send(&[("gesture", "start")]).await?.0, StatusCode::FORBIDDEN);
    Ok(())
}

/// Un sous-parcours s'appelle depuis un parcours, et finit par une de ses sorties ; chacun n'est offert que là où il sert.
#[tokio::test]
async fn ac_p5_t7_call_and_end_a_sub_flow() -> R {
    let bench = Bench::new("admin").await?;
    let offers = |html: &str| [html.contains(r#"data-sorte="call""#), html.contains(r#"data-sorte="end""#)];
    assert_eq!(offers(&bench.get("/bot").await?.1), [false, false], "aucun sous-parcours");
    let mut kept = bench.kept().await?;
    let sub = serde_json::json!({ "id": 2, "name": "Connexion", "kind": "sub", "exits": ["Réglé", "Pas réglé"],
        "blocks": [{ "id": 20, "type": "start" }] });
    kept.pointer_mut("/flows").and_then(Value::as_array_mut).ok_or("parcours")?.push(sub);
    let sql = "UPDATE bot_draft SET plan = $1, next_id = 30, next_flow = 3";
    sqlx::query(sql).bind(kept.to_string()).execute(&bench.pool).await?;
    assert_eq!(offers(&bench.get("/bot").await?.1), [true, false]);
    assert_eq!(offers(&bench.get("/bot?flow=2").await?.1), [false, true]);
    // Les choix suivent le parcours où l'on est.
    for (query, shown) in [
        ("kind=call&flow=1", vec![r#"<option value="2">Connexion</option>"#]),
        (
            "kind=end&flow=2",
            vec![r#"<option value="0:Réglé">Réglé</option>"#, r#"<option value="1:Pas réglé">Pas réglé</option>"#],
        ),
        ("kind=call&flow=2", vec![]),
        ("kind=end&flow=1", vec![]),
        ("kind=end", vec![]),
    ] {
        let (status, html) = bench.get(&format!("/bot/choices?{query}")).await?;
        assert_eq!((status, html.matches("<option").count()), (StatusCode::OK, shown.len()), "{query} : {html}");
        assert!(shown.iter().all(|option| html.contains(option)), "{query} : {html}");
    }
    let add = |kind, address| [("gesture", "add"), ("exit", "0"), ("was", ""), ("kind", kind), ("address", address)];
    // Demandés à la main là où ils n'ont pas leur place : refusés, sans rien écrire.
    for (n, block, kind, address) in
        [(1, "9", "end", "0:Réglé"), (2, "20", "call", "2"), (3, "20", "end", "2:Autre"), (4, "9", "call", "1")]
    {
        let (status, html) = bench.shape(n, block, &add(kind, address)).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind} {address}");
        // Pas offert là : refusé pour cela, avant de chercher ce que donnerait le bot.
        assert!(html.contains("Ce choix n’est plus disponible"), "{kind} {address} : {html}");
    }
    assert_eq!(bench.gestures().await?, 0);
    let (status, html) = bench.shape(5, "20", &add("end", "0:Réglé")).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let end = bench.kept().await?.pointer("/flows/1/blocks/1").ok_or("fin")?.clone();
    assert_eq!((end.get("type"), end.get("exit")), (Some(&"sub_end".into()), Some(&0.into())), "{end}");
    // Une autre sortie pour la même fin.
    let id = end.get("id").ok_or("numéro")?.to_string();
    assert!(bench.get("/bot?flow=2").await?.1.contains(r#"data-autre="end""#));
    let (status, html) = bench.shape(6, &id, &[("gesture", "choose"), ("was", "0"), ("value", "1:Pas réglé")]).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(bench.kept().await?.pointer("/flows/1/blocks/1/exit"), Some(&1.into()));
    let call = [("gesture", "add"), ("exit", "1"), ("was", ""), ("kind", "call"), ("address", "2")];
    let (status, html) = bench.shape(7, "4", &call).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Réglé") && html.contains("Pas réglé"), "une suite par sortie");
    // Posé entre deux blocs, il garde le chemin par sa première sortie.
    let call = [("gesture", "add"), ("exit", "0"), ("was", "5"), ("kind", "call"), ("address", "2")];
    let (status, html) = bench.shape(8, "4", &call).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let blocks = bench.kept().await?.pointer("/flows/0/blocks").cloned().ok_or("blocs")?;
    let last = blocks.as_array().and_then(|blocks| blocks.last()).ok_or("bloc")?.clone();
    assert_eq!(last.get("exits"), Some(&serde_json::json!([5, null])), "{last}");
    Ok(())
}

/// Une collègue retire une sortie d'un sous-parcours : les suivantes changent de rang, et une page déjà ouverte n'en prend pas une autre.
#[tokio::test]
async fn ac_p5_t12_exit_removed_meanwhile_is_not_another() -> R {
    let bench = Bench::new("admin").await?;
    let mut kept = bench.kept().await?;
    let sub = serde_json::json!({ "id": 2, "name": "Connexion", "kind": "sub", "exits": ["Perdu", "Réglé", "Tard"],
        "blocks": [{ "id": 20, "type": "start" }] });
    kept.pointer_mut("/flows").and_then(Value::as_array_mut).ok_or("parcours")?.push(sub);
    let sql = "UPDATE bot_draft SET plan = $1, next_id = 30, next_flow = 3";
    sqlx::query(sql).bind(kept.to_string()).execute(&bench.pool).await?;
    let call = [("gesture", "add"), ("exit", "1"), ("was", ""), ("kind", "call"), ("address", "2")];
    let (status, html) = bench.shape(1, "4", &call).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let named = |html: &str, rank: u32, name: &str| {
        html.contains(&format!(r#"data-de="30" data-rang="{rank}" data-nom="{name}" data-etait="""#))
    };
    assert!(named(&html, 0, "Perdu") && named(&html, 1, "Réglé") && named(&html, 2, "Tard"), "{html}");
    assert_eq!(html.matches("data-nom=").count(), 3, "seulement les sorties d'un sous-parcours");
    // « Perdu » retirée.
    let mut kept = bench.kept().await?;
    *kept.pointer_mut("/flows/1/exits").ok_or("sorties")? = serde_json::json!(["Réglé", "Tard"]);
    let blocks = kept.pointer_mut("/flows/0/blocks").and_then(Value::as_array_mut).ok_or("blocs")?;
    *blocks.last_mut().and_then(|block| block.pointer_mut("/exits")).ok_or("suites")? = serde_json::json!([null, null]);
    let mine = kept.to_string();
    sqlx::query("UPDATE bot_draft SET plan = $1").bind(&mine).execute(&bench.pool).await?;
    let link = |name| [("gesture", "link"), ("exit", "1"), ("name", name), ("was", ""), ("to", "5")];
    let add = |name| [("gesture", "add"), ("exit", "1"), ("name", name), ("was", ""), ("kind", "message")];
    let end = |choice| [("gesture", "add"), ("exit", "0"), ("was", ""), ("kind", "end"), ("address", choice)];
    for (n, block, form, refused) in [
        (2, "30", &link("Réglé")[..], StatusCode::CONFLICT),
        (3, "30", &link("")[..], StatusCode::CONFLICT),
        (4, "30", &add("Réglé")[..], StatusCode::CONFLICT),
        (5, "20", &end("1:Réglé")[..], StatusCode::UNPROCESSABLE_ENTITY),
        (6, "20", &end("1")[..], StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        assert_eq!(bench.shape(n, block, form).await?.0, refused, "{form:?}");
    }
    assert_eq!(bench.kept().await?, serde_json::from_str::<Value>(&mine)?);
    let (status, html) = bench.shape(7, "30", &link("Tard")).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let kept = bench.kept().await?;
    let blocks = kept.pointer("/flows/0/blocks").and_then(Value::as_array).ok_or("blocs")?;
    assert_eq!(blocks.last().and_then(|block| block.get("exits")), Some(&serde_json::json!([null, 5])));
    Ok(())
}

/// Le contenu d'un bloc, tel que la page le tient pour le copier.
fn seal(html: &str, id: u32) -> R<String> {
    let sheet = html.split(&format!(r#"<section id="fiche-{id}""#)).nth(1).ok_or("fiche")?;
    let head = sheet.split('>').next().ok_or("fiche")?;
    Ok(head.split(r#"data-sceau=""#).nth(1).and_then(|rest| rest.split('"').next()).ok_or("sceau")?.to_owned())
}

/// Dupliqué : à côté, avec ses suites, ouvert aussitôt. Changé entre-temps par une autre personne : rien n'est copié.
#[tokio::test]
async fn ac_p5_t7_block_duplicated_from_its_panel() -> R {
    let bench = Bench::new("admin").await?;
    let html = bench.get("/bot").await?.1;
    let (seen, start) = (seal(&html, 3)?, seal(&html, 1));
    assert!(start.is_err(), "le Début ne se copie pas");
    let copy = |seen| [("gesture", "duplicate"), ("copied", seen)];
    let (status, html) = bench.shape(1, "3", &copy(&seen)).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let made = json!({"id": 10, "type": "message", "text": {"fr": "Merci {{2}}.\nBienvenue."}, "next": 4});
    assert_eq!(bench.at("9").await?, made);
    assert!(html.contains(r#"data-ouvre="10""#), "la copie s'ouvre");
    // Renvoyé après une coupure : une seule copie.
    assert_eq!(bench.shape(1, "3", &copy(&seen)).await?.0, StatusCode::OK);
    assert_eq!(bench.gestures().await?, 1);
    // Où il mène ne compte pas, ce qu'il dit, si.
    let link = [("gesture", "link"), ("exit", "0"), ("was", "4"), ("to", "")];
    assert_eq!(bench.shape(2, "3", &link).await?.0, StatusCode::OK);
    assert_eq!(bench.shape(3, "3", &copy(&seen)).await?.0, StatusCode::OK);
    assert_eq!(bench.set(4, "3", "text-fr", "Merci {{Prénom}}.\nBienvenue.", "Merci.").await?.0, StatusCode::OK);
    let (status, said) = bench.shape(5, "3", &copy(&seen)).await?;
    assert!(status == StatusCode::CONFLICT && said.contains("Voici la page à jour"), "{status} {said}");
    assert_eq!(bench.shape(6, "99", &copy(&seen)).await?.0, StatusCode::CONFLICT);
    let (status, said) = bench.shape(7, "1", &copy(&seen)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    assert_eq!(bench.gestures().await?, 4);
    Ok(())
}

/// Les suites d'un bloc, telles que la page les montre.
fn html_ways(html: &str, id: u32) -> R<String> {
    let from = html.split(&format!(r#"id="retire-{id}""#)).nth(1).ok_or("bloc")?;
    Ok(from.split(r#"data-etait=""#).nth(1).and_then(|rest| rest.split('"').next()).ok_or("suites")?.to_owned())
}

/// Plusieurs blocs en un geste : copiés avec leurs liens, collés, retirés ; un seul « Annuler ».
#[tokio::test]
async fn ac_p5_t7_several_blocks_in_one_gesture() -> R {
    let bench = Bench::new("admin").await?;
    let first = bench.kept().await?;
    let html = bench.get("/bot").await?.1;
    let seen = format!("{},{}", seal(&html, 3)?, seal(&html, 4)?);
    let copy = |seen| [("gesture", "duplicate"), ("copied", seen)];
    let (status, html) = bench.shape(1, "3,4", &copy(&seen)).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(bench.at("9/next").await?, json!(11), "la copie mène à la copie");
    assert!(html.contains(r#"data-ouvre="11""#), "la dernière copie");
    // Il manque un état, il y en a un de trop, un bloc n'existe pas, un autre a changé : rien n'est écrit.
    let bad = StatusCode::BAD_REQUEST;
    assert_eq!(bench.shape(2, "3,4,5", &copy(&seen)).await?.0, bad);
    let extra = format!("{seen},en trop");
    assert_eq!(bench.shape(2, "3,4", &copy(&extra)).await?.0, bad);
    assert_eq!(bench.shape(2, "3,x", &copy(&seen)).await?.0, bad);
    assert_eq!(bench.shape(2, "3,99", &copy(&seen)).await?.0, StatusCode::CONFLICT);
    let half = format!("{},périmé", seal(&html, 3)?);
    assert_eq!(bench.shape(2, "3,4", &copy(&half)).await?.0, StatusCode::CONFLICT, "un seul a changé");
    let many = (1..=limits::BOT_FLOW_BLOCKS_MAX + 1).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    let as_many = ",".repeat(limits::BOT_FLOW_BLOCKS_MAX);
    assert_eq!(bench.shape(2, &many, &copy(&as_many)).await?.0, bad);
    let one_less = ",".repeat(limits::BOT_FLOW_BLOCKS_MAX - 1);
    assert_eq!(bench.shape(2, &many, &copy(&one_less)).await?.0, bad);
    let most = (1..=limits::BOT_FLOW_BLOCKS_MAX).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
    assert_eq!(bench.shape(2, &most, &copy(&one_less)).await?.0, StatusCode::CONFLICT, "autant qu'un parcours : lus");
    let drop = |was| [("gesture", "remove"), ("was", was)];
    assert_eq!(bench.shape(3, "10,11", &drop("11,")).await?.0, StatusCode::CONFLICT);
    let ways = html_ways(&html, 11)?;
    let was = format!("11,{ways}");
    assert_eq!(bench.shape(4, "1,10", &drop("2,11")).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "le Début reste");
    let (status, html) = bench.shape(5, "10,11", &drop(&was)).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(bench.kept().await?.pointer("/flows"), first.pointer("/flows"));
    assert_eq!(bench.gestures().await?, 2);
    Ok(())
}

/// Collé sur une sortie, même d'un autre parcours : il garde le chemin ; là où il n'a pas sa place, la raison est dite.
#[tokio::test]
async fn ac_p5_t7_copied_block_pasted_on_an_exit() -> R {
    let bench = Bench::new("admin").await?;
    let mut kept = bench.kept().await?;
    let sub = json!({ "id": 2, "name": "Connexion", "kind": "sub", "exits": ["Réglé"],
        "blocks": [{ "id": 20, "type": "start", "next": 21 }, { "id": 21, "type": "sub_end", "exit": 0 }] });
    kept.pointer_mut("/flows").and_then(Value::as_array_mut).ok_or("parcours")?.push(sub);
    let sql = "UPDATE bot_draft SET plan = $1, next_id = 30, next_flow = 3";
    sqlx::query(sql).bind(kept.to_string()).execute(&bench.pool).await?;
    let (main, other) = (bench.get("/bot").await?.1, bench.get("/bot?flow=2").await?.1);
    let (question, team, end) = (seal(&main, 2)?, seal(&main, 9)?, seal(&other, 21)?);
    let paste = |exit, was, source, seen| {
        [("gesture", "paste"), ("exit", exit), ("was", was), ("source", source), ("copied", seen)]
    };
    let (status, html) = bench.shape(1, "20", &paste("0", "21", "2", &question)).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let made = json!({"id": 30, "type": "question", "name": "Prénom 2", "answer": "short_text",
        "text": {"fr": "Votre prénom ?"}, "fallback": {"fr": "vous"}, "received": 21, "skipped": null});
    assert_eq!(bench.kept().await?.pointer("/flows/1/blocks/2"), Some(&made));
    let refused = StatusCode::UNPROCESSABLE_ENTITY;
    for (to, exit, was, source, seen, status, why) in [
        ("5", "0", "6", "9", &team, refused, "finit le parcours"),
        ("4", "1", "", "21", &end, refused, "ne se colle que dans son propre sous-parcours"),
        ("4", "1", "5", "9", &team, StatusCode::CONFLICT, "Voici la page à jour"),
        ("4", "1", "", "9", &question, StatusCode::CONFLICT, "copié a changé"),
        ("4", "1", "", "77", &team, StatusCode::CONFLICT, "copié a changé"),
        ("4", "1", "", "x", &team, StatusCode::BAD_REQUEST, ""),
    ] {
        let (got, said) = bench.shape(2, to, &paste(exit, was, source, seen)).await?;
        assert!(got == status && said.contains(why), "{to} {source} : {got} {said}");
    }
    assert_eq!(bench.gestures().await?, 1);
    let (status, html) = bench.shape(3, "4", &paste("1", "", "9", &team)).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(bench.at("3/buttons/1/next").await?, json!(31));
    Ok(())
}

/// Des blocs choisis deviennent un sous-parcours, appelé à leur place, puis d'ailleurs ; chaque refus dit quoi faire.
#[tokio::test]
async fn ac_p5_t7_blocks_become_a_sub_flow() -> R {
    let bench = Bench::new("admin").await?;
    let first = bench.kept().await?;
    let form = r#"<form id="groupe-sous""#;
    assert!(bench.get("/bot").await?.1.contains(form));
    let into = |was, name| [("gesture", "into"), ("was", was), ("value", name)];
    let refused = StatusCode::UNPROCESSABLE_ENTITY;
    for (blocks, was, name, status, why) in [
        ("3,4", "4,5", "  ", refused, "un nom court"),
        ("3,4", "4,6", "Accueil", StatusCode::CONFLICT, "Modifié entre-temps"),
        ("3,99", "4,5", "Accueil", StatusCode::CONFLICT, "Modifié entre-temps"),
        ("3,4", "4", "Accueil", StatusCode::BAD_REQUEST, ""),
        ("1,2", "2,3 8", "Accueil", refused, "pas sa place"),
        ("3,8", "4,9", "Accueil", refused, "par plusieurs"),
        ("9", "", "Accueil", refused, "Tout se finit"),
    ] {
        let (got, said) = bench.shape(1, blocks, &into(was, name)).await?;
        assert!(got == status && said.contains(why), "{blocks} {name} : {got} {said}");
    }
    assert_eq!(bench.gestures().await?, 0);
    let (status, html) = bench.shape(2, "3,4", &into("4,5", " Quel souci ")).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let made = bench.kept().await?;
    let sub = made.pointer("/flows/1").ok_or("sous-parcours")?;
    assert_eq!((sub.get("name"), sub.get("exits")), (Some(&json!("Quel souci")), Some(&json!(["Voir", "Suite"]))));
    assert_eq!(sub.pointer("/blocks/1"), first.pointer("/flows/0/blocks/2"), "le même bloc, sous son numéro");
    assert_eq!(bench.at("1/received").await?, json!(13));
    assert_eq!(bench.at("7").await?, json!({"id": 13, "type": "go_to", "flow": 2, "exits": [5, null]}));
    assert!(html.contains(r#"data-ouvre="13""#), "l'appel s'ouvre");
    // Appelé aussi d'ailleurs : le même sous-parcours.
    let call = [("gesture", "add"), ("exit", "0"), ("was", "9"), ("kind", "call"), ("address", "2")];
    let (status, html) = bench.shape(3, "8", &call).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(bench.at("8").await?, json!({"id": 14, "type": "go_to", "flow": 2, "exits": [9, null]}));
    let (status, said) = bench.shape(4, "8,14", &into("14,9", "Encore")).await?;
    assert!(status == refused && said.contains("appelle déjà"), "{status} {said}");
    // Dans un sous-parcours, rien à en faire.
    assert!(!bench.get("/bot?flow=2").await?.1.contains(form));
    // Annulés tous les deux : le bot d'avant, d'un coup chacun.
    for (n, was) in [(5, "2"), (6, "1")] {
        let (status, html) = bench.shape(n, "", &[("gesture", "undo"), ("was", was)]).await?;
        assert_eq!(status, StatusCode::OK, "{html}");
        if n == 5 {
            assert_eq!(bench.kept().await?, made);
        }
    }
    assert_eq!(bench.kept().await?.pointer("/flows"), first.pointer("/flows"));
    Ok(())
}

/// Une sortie porte le début de ce que dit le bloc où elle menait, sinon sa sorte ; numérotée si le nom est pris.
#[tokio::test]
async fn ac_p5_t7_sub_flow_exits_are_named() -> R {
    let bench = Bench::new("admin").await?;
    let long = "Voici comment retrouver votre compte sur le site en trois gestes.";
    let text = |id: u32, said: &str| json!({"id": id, "type": "message", "text": {"fr": said}, "next": 20});
    let ways: Vec<Value> = (3..12).map(|n| json!({"label": {"fr": "Choix"}, "next": n})).collect();
    let mut blocks = vec![
        json!({"id": 1, "type": "start", "next": 2}),
        json!({"id": 2, "type": "buttons", "text": {"fr": "Quel souci ?"}, "buttons": ways}),
        text(3, long),
        text(4, long),
        text(5, "Bonjour.\nEncore."),
        text(6, "bonjour. Encore."),
        json!({"id": 7, "type": "message", "text": {}, "next": 20}),
        json!({"id": 8, "type": "message", "text": {}, "next": 20}),
        json!({"id": 9, "type": "team"}),
        json!({"id": 10, "type": "team"}),
        json!({"id": 11, "type": "video", "text": {"fr": "Film"}, "url": "https://www.youtube.com/watch?v=dQw4w9_Wg-Q", "next": 20}),
        json!({"id": 20, "type": "team"}),
    ];
    let write = async |blocks: &[Value]| -> R {
        let plan = json!({"format": 3, "responses": [], "flows": [{"id": 1, "name": "Accueil", "kind": "default", "blocks": blocks}]});
        let sql = "UPDATE bot_draft SET plan = $1, next_id = 30, next_flow = 2";
        sqlx::query(sql).bind(plan.to_string()).execute(&bench.pool).await?;
        Ok(())
    };
    write(&blocks).await?;
    let into = |was| [("gesture", "into"), ("was", was), ("value", "Souci")];
    let (status, html) = bench.shape(1, "2", &into("3 4 5 6 7 8 9 10 11")).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let cut = "Voici comment retrouver votre compte sur…";
    let names = json!([
        cut,
        format!("{cut} 2"),
        "Bonjour. Encore.",
        "bonjour. Encore. 2",
        "Message",
        "Message 2",
        "Écrire à l’équipe",
        "Écrire à l’équipe 2",
        "Film"
    ]);
    assert_eq!(bench.kept().await?.pointer("/flows/1/exits"), Some(&names));
    // Une dixième suite : trop pour un sous-parcours, et la page le dit.
    if let Some(block) = blocks.get_mut(2) {
        *block = json!({"id": 3, "type": "buttons", "text": {"fr": "Et ?"}, "buttons": [{"label": {}, "next": 20}, {"label": {}, "next": null}]});
    }
    write(&blocks).await?;
    let (status, said) = bench.shape(2, "2,3", &into("3 4 5 6 7 8 9 10 11,20")).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && said.contains("trop d’endroits"), "{status} {said}");
    Ok(())
}

/// Une sortie qui menait à une réponse enregistrée porte son titre ; un nom déjà pris est refusé.
#[tokio::test]
async fn ac_p5_t18_exit_named_by_the_answer() -> R {
    let bench = Bench::new("admin").await?;
    let answer = "0190a8f0-0000-7000-8000-000000000001";
    let sql = "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
        SELECT $1::uuid, 'Retrouver son accès', 'public', min(id::text)::uuid, now(), now() FROM agents";
    sqlx::query(sql).bind(answer).execute(&bench.pool).await?;
    let ways = json!([{"label": {"fr": "Accès"}, "next": 4}, {"label": {"fr": "Autre"}, "next": 5}]);
    let plan = json!({"format": 3, "responses": [], "flows": [
        {"id": 1, "name": "Accueil", "kind": "default", "blocks": [
            {"id": 1, "type": "start", "next": 2},
            {"id": 2, "type": "message", "text": {"fr": "Bonjour"}, "next": 3},
            {"id": 3, "type": "buttons", "text": {"fr": "Quel souci ?"}, "buttons": ways},
            {"id": 4, "type": "answer", "response": answer},
            {"id": 5, "type": "team"}]},
        {"id": 2, "name": "Souci", "kind": "sub", "exits": ["Fini"], "blocks": [
            {"id": 6, "type": "start", "next": 7}, {"id": 7, "type": "sub_end", "exit": 0}]}]});
    let sql = "UPDATE bot_draft SET plan = $1, next_id = 30, next_flow = 3";
    sqlx::query(sql).bind(plan.to_string()).execute(&bench.pool).await?;
    let into = |name| [("gesture", "into"), ("was", "4 5"), ("value", name)];
    let (status, said) = bench.shape(1, "3", &into("souci")).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && said.contains("porte déjà ce nom"), "{status} {said}");
    let (status, html) = bench.shape(2, "3", &into("Tri")).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let names = json!(["Retrouver son accès", "Écrire à l’équipe"]);
    assert_eq!(bench.kept().await?.pointer("/flows/2/exits"), Some(&names));
    Ok(())
}
