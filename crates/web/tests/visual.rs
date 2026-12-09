//! P1-T8d (partie 1) : socle visuel de l'interface, sur une vraie base. Titres, lien d'évitement, dates et adresses en
//! lecture de gauche à droite, badges séparés, aperçu, priorité et « réponse attendue » de l'inbox.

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
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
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

/// Une conversation du contact « Nadia » (adresse en example.net) ; renvoie son numéro.
async fn conversation(pool: &PgPool, subject: &str, priority: &str, sensitive: bool) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia' || gen_random_uuid() || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, priority, sensitive)
         SELECT id, 'email', $1, 'open', now(), $2::conv_priority, $3 FROM c RETURNING number",
    )
    .bind(subject)
    .bind(priority)
    .bind(sensitive)
    .fetch_one(pool)
    .await?;
    Ok(number)
}

/// Un message de type `kind` (`inbound`, `public_reply` ou `internal_note`) dans la conversation `number`.
async fn message(pool: &PgPool, number: i64, kind: &str, body: &str, new_text: Option<&str>) -> R<()> {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, body_new_text, delivery)
         SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
                CASE WHEN $2 <> 'inbound' THEN (SELECT id FROM agents LIMIT 1) END, $3, $4,
                CASE WHEN $2 = 'public_reply' THEN 'sent' ELSE 'none' END::message_delivery
         FROM conversations c WHERE c.number = $1",
    )
    .bind(number)
    .bind(kind)
    .bind(body)
    .bind(new_text)
    .execute(pool)
    .await?;
    Ok(())
}

/// Marques et avertissements d'un email reçu, sur le dernier message reçu de la conversation.
async fn flag_last(pool: &PgPool, number: i64) -> R<()> {
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion,
                                 sender_mismatch, category, from_junk)
         SELECT m.id, sha256(convert_to(m.id::text, 'UTF8')), sha256(convert_to(m.id::text || 'r', 'UTF8')),
                'intrus@example.com', '{}', '{dmarc_not_pass,display_name_impersonation}', true, 'human', true
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.number = $1 AND m.kind = 'inbound' ORDER BY m.created_at DESC, m.id DESC LIMIT 1",
    )
    .bind(number)
    .execute(pool)
    .await?;
    Ok(())
}

fn title(html: &str) -> Option<&str> {
    html.split("<title>").nth(1)?.split("</title>").next()
}

/// Le fragment `<li class="conversation">` qui contient `subject`.
fn row<'a>(html: &'a str, subject: &str) -> Result<&'a str, String> {
    html.split("<li class=\"conversation\"")
        .skip(1)
        .find(|fragment| fragment.contains(subject))
        .ok_or_else(|| format!("ligne introuvable pour {subject} : {html}"))
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_every_page_has_own_title(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "normal", false).await?;
    let s = conversation(&pool, "sujet-confidentiel", "normal", true).await?;
    let (_, inbox) = get(&app, "/inbox?view=open", &cookie).await?;
    let (_, conversation) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    let (_, login) = get(&app, "/login", "").await?;
    let titles = [title(&inbox), title(&conversation), title(&login)];
    for t in titles {
        assert!(t.is_some_and(|t| t.contains("Waqf Support")), "{t:?}");
    }
    assert_ne!(titles[0], titles[1]);
    assert_ne!(titles[0], titles[2]);
    assert_ne!(titles[1], titles[2]);
    assert!(titles[1].is_some_and(|t| t.contains("WS-") && t.contains("Horaires")), "{:?}", titles[1]);
    // Conversation sensible : le numéro seul, pour que le sujet ne parte pas dans l'historique du navigateur.
    let (_, admin) = signed_in(&pool, "admin@example.org", "admin").await?;
    let (status, sensitive) = get(&app, &format!("/c/WS-{s}"), &admin).await?;
    assert_eq!(status, StatusCode::OK);
    let shown = title(&sensitive);
    assert!(shown.is_some_and(|t| t.contains(&format!("WS-{s}")) && !t.contains("confidentiel")), "{shown:?}");
    assert!(sensitive.contains("sujet-confidentiel"), "le sujet reste dans la page elle-même");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_skip_link_targets_main(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "normal", false).await?;
    for (uri, lang) in [
        ("/inbox?view=open".to_owned(), "fr"),
        (format!("/c/WS-{n}"), "fr"),
        ("/login".to_owned(), "fr"),
        ("/".to_owned(), "fr"),
        ("/passkeys/new".to_owned(), "fr"),
        ("/invitation/inconnu".to_owned(), "fr"),
        ("/".to_owned(), "ar"),
    ] {
        let req = Request::get(&uri).header(header::COOKIE, &cookie).header(header::ACCEPT_LANGUAGE, lang);
        let res = app.clone().oneshot(req.body(Body::empty())?).await?;
        let html = String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 22).await?).into_owned();
        let body = html.split("<body>").nth(1).ok_or("pas de body")?;
        assert!(body.trim_start().starts_with("<a class=\"skip-link\" href=\"#main\">"), "{uri} : {body}");
        assert_eq!(html.matches("<main").count(), 1, "{uri} : un seul main");
        assert_eq!(html.matches("<main id=\"main\">").count(), 1, "{uri} : cible du lien d'évitement");
    }
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_dates_and_addresses_ltr(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "normal", false).await?;
    message(&pool, n, "inbound", "Salam", None).await?;
    flag_last(&pool, n).await?;
    for uri in ["/inbox?view=open".to_owned(), format!("/c/WS-{n}")] {
        let (_, html) = get(&app, &uri, &cookie).await?;
        let times = html.matches("<time").count();
        assert!(times >= 1, "{uri} : une date au moins");
        // Une date (message, ou liste au-delà d'un jour) est en `ltr` ; une durée relative (« 3 min ») n'a pas de `dir`.
        let dated = html.matches("<time dir=\"ltr\" datetime=\"20").count();
        let relative = html.matches("<time datetime=\"20").count();
        assert_eq!(dated + relative, times, "{uri} : {html}");
        assert!(if uri.starts_with("/inbox") { relative >= 1 } else { dated >= 1 }, "{uri} : {html}");
        let iso = html.split("datetime=\"").nth(1).and_then(|rest| rest.split('"').next()).ok_or("datetime")?;
        let valid = iso.len() == 17 && iso.ends_with('Z') && iso.as_bytes().get(10) == Some(&b'T');
        assert!(valid, "date ISO attendue : {iso}");
        // Toute adresse affichée est isolée et lue de gauche à droite (la liste n'en montre plus : le nom seul).
        assert!(!html.contains("<bdi>nadia"), "{uri}");
        assert!(uri.starts_with("/inbox") || html.contains("<bdi dir=\"ltr\">nadia"), "{uri} : {html}");
    }
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(html.contains("<bdi dir=\"ltr\">intrus@example.com</bdi>"), "{html}");
    assert!(!html.contains("<bdi>intrus@example.com"), "{html}");
    Ok(())
}

/// P1-T8e : la couleur ou l'icône n'est jamais le seul signal d'une ligne de la liste. Chaque marque porte une icône
/// décorative (cachée aux lecteurs d'écran) suivie de son texte ; « réponse attendue » reste écrit pour eux.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8e_row_states_have_text(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "admin").await?;
    let n = conversation(&pool, "Compte", "urgent", true).await?;
    message(&pool, n, "inbound", "un", None).await?;
    flag_last(&pool, n).await?;
    let (_, inbox) = get(&app, "/inbox?view=open", &cookie).await?;
    let line = row(&inbox, "Compte")?;
    let icon = |name: &str| {
        format!(r#"<svg class="icon" aria-hidden="true"><use href="/static/waqf-icons.svg#{name}"/></svg>"#)
    };
    for (class, name, text) in [
        ("mark mark-priority", "mark-priority", "Priorité urgente"),
        ("mark mark-warn", "mark-warn", "Expéditeur non vérifié"),
        ("mark mark-warn", "mark-warn", "Courrier indésirable"),
    ] {
        assert!(line.contains(&format!(r#"<span class="{class}">{}{text}</span>"#, icon(name))), "{text} : {line}");
    }
    assert!(
        line.contains(&format!(r#"<p class="conv-note">{}Sensible, aperçu masqué</p>"#, icon("view-sensitive"))),
        "{line}"
    );
    assert!(line.contains(r#"<span class="visually-hidden"> Réponse attendue</span>"#), "{line}");
    let item = line.split("</li>").next().unwrap_or_default();
    assert_eq!(item.matches("<svg").count(), 4, "{item}");
    assert_eq!(
        item.matches(r#"aria-hidden="true"><use"#).count(),
        4,
        "toute icône de la ligne est décorative : {item}"
    );
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_marks_are_separate_badges(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "admin").await?;
    let n = conversation(&pool, "Compte", "normal", true).await?;
    message(&pool, n, "inbound", "un", None).await?;
    flag_last(&pool, n).await?;
    let (_, inbox) = get(&app, "/inbox?view=open", &cookie).await?;
    let line = row(&inbox, "Compte")?;
    assert!(!line.contains("<strong>"), "plus de <strong> collés : {line}");
    // Sensible (mention, aperçu masqué), expéditeur non vérifié (une seule marque pour suspect + différent), indésirable.
    assert!(line.contains("</svg>Sensible, aperçu masqué</p>"), "{line}");
    assert_eq!(line.matches("<span class=\"mark mark-warn\">").count(), 2, "{line}");
    for text in ["Expéditeur non vérifié", "Courrier indésirable"] {
        assert!(line.contains(&format!("</svg>{text}</span>")), "{text} : {line}");
    }
    // Page de la conversation : tous les avertissements d'un message dans un seul encadré role="note" (une ligne chacun),
    // plus l'avertissement d'adresse de réponse non vérifiée.
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    let notes = page.matches("role=\"note\"").count();
    assert_eq!(notes, 2, "{page}");
    let group = page
        .split("<div class=\"warnings\" role=\"note\">")
        .nth(1)
        .and_then(|g| g.split("</div>").next())
        .ok_or("encadré")?;
    // Expéditeur différent, DMARC, imitation, indésirables : quatre lignes.
    assert_eq!(group.matches("<p>").count(), 4, "{group}");
    assert!(page.contains("<p class=\"badge badge-warn\" role=\"note\">"), "{page}");
    assert!(page.contains("<span class=\"badge badge-warn\">Sensible</span>"), "{page}");
    assert!(page.contains("class=\"message message-inbound\""), "{page}");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_inbox_shows_preview_priority_awaiting(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    // A : dernier message reçu, texte nouveau stocké, blancs et contrôles bidirectionnels, priorité haute.
    let a = conversation(&pool, "sujet-a", "high", false).await?;
    message(&pool, a, "inbound", "ancien\n> cité", Some("Salam,\n\n  l'écran\u{202E}   affiche   mal")).await?;
    // B : la dernière main est une réponse de l'agent ; priorité normale.
    let b = conversation(&pool, "sujet-b", "normal", false).await?;
    message(&pool, b, "inbound", "question", None).await?;
    message(&pool, b, "public_reply", "réponse-publique", None).await?;
    // C : une note interne arrive après le message reçu : ni aperçu, ni effet sur « réponse attendue ».
    let c = conversation(&pool, "sujet-c", "urgent", false).await?;
    message(&pool, c, "inbound", "texte-reçu-c", None).await?;
    message(&pool, c, "internal_note", "note-secrète-interne", None).await?;
    // D : un texte de 300 caractères est coupé à 140.
    let d = conversation(&pool, "sujet-d", "normal", false).await?;
    message(&pool, d, "inbound", &"x".repeat(300), None).await?;
    let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
    let (la, lb, lc, ld) =
        (row(&html, "sujet-a")?, row(&html, "sujet-b")?, row(&html, "sujet-c")?, row(&html, "sujet-d")?);
    assert!(
        la.contains("<bdi>Salam, l&#39;écran affiche mal</bdi>")
            || la.contains("<bdi>Salam, l'écran affiche mal</bdi>"),
        "{la}"
    );
    assert!(!la.contains("ancien") && !la.contains('\u{202E}'), "{la}");
    assert!(lb.contains("réponse-publique"), "{lb}");
    assert!(lc.contains("texte-reçu-c") && !html.contains("note-secrète-interne"), "{lc}");
    assert!(ld.contains(&"x".repeat(140)) && !ld.contains(&"x".repeat(141)), "{ld}");
    // Priorité : une marque seulement si elle est haute ou urgente.
    assert!(la.contains("</svg>Priorité haute</span>"), "{la}");
    assert!(lc.contains("</svg>Priorité urgente</span>"), "{lc}");
    assert!(!lb.contains("Priorité") && !ld.contains("Priorité"));
    // Réponse attendue : ouverte et dernier message du contact.
    let awaiting = "is-awaiting";
    assert!(la.contains(awaiting) && lc.contains(awaiting) && ld.contains(awaiting));
    assert!(!lb.contains("is-awaiting"), "{lb}");
    // Une conversation sans message n'a ni aperçu ni attente ; un texte nouveau vide (réponse faite de la seule
    // citation) laisse la place au corps.
    let e = conversation(&pool, "sujet-e", "normal", false).await?;
    let f = conversation(&pool, "sujet-f", "normal", false).await?;
    message(&pool, f, "inbound", "corps-seulement-cité", Some("")).await?;
    let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(row(&html, "sujet-f")?.contains("corps-seulement-cité"), "aperçu vide malgré un corps");
    // Une réponse annulée ou en échec n'a jamais atteint le contact : elle ne sert pas d'aperçu et la réponse reste
    // attendue (relecture de la PR : la liste ne doit pas dire « répondu » à tort).
    for (subject, delivery) in [("sujet-g", "cancelled"), ("sujet-h", "failed")] {
        let n = conversation(&pool, subject, "normal", false).await?;
        message(&pool, n, "inbound", &format!("question-{delivery}"), Some(" \n ")).await?;
        message(&pool, n, "public_reply", &format!("jamais-partie-{delivery}"), None).await?;
        sqlx::query("UPDATE messages SET delivery = $1::message_delivery WHERE body_text = $2")
            .bind(delivery)
            .bind(format!("jamais-partie-{delivery}"))
            .execute(&pool)
            .await?;
        let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
        let line = row(&html, subject)?;
        assert!(line.contains(&format!("question-{delivery}")) && line.contains(awaiting), "{delivery} : {line}");
        assert!(!html.contains("jamais-partie"), "{delivery} : texte jamais envoyé dans la liste");
    }
    let le = row(&html, "sujet-e")?;
    assert!(!le.contains("is-awaiting") && !le.contains("class=\"preview\""), "{le} ({e})");
    // Une conversation en attente du contact n'attend plus de réponse de notre part, même s'il a écrit en dernier.
    sqlx::query("UPDATE conversations SET status = 'pending' WHERE number = $1").bind(a).execute(&pool).await?;
    let (_, html) = get(&app, "/inbox?view=pending", &cookie).await?;
    assert!(!row(&html, "sujet-a")?.contains("is-awaiting"));
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_no_preview_for_sensitive(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, admin) = signed_in(&pool, "admin@example.org", "admin").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool, "sujet-sensible", "normal", true).await?;
    message(&pool, n, "inbound", "contenu-confidentiel-123", Some("contenu-confidentiel-123")).await?;
    let (status, html) = get(&app, "/inbox?view=sensitive", &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("sujet-sensible"), "l'admin voit la conversation dans la liste");
    assert!(!html.contains("contenu-confidentiel"), "aucun aperçu : la liste contournerait l'audit : {html}");
    assert!(!row(&html, "sujet-sensible")?.contains("class=\"preview\""));
    let (_, html) = get(&app, "/inbox?view=open", &admin).await?;
    assert!(html.contains("sujet-sensible") && !html.contains("contenu-confidentiel"));
    let (_, html) = get(&app, "/inbox?view=open", &viewer).await?;
    assert!(!html.contains("sujet-sensible") && !html.contains("contenu-confidentiel"));
    // Aucune lecture n'a été tracée par la liste : seule la page de la conversation audite.
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'conversation.sensitive_viewed'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(audited, 0);
    Ok(())
}
