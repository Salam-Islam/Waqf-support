//! Barre de parole (P1-T21d2, CIBLE §9) : `POST /parole` reçoit la phrase tapée par l'agent et rend ce que
//! `domain::parole` en a compris, en JSON. Rien n'est fait ici : la page désigne l'élément déjà présent (la commande de
//! la palette du même nom) et, pour un geste qui change la demande, attend « Valider ». Le jeton CSRF est vérifié par la
//! couche commune ; la phrase n'est ni gardée ni écrite dans un journal. Ouvrir une page n'est proposé qu'à qui la navigation
//! la propose ; la page refait son contrôle.

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use domain::authz::Principal;
use domain::parole::{Order, Page, interpret};
use serde_json::json;

use crate::admin_home::has_settings;
use crate::inbox::tool_links;
use crate::session::Signed;
use crate::{AppState, no_store};

/// `path`, suivi de `?q=` et des mots cherchés.
fn sought(path: &str, words: &str) -> String {
    let words: String = url::form_urlencoded::byte_serialize(words.as_bytes()).collect();
    format!("{path}?q={words}")
}

fn opens(principal: &Principal, page: Page) -> bool {
    match page {
        Page::Search | Page::Account => true,
        Page::Settings => has_settings(principal),
        page => tool_links(principal).iter().any(|(path, ..)| *path == page.path()),
    }
}

pub(crate) async fn understand(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    form: Bytes,
) -> Response {
    let mut fields = url::form_urlencoded::parse(&form).filter(|(key, _)| key == "texte");
    let (Some((_, text)), None) = (fields.next(), fields.next()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let go = |page: Page, href: String| {
        if opens(&principal, page) { json!({ "kind": "go", "href": href }) } else { json!({ "kind": "absent" }) }
    };
    let body = match interpret(&text) {
        Ok(Order::Go(view)) => json!({ "kind": "show", "target": format!("palette-view-{}", view.as_str()) }),
        Ok(Order::Do(gesture)) => json!({
            "kind": if gesture.changes_request() { "act" } else { "show" },
            "target": format!("palette-action-{}", gesture.palette_id()),
        }),
        Ok(Order::Prepare(words)) => json!({ "kind": "prepare", "words": words }),
        Ok(Order::Open(page)) => go(page, page.path().to_owned()),
        Ok(Order::Setting(words)) => go(Page::Settings, sought(Page::Settings.path(), &words)),
        Ok(Order::Find(words)) => go(Page::Search, sought(Page::Search.path(), &words)),
        // « AB-1010 » n'est pas une demande d'ici.
        Ok(Order::Show { prefix, number }) => {
            let ours = &state.settings.conversation_prefix;
            if prefix.is_some_and(|typed| !typed.eq_ignore_ascii_case(ours.as_str())) {
                json!({ "kind": "unknown" })
            } else {
                json!({ "kind": "go", "href": format!("/c/{}", number.to_text(ours)) })
            }
        }
        Ok(Order::Pass(name)) => json!({ "kind": "pass", "words": name }),
        Ok(Order::PassToTeam) => json!({ "kind": "pass", "words": "" }),
        Ok(Order::Refused) => json!({ "kind": "refused" }),
        Err(_) => json!({ "kind": "unknown" }),
    };
    no_store(Json(body).into_response())
}
