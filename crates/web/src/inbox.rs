//! Liste de l'inbox (P1-T8a, SPEC F-INBOX-1), en lecture seule pour tout rôle connecté. Toute l'équipe voit toutes
//! les demandes (SPEC §9). Textes reçus sans contrôle bidirectionnel, chacun dans
//! un `<bdi>`, échappés par askama ; l'adresse du contact est toujours à côté de son nom affiché.

use askama::Template;
use axum::extract::State;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::conversation::Priority;
use domain::inbox::{AssigneeFilter, InboxView, RelativeTime, neutralize_bidi, relative_time};
use domain::tag::TagSlug;
use domain::{ConversationNumber, ConversationPrefix};
use store::conversation::RepoError;
use store::inbox::{self, InboxRow, ListFilter};
use store::tags::{CatalogueTag, TagState};

use crate::conversation_page::{priority_key, tag_label};
use crate::session::signed_in;
use crate::{AppState, assets, i18n, render, with_csrf};

pub(crate) struct Row {
    pub(crate) number: String,
    pub(crate) subject: String,
    pub(crate) contact: String,
    /// Premier caractère du nom du contact, sinon de son adresse.
    pub(crate) initial: String,
    /// Texte de l'heure relative : le nombre éventuel, puis la clé de traduction de l'unité, ou la date `AAAA-MM-JJ`.
    pub(crate) when_count: Option<u32>,
    pub(crate) when_key: Option<&'static str>,
    pub(crate) when_date: String,
    /// Date et heure UTC complètes (infobulle), puis ISO 8601 pour l'attribut `datetime`.
    pub(crate) updated: String,
    pub(crate) datetime: Option<String>,
    /// Marques d'exception seulement : (variante de style, clé de traduction).
    pub(crate) marks: Vec<(&'static str, &'static str)>,
    pub(crate) preview: Option<String>,
    pub(crate) awaiting_reply: bool,
    /// Conversation ouverte à côté de la liste (page d'une conversation).
    pub(crate) current: bool,
}

/// `AAAA-MM-JJ HH:MI` (UTC, tel que la base le fournit) en `AAAA-MM-JJTHH:MIZ` ; `None` pour toute autre forme.
pub(crate) fn iso_minute(text: &str) -> Option<String> {
    let (date, time) = text.split_once(' ')?;
    let digits = |s: &str, sep: char| s.chars().all(|c| c.is_ascii_digit() || c == sep);
    (date.len() == 10 && time.len() == 5 && digits(date, '-') && digits(time, ':')).then(|| format!("{date}T{time}Z"))
}

/// Aperçu affiché : sans contrôle bidirectionnel, blancs réduits à une espace ; `None` s'il ne reste rien.
fn preview_text(text: &str) -> Option<String> {
    let line = neutralize_bidi(text).split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

impl Row {
    /// `None` : numéro ou statut incohérent en base.
    fn of(row: InboxRow, prefix: &ConversationPrefix, now: i64) -> Option<Self> {
        let number = ConversationNumber::new(u64::try_from(row.number).ok()?).ok()?;
        let status = status_key(&row.status)?;
        let priority = match priority_key(&row.priority)? {
            "priority-high" => Some(("priority", "mark-priority-high")),
            "priority-urgent" => Some(("priority", "mark-priority-urgent")),
            _ => None,
        };
        let marks = [
            priority,
            (row.status != "open").then_some(("status", status)),
            (row.suspicious || row.sender_mismatch).then_some(("warn", "mark-unverified-sender")),
            row.from_junk.then_some(("warn", "mark-from-junk")),
        ];
        let name = neutralize_bidi(row.contact_name.as_deref().unwrap_or_default());
        let contact = if name.trim().is_empty() {
            neutralize_bidi(row.contact_email.as_deref().unwrap_or_default())
        } else {
            name
        };
        let (when_count, when_key) = match relative_time(row.updated_us, now) {
            RelativeTime::Now => (None, Some("time-now")),
            RelativeTime::Minutes(n) => (Some(n), Some("time-minutes")),
            RelativeTime::Hours(n) => (Some(n), Some("time-hours")),
            RelativeTime::Yesterday => (None, Some("time-yesterday")),
            RelativeTime::Date => (None, None),
        };
        Some(Self {
            number: number.to_text(prefix),
            subject: neutralize_bidi(&row.subject),
            initial: contact
                .trim()
                .chars()
                .next()
                .map(|c| c.to_uppercase().collect())
                .unwrap_or_else(|| "?".to_owned()),
            contact,
            when_count,
            when_key,
            when_date: row.updated.get(..10).unwrap_or_default().to_owned(),
            datetime: iso_minute(&row.updated),
            updated: row.updated,
            marks: marks.into_iter().flatten().collect(),
            preview: row.preview.as_deref().and_then(preview_text),
            awaiting_reply: row.awaiting_reply,
            current: false,
        })
    }
}

/// Clé de traduction d'un statut lu en base ; `None` pour une valeur inconnue (incohérence, jamais masquée).
pub(crate) fn status_key(status: &str) -> Option<&'static str> {
    match status {
        "open" => Some("status-open"),
        "pending" => Some("status-pending"),
        "snoozed" => Some("status-snoozed"),
        "resolved" => Some("status-resolved"),
        "closed" => Some("status-closed"),
        "spam" => Some("status-spam"),
        _ => None,
    }
}

/// Un lien de la zone des vues : nom dans l'URL, clé de traduction, compteur (aucun pour *Résolues* et *Spam*).
type NavView = (&'static str, String, Option<String>);

/// Commande de la palette (Ctrl K). Elle ne crée aucune action : `target` désigne un élément déjà présent dans la page
/// (`run` : « click » ou « focus »), et la commande n'existe que si cet élément est affiché pour ce rôle et ce statut.
pub(crate) struct PaletteAction {
    pub(crate) id: &'static str,
    /// Clé de traduction du libellé.
    pub(crate) label: &'static str,
    pub(crate) run: &'static str,
    /// Sélecteur de l'élément, toujours un `#identifiant`.
    pub(crate) target: &'static str,
    /// Touche directe rappelée à la fin de la ligne.
    pub(crate) key: Option<&'static str>,
}

/// Filtres de la liste lus dans l'adresse (F-INBOX-2), déjà convertis en types du domaine.
#[derive(Default)]
pub(crate) struct Filters {
    pub(crate) tag: Option<TagSlug>,
    pub(crate) priority: Option<Priority>,
    pub(crate) assignee: Option<AssigneeFilter>,
}

/// Valeur d'un filtre de l'adresse : vide, pas de filtre (le formulaire envoie `priority=` pour « Toutes ») ; sinon une
/// des écritures exactes. `None` : valeur inconnue, à refuser plutôt qu'à ignorer.
fn filter_value<T>(value: &str, parse: fn(&str) -> Option<T>) -> Option<Option<T>> {
    if value.is_empty() { Some(None) } else { parse(value).map(Some) }
}

/// Un choix d'un filtre : (valeur dans l'adresse, clé de traduction, choisi).
type FilterOption = (&'static str, &'static str, bool);

/// Zones communes à l'inbox et à la page d'une conversation : la zone des vues et la liste de la vue.
pub(crate) struct Screen {
    pub(crate) view: &'static str,
    /// Clé de traduction de la vue, titre de la liste.
    pub(crate) title: String,
    /// Premier groupe (Ma boîte, Non assignées, Toutes ouvertes), puis second groupe titré « Vues » ; seules les vues visibles.
    pub(crate) primary: Vec<NavView>,
    pub(crate) secondary: Vec<NavView>,
    pub(crate) agent: String,
    pub(crate) agent_initial: String,
    pub(crate) rows: Vec<Row>,
    pub(crate) next: Option<String>,
    /// Commandes de la palette autres que les vues : seulement sur la page d'une conversation.
    pub(crate) actions: Vec<PaletteAction>,
    /// Étiquette qui filtre la liste (identifiant court, `slug`, déjà validé), reprise dans l'adresse de la page suivante.
    pub(crate) tag: Option<String>,
    /// Catalogue lu pour le choix du filtre (la liste de l'inbox seulement) ; les libellés sont choisis à l'affichage.
    pub(crate) tag_catalogue: Option<Vec<CatalogueTag>>,
    /// Choix du filtre par étiquette : (slug, libellé, choisi). Vide : ce champ n'est pas affiché.
    pub(crate) tag_options: Vec<(String, String, bool)>,
    /// Filtres par priorité et par agent en cours (valeurs canoniques), repris dans l'adresse de la page suivante.
    pub(crate) priority: Option<&'static str>,
    pub(crate) assignee: Option<&'static str>,
    /// Un filtre au moins agit sur la liste : le panneau des filtres s'affiche déplié, avec le lien pour tout retirer.
    pub(crate) filtered: bool,
    /// Choix de ces deux filtres. Vides à côté d'une conversation : pas de barre de filtres.
    pub(crate) priority_options: Vec<FilterOption>,
    pub(crate) assignee_options: Vec<FilterOption>,
    /// Liens d'administration (adresse, clé de traduction) : vide pour qui n'est pas admin. La page liée refait le contrôle.
    pub(crate) admin_links: Vec<(&'static str, &'static str)>,
}

#[derive(Template)]
#[template(path = "inbox.html")]
struct InboxPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    screen: Screen,
    /// Raccourcis de la page, pour l'aide : (touche, clé de traduction).
    shortcuts: Vec<(&'static str, &'static str)>,
}

/// Charge la zone des vues et la liste de `view`, avec les mêmes règles de lecture pour l'inbox et pour la page d'une
/// conversation. `current` : numéro de la conversation ouverte à côté de la liste. L'erreur est déjà journalisée.
pub(crate) async fn load_screen(
    state: &AppState,
    principal: &domain::authz::Principal,
    view: InboxView,
    after: Option<ConversationNumber>,
    filters: &Filters,
    current: Option<&str>,
) -> Result<Screen, StatusCode> {
    let prefix = &state.settings.conversation_prefix;
    let loaded = async {
        let mut conn = state.pool.acquire().await?;
        let tag_id = match &filters.tag {
            Some(slug) => match store::tags::id_of(&mut conn, slug).await.map_err(|_| RepoError::Corrupt)? {
                Some(id) => Some(id),
                None => return Ok(None),
            },
            None => None,
        };
        let filter = ListFilter { tag: tag_id, priority: filters.priority, assignee: filters.assignee };
        let page = inbox::list(&mut conn, view, principal.agent(), after, filter).await?;
        let counts = inbox::counts(&mut conn, principal.agent()).await?;
        let agent = store::agents::display_name(&mut conn, principal.agent()).await?;
        // Le choix du filtre n'est offert que sur la liste de l'inbox, pas à côté d'une conversation.
        let catalogue = if current.is_none() {
            Some(store::tags::list(&mut conn).await.map_err(|_| RepoError::Corrupt)?)
        } else {
            None
        };
        Ok::<_, RepoError>(Some((page, counts, agent, catalogue)))
    };
    let Some((page, counts, agent, catalogue)) = loaded.await.map_err(|error| {
        tracing::error!(%error, "inbox illisible");
        StatusCode::INTERNAL_SERVER_ERROR
    })?
    else {
        return Err(StatusCode::NOT_FOUND);
    };
    let next = page.next.and_then(|n| ConversationNumber::new(u64::try_from(n).ok()?).ok()).map(|n| n.to_text(prefix));
    let now = state.clock.now().as_unix_micros();
    let rows = page.rows.into_iter().map(|row| Row::of(row, prefix, now)).collect::<Option<Vec<_>>>();
    let Some(mut rows) = rows else {
        tracing::error!("inbox : conversation incohérente en base");
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    };
    for row in &mut rows {
        row.current = current == Some(row.number.as_str());
    }
    let count = |v: &InboxView| match v {
        InboxView::Unassigned => Some(counts.unassigned),
        InboxView::Mine => Some(counts.mine),
        InboxView::Pending => Some(counts.pending),
        InboxView::Open => Some(counts.open),
        InboxView::Resolved | InboxView::Spam => None,
    };
    let group = |views: &[InboxView]| views.iter().map(|v| nav_view(*v, count(v))).collect::<Vec<_>>();
    let primary = group(&[InboxView::Mine, InboxView::Unassigned, InboxView::Open]);
    let secondary = group(&[InboxView::Pending, InboxView::Resolved, InboxView::Spam]);
    let agent = neutralize_bidi(&agent.unwrap_or_default());
    // Du plus pressant au moins pressant, comme le tri de la liste.
    let priorities = [Priority::Urgent, Priority::High, Priority::Normal, Priority::Low];
    let priority_keys = ["priority-urgent", "priority-high", "priority-normal", "priority-low"];
    let assignee_keys = ["filter-assignee-me", "details-unassigned"];
    let (priority_options, assignee_options) = if current.is_none() {
        (
            priorities
                .iter()
                .zip(priority_keys)
                .map(|(p, key)| (p.as_str(), key, filters.priority == Some(*p)))
                .collect(),
            AssigneeFilter::ALL
                .iter()
                .zip(assignee_keys)
                .map(|(a, key)| (a.as_str(), key, filters.assignee == Some(*a)))
                .collect(),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let agent_initial = agent.trim().chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    Ok(Screen {
        view: view.as_str(),
        title: format!("view-{}", view.as_str()),
        primary,
        secondary,
        agent,
        agent_initial,
        rows,
        next,
        actions: Vec::new(),
        tag: filters.tag.as_ref().map(|slug| slug.as_str().to_owned()),
        filtered: filters.tag.is_some() || filters.priority.is_some() || filters.assignee.is_some(),
        priority: filters.priority.map(Priority::as_str),
        assignee: filters.assignee.map(AssigneeFilter::as_str),
        priority_options,
        assignee_options,
        tag_catalogue: catalogue,
        tag_options: Vec::new(),
        admin_links: match domain::authz::can_admin(principal) {
            Ok(_) => vec![("/admin/tags", "admin-tags-title"), ("/admin/emails", "admin-emails-title")],
            Err(_) => Vec::new(),
        },
    })
}

fn nav_view(view: InboxView, count: Option<i64>) -> NavView {
    (view.as_str(), format!("view-{}", view.as_str()), count.map(domain::inbox::count_label))
}

/// Adresse où renvoyer après une action sur la conversation `number` (déjà au format `WS-12`) : la même page, avec la
/// vue de la liste que l'agent regardait (`HX-Current-URL`, envoyé par htmx) si elle est connue.
/// La valeur reçue n'est jamais recopiée : seule la forme canonique de l'énumération (`as_str`) entre dans l'adresse.
pub(crate) fn conversation_location(headers: &HeaderMap, number: &str) -> Option<HeaderValue> {
    let current =
        headers.get("HX-Current-URL").and_then(|value| value.to_str().ok()).and_then(|text| url::Url::parse(text).ok());
    let view = current
        .iter()
        .flat_map(|url| url.query_pairs())
        .find(|(key, _)| key == "view")
        .and_then(|(_, value)| InboxView::parse(&value));
    match view {
        Some(view) => HeaderValue::from_str(&format!("/c/{number}?view={}", view.as_str())).ok(),
        None => HeaderValue::from_str(&format!("/c/{number}")).ok(),
    }
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (mut view, mut after, mut tag) = (Some(InboxView::Unassigned), None, Some(None));
    let (mut priority, mut assignee) = (Some(None), Some(None));
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "view" => view = InboxView::parse(&value),
            "after" => after = Some(ConversationNumber::parse(&value, prefix).ok()),
            // Vide : pas de filtre (le formulaire envoie `tag=` quand « Toutes les étiquettes » est choisi).
            "tag" => tag = if value.is_empty() { Some(None) } else { TagSlug::parse(&value).ok().map(Some) },
            "priority" => priority = priority.and(filter_value(&value, Priority::parse)),
            "assignee" => assignee = assignee.and(filter_value(&value, AssigneeFilter::parse)),
            _ => {}
        }
    }
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "inbox : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let (Some(view), Some(after), Some(tag)) = (view, after.map_or(Some(None), |a| a.map(Some)), tag) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Un filtre illisible est refusé : l'ignorer montrerait une liste non filtrée que l'agent croirait filtrée.
    let (Some(priority), Some(assignee)) = (priority, assignee) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let screen = match load_screen(&state, &principal, view, after, &Filters { tag, priority, assignee }, None).await {
        Ok(screen) => screen,
        Err(code) => return code.into_response(),
    };
    let shortcuts = vec![
        ("j", "shortcut-next"),
        ("k", "shortcut-previous"),
        ("Ctrl K", "shortcut-palette"),
        ("?", "shortcut-help"),
    ];
    with_csrf(&state, &headers, |tr, csrf_token| {
        let mut screen = screen;
        // Les étiquettes actives, plus celle du filtre en cours même archivée (ses demandes restent à retrouver).
        let catalogue = screen.tag_catalogue.take().unwrap_or_default();
        screen.tag_options = catalogue
            .iter()
            .filter(|t| t.state == TagState::Active || screen.tag.as_deref() == Some(t.slug.as_str()))
            .map(|t| {
                (t.slug.as_str().to_owned(), tag_label(t, tr.lang()), screen.tag.as_deref() == Some(t.slug.as_str()))
            })
            .collect();
        render(&InboxPage { tr, csrf_token, screen, shortcuts })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(url: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(url) {
            headers.insert("HX-Current-URL", value);
        }
        headers
    }

    fn location(url: &str) -> Option<String> {
        conversation_location(&from(url), "WS-7").and_then(|v| v.to_str().ok().map(str::to_owned))
    }

    /// Une vue connue est gardée ; une vue inconnue (dont l'ancienne vue « sensibles », retirée) ne l'est pas.
    #[test]
    fn ac_p1_t8d_action_unknown_view_is_dropped() {
        let base = "https://support.example.org/c/WS-7";
        assert_eq!(location(&format!("{base}?view=pending")).as_deref(), Some("/c/WS-7?view=pending"));
        assert_eq!(location(&format!("{base}?view=sensitive")).as_deref(), Some("/c/WS-7"));
    }
}
