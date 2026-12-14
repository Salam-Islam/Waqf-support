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
#[derive(Default, Clone)]
pub(crate) struct Filters {
    pub(crate) tag: Option<TagSlug>,
    pub(crate) priority: Option<Priority>,
    pub(crate) assignee: Option<AssigneeFilter>,
}

/// Ce que l'adresse dit de chaque filtre : `Some(None)` sans filtre, `None` pour une valeur illisible.
pub(crate) struct FiltersRead {
    tag: Option<Option<TagSlug>>,
    priority: Option<Option<Priority>>,
    assignee: Option<Option<AssigneeFilter>>,
}

impl FiltersRead {
    pub(crate) fn of(query: &str) -> Self {
        let mut read = Self { tag: Some(None), priority: Some(None), assignee: Some(None) };
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                // Vide : pas de filtre (le formulaire envoie `tag=` quand « Toutes les étiquettes » est choisi).
                "tag" => read.tag = if value.is_empty() { Some(None) } else { TagSlug::parse(&value).ok().map(Some) },
                "priority" => read.priority = read.priority.and(filter_value(&value, Priority::parse)),
                "assignee" => read.assignee = read.assignee.and(filter_value(&value, AssigneeFilter::parse)),
                _ => {}
            }
        }
        read
    }
}

impl Filters {
    /// Lecture indulgente, pour la liste à côté d'une demande ouverte : un filtre illisible est abandonné, la demande
    /// reste lisible. Aucune pastille ne l'annonce, donc l'agent ne croit pas la liste filtrée.
    pub(crate) fn readable(query: &str) -> Self {
        let read = FiltersRead::of(query);
        Self { tag: read.tag.flatten(), priority: read.priority.flatten(), assignee: read.assignee.flatten() }
    }

    /// Suite d'une adresse, `&priority=…&assignee=…&tag=…` : seules des formes canoniques (énumérations, identifiant
    /// court d'étiquette déjà validé), jamais la valeur reçue.
    pub(crate) fn query(&self) -> String {
        let pairs = [
            ("priority", self.priority.map(Priority::as_str)),
            ("assignee", self.assignee.map(AssigneeFilter::as_str)),
            ("tag", self.tag.as_ref().map(TagSlug::as_str)),
        ];
        pairs.iter().filter_map(|(key, value)| value.map(|v| format!("&{key}={v}"))).collect()
    }
}

fn priority_label(priority: Priority) -> &'static str {
    match priority {
        Priority::Urgent => "priority-urgent",
        Priority::High => "priority-high",
        Priority::Normal => "priority-normal",
        Priority::Low => "priority-low",
    }
}

fn assignee_label(assignee: AssigneeFilter) -> &'static str {
    match assignee {
        AssigneeFilter::Me => "filter-assignee-me",
        AssigneeFilter::Unassigned => "details-unassigned",
    }
}

/// Pastille d'un filtre posé : la suivre retire ce filtre et garde les autres.
pub(crate) struct Chip {
    /// Clé de traduction du nom du filtre, puis sa valeur déjà dans la langue de l'agent.
    pub(crate) kind: &'static str,
    pub(crate) value: String,
    pub(crate) href: String,
    /// Nom accessible du lien : « Retirer le filtre », puis le texte visible.
    pub(crate) label: String,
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
    /// Filtres qui agissent sur la liste, et leur suite d'adresse (`Filters::query`) pour les liens de la liste.
    pub(crate) filters: Filters,
    pub(crate) filter_query: String,
    /// Page où mènent les pastilles : `/inbox`, ou la demande ouverte à côté de la liste.
    pub(crate) base: String,
    /// Une pastille par filtre posé, remplies par `localise`.
    pub(crate) chips: Vec<Chip>,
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
            Some(slug) => store::tags::id_of(&mut conn, slug).await.map_err(|_| RepoError::Corrupt)?,
            None => None,
        };
        // Étiquette inconnue : page introuvable pour la liste seule ; à côté d'une demande, le filtre est abandonné.
        if filters.tag.is_some() && tag_id.is_none() && current.is_none() {
            return Ok(None);
        }
        let filter = ListFilter { tag: tag_id, priority: filters.priority, assignee: filters.assignee };
        let page = inbox::list(&mut conn, view, principal.agent(), after, filter).await?;
        let counts = inbox::counts(&mut conn, principal.agent()).await?;
        let agent = store::agents::display_name(&mut conn, principal.agent()).await?;
        // Le choix du filtre n'est offert que sur la liste de l'inbox ; à côté d'une conversation, le catalogue ne sert
        // qu'à nommer l'étiquette de la pastille.
        let catalogue = if current.is_none() || tag_id.is_some() {
            Some(store::tags::list(&mut conn).await.map_err(|_| RepoError::Corrupt)?)
        } else {
            None
        };
        Ok::<_, RepoError>(Some((page, counts, agent, catalogue, tag_id.is_some())))
    };
    let Some((page, counts, agent, catalogue, tag_known)) = loaded.await.map_err(|error| {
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
    let filters = Filters { tag: filters.tag.clone().filter(|_| tag_known), ..filters.clone() };
    // Du plus pressant au moins pressant, comme le tri de la liste.
    let priorities = [Priority::Urgent, Priority::High, Priority::Normal, Priority::Low];
    let (priority_options, assignee_options) = if current.is_none() {
        (
            priorities.iter().map(|p| (p.as_str(), priority_label(*p), filters.priority == Some(*p))).collect(),
            AssigneeFilter::ALL
                .iter()
                .map(|a| (a.as_str(), assignee_label(*a), filters.assignee == Some(*a)))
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
        filter_query: filters.query(),
        base: current.map_or_else(|| "/inbox".to_owned(), |number| format!("/c/{number}")),
        chips: Vec::new(),
        filters,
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

impl Screen {
    /// Ce qui dépend de la langue de l'agent : les choix du filtre par étiquette et les pastilles des filtres posés.
    pub(crate) fn localise(&mut self, tr: &i18n::Tr<'_>) {
        let catalogue = self.tag_catalogue.take().unwrap_or_default();
        let chosen = self.tag.as_deref();
        if !self.priority_options.is_empty() {
            // Les étiquettes actives, plus celle du filtre en cours même archivée (ses demandes restent à retrouver).
            self.tag_options = catalogue
                .iter()
                .filter(|t| t.state == TagState::Active || chosen == Some(t.slug.as_str()))
                .map(|t| (t.slug.as_str().to_owned(), tag_label(t, tr.lang()), chosen == Some(t.slug.as_str())))
                .collect();
        }
        let all = &self.filters;
        let tag = catalogue.iter().find(|t| chosen == Some(t.slug.as_str())).map(|t| tag_label(t, tr.lang()));
        let chips = [
            (
                "triage-priority",
                all.priority.map(|p| tr.msg(priority_label(p))),
                Filters { priority: None, ..all.clone() },
            ),
            (
                "filter-assignee",
                all.assignee.map(|a| tr.msg(assignee_label(a))),
                Filters { assignee: None, ..all.clone() },
            ),
            ("filter-tag", tag, Filters { tag: None, ..all.clone() }),
        ];
        self.chips = chips
            .into_iter()
            .filter_map(|(kind, value, rest)| {
                let value = value?;
                let label = format!("{} {} {value}", tr.msg("filter-remove"), tr.msg(kind));
                Some(Chip { kind, value, href: format!("{}?view={}{}", self.base, self.view, rest.query()), label })
            })
            .collect();
    }
}

fn nav_view(view: InboxView, count: Option<i64>) -> NavView {
    (view.as_str(), format!("view-{}", view.as_str()), count.map(domain::inbox::count_label))
}

/// Adresse où renvoyer après une action sur la conversation `number` (déjà au format `WS-12`) : la même page, avec la
/// vue et les filtres de la liste que l'agent regardait (`HX-Current-URL`, envoyé par htmx) s'ils sont lisibles.
/// La valeur reçue n'est jamais recopiée : seules des formes canoniques (`as_str`) entrent dans l'adresse.
pub(crate) fn conversation_location(headers: &HeaderMap, number: &str) -> Option<HeaderValue> {
    let current =
        headers.get("HX-Current-URL").and_then(|value| value.to_str().ok()).and_then(|text| url::Url::parse(text).ok());
    let query = current.as_ref().and_then(url::Url::query).unwrap_or_default();
    let view = url::form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == "view")
        .and_then(|(_, value)| InboxView::parse(&value))
        .map(|view| format!("&view={}", view.as_str()));
    let kept = format!("{}{}", view.unwrap_or_default(), Filters::readable(query).query());
    // `kept` est vide, ou commence par « & » : le premier devient « ? ».
    let location = match kept.strip_prefix('&') {
        Some(rest) => format!("/c/{number}?{rest}"),
        None => format!("/c/{number}"),
    };
    HeaderValue::from_str(&location).ok()
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (mut view, mut after) = (Some(InboxView::Unassigned), None);
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "view" => view = InboxView::parse(&value),
            "after" => after = Some(ConversationNumber::parse(&value, prefix).ok()),
            _ => {}
        }
    }
    let read = FiltersRead::of(uri.query().unwrap_or_default());
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "inbox : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let (Some(view), Some(after), Some(tag)) = (view, after.map_or(Some(None), |a| a.map(Some)), read.tag) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Un filtre illisible est refusé : l'ignorer montrerait une liste non filtrée que l'agent croirait filtrée.
    let (Some(priority), Some(assignee)) = (read.priority, read.assignee) else {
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
        screen.localise(&tr);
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

    /// Après une action, la liste à côté de la demande garde ses filtres : seules les formes canoniques sont recopiées,
    /// un filtre illisible est abandonné.
    #[test]
    fn ac_p1_t14_action_keeps_readable_filters() {
        let base = "https://support.example.org/c/WS-7";
        assert_eq!(
            location(&format!("{base}?view=open&tag=billing&assignee=me&priority=high")).as_deref(),
            Some("/c/WS-7?view=open&priority=high&assignee=me&tag=billing")
        );
        assert_eq!(
            location(&format!("{base}?view=open&priority=%3Cb%3E&assignee=unassigned&tag=A%20B")).as_deref(),
            Some("/c/WS-7?view=open&assignee=unassigned")
        );
        assert_eq!(location(&format!("{base}?priority=low")).as_deref(), Some("/c/WS-7?priority=low"));
    }
}
