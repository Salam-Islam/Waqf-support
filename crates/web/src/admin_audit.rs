//! Page `/admin/audit` (P2-T24, SPEC F-ADMIN-2) : le journal d'audit en lecture seule, réservé au droit D18
//! (`store::audit_read` exige `CanReadAudit`) ; les autres reçoivent 404. Lu au rôle `app_ro`. Aucune empreinte d'IP ni de
//! chaîne : une empreinte de contenu (version du bot) est raccourcie. Action, cible et détails se lisent en mots
//! (`audit_words`) ; ce qui n'a pas de phrase est montré tel quel.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::AgentId;
use domain::authz::{can_export_audit, can_read_audit};
use domain::inbox::neutralize_bidi;
use store::audit_read::{self, AuditFilter, AuditRow};

use crate::audit_words::{self, Words};
use crate::inbox::{Nav, iso_minute};
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Familles du filtre : nom dans l'adresse (et la traduction `audit-family-…`), premiers segments des actions.
const FAMILIES: [(&str, &[&str]); 10] = [
    ("account", &["agent"]),
    ("team", &["team"]),
    ("requests", &["attachment", "conversation", "reply", "ack", "tracking"]),
    ("contacts", &["contact"]),
    ("settings", &["settings", "mailbox", "catalogue", "data", "audit"]),
    ("reports", &["reports"]),
    ("tags", &["tag"]),
    ("responses", &["response", "responses"]),
    ("help", &["article", "article_image", "help_center", "kb_collection", "bulletin"]),
    ("bot", &["bot"]),
];

/// Une ligne du tableau, prête pour l'affichage.
struct Line {
    datetime: Option<String>,
    at: String,
    actor: String,
    action: String,
    /// Phrase traduite, ou `None` : le code est montré tel quel.
    sentence: Option<String>,
    target: Words,
    target_name: String,
    details: Vec<(Words, Words)>,
}

#[derive(Template)]
#[template(path = "admin_audit.html")]
struct AuditPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// `false` : la base de lecture n'est pas configurée.
    served: bool,
    /// Le propriétaire peut l'exporter (D21).
    exports: bool,
    /// Choix des filtres : valeur, texte, choisi.
    actors: Vec<(String, String, bool)>,
    families: Vec<(&'static str, String, bool)>,
    lines: Vec<Line>,
    /// Adresses des plus récentes (hors première page) et des plus anciennes.
    newest: Option<String>,
    older: Option<String>,
}

struct Asked {
    before: Option<i64>,
    actor: Option<AgentId>,
    family: Option<(&'static str, &'static [&'static str])>,
}

impl Asked {
    /// `None` : adresse illisible. Un filtre vide (« Tous ») ne filtre pas.
    fn read(uri: &Uri) -> Option<Asked> {
        let mut asked = Asked { before: None, actor: None, family: None };
        for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()).take(3) {
            match &*key {
                "before" => asked.before = Some(value.parse().ok().filter(|n| *n > 0)?),
                "actor" if !value.is_empty() => asked.actor = Some(AgentId::parse(&value).ok()?),
                "family" if !value.is_empty() => {
                    asked.family = Some(FAMILIES.into_iter().find(|(name, _)| *name == value)?);
                }
                _ => {}
            }
        }
        Some(asked)
    }

    /// Adresse de la page avec ces filtres, à partir de `before`.
    fn address(&self, before: Option<i64>) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(actor) = self.actor {
            query.append_pair("actor", &actor.to_string());
        }
        if let Some((family, _)) = self.family {
            query.append_pair("family", family);
        }
        if let Some(before) = before {
            query.append_pair("before", &before.to_string());
        }
        let query = query.finish();
        if query.is_empty() { "/admin/audit".to_owned() } else { format!("/admin/audit?{query}") }
    }
}

fn line(tr: &i18n::Tr<'_>, row: AuditRow, names: &[(String, String)]) -> Line {
    let key = format!("audit-a-{}", row.action.replace('.', "-"));
    let sentence = Some(tr.msg(&key)).filter(|text| *text != key);
    let actor = match (row.actor_kind.as_str(), row.actor_name) {
        (_, Some(name)) => neutralize_bidi(&name),
        ("system", None) => tr.msg("audit-actor-system"),
        ("bot", None) => tr.msg("audit-actor-bot"),
        ("contact", None) => format!("{} {}", tr.msg("audit-actor-contact"), row.actor_id.unwrap_or_default()),
        (_, None) => row.actor_id.unwrap_or_default(),
    };
    let details = serde_json::from_str::<serde_json::Map<_, _>>(&row.details).unwrap_or_default();
    // Un changement se lit dans l'ordre : quoi, avant, après ; le reste garde l'ordre des clés.
    let mut details: Vec<_> = details.iter().map(|(key, value)| (key.as_str(), value)).collect();
    // La même des deux côtés, une valeur se dit une fois : « inchangée », ou son état si le reste a changé (une clé, une
    // adresse), que le journal ne montre jamais.
    let once = if details.iter().any(|(_, value)| *value == "changed") { "status" } else { "same" };
    let side = |name| details.iter().find(|(key, _)| *key == name).map(|(_, value)| *value);
    if side("from").is_some() && side("from") == side("to") {
        details.retain(|(key, _)| *key != "to");
        details.iter_mut().filter(|(key, _)| *key == "from").for_each(|(key, _)| *key = once);
    }
    details.sort_by_key(|(key, _)| {
        ["setting", "from", "same", "status", "to"].iter().position(|first| first == key).unwrap_or(5)
    });
    Line {
        datetime: iso_minute(&row.at),
        at: row.at,
        actor,
        action: row.action.clone(),
        sentence,
        target: audit_words::target(tr, &row.target.unwrap_or_default()),
        target_name: row.target_name.map(|name| neutralize_bidi(&name)).unwrap_or_default(),
        details: details.into_iter().map(|(k, v)| audit_words::detail(tr, &row.action, k, v, names)).collect(),
    }
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Ok(cap) = can_read_audit(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(asked) = Asked::read(&uri) else { return StatusCode::BAD_REQUEST.into_response() };
    let filter =
        AuditFilter { before: asked.before, actor: asked.actor, areas: asked.family.map_or(&[], |family| family.1) };
    let read = async {
        let Some(ro) = &state.reports else { return Ok(None) };
        let found = audit_read::page(ro, &cap, &filter).await?;
        Ok::<_, sqlx::Error>(Some((found, audit_read::actors(ro, &cap).await?)))
    };
    let (served, (rows, next), actors) = match read.await {
        Ok(Some((found, actors))) => (true, found, actors),
        Ok(None) => (false, (Vec::new(), None), Vec::new()),
        Err(error) => {
            store::tally::note_error(&error);
            tracing::error!(%error, "journal d'audit : lecture impossible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let chosen = asked.actor.map(|id| id.to_string());
    let names = actors.clone();
    let actors = actors
        .into_iter()
        .map(|(id, name)| {
            let selected = chosen.as_deref() == Some(id.as_str());
            (id, neutralize_bidi(&name), selected)
        })
        .collect();
    let newest = asked.before.map(|_| asked.address(None));
    let exports = served && can_export_audit(&principal).is_ok();
    let older = next.map(|before| asked.address(Some(before)));
    with_nav(&state, &headers, &principal, "/admin/audit", |tr, csrf_token, nav| {
        let families = FAMILIES
            .iter()
            .map(|(name, _)| {
                let selected = asked.family.is_some_and(|family| family.0 == *name);
                (*name, tr.msg(&format!("audit-family-{name}")), selected)
            })
            .collect();
        let lines = rows.into_iter().map(|row| line(&tr, row, &names)).collect();
        render(&AuditPage { nav, csrf_token, served, exports, actors, families, lines, newest, older, tr })
    })
    .await
}
