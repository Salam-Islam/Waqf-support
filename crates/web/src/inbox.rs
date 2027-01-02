//! Liste de l'inbox (P1-T8a, SPEC F-INBOX-1), en lecture seule pour tout rôle connecté. Toute l'équipe voit toutes
//! les demandes (SPEC §9). Textes reçus sans contrôle bidirectionnel, chacun dans
//! un `<bdi>`, échappés par askama ; l'adresse du contact est toujours à côté de son nom affiché.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::Principal;
use domain::catalogue::CatalogueField;
use domain::conversation::Priority;
use domain::inbox::{
    AgeFilter, AssigneeFilter, ChannelFilter, CodeFilter, InboxSort, InboxView, LanguageFilter, RelativeTime,
    ReplyFilter, neutralize_bidi, relative_time,
};
use domain::limits;
use domain::routing::Availability;
use domain::tag::TagSlug;
use domain::{AgentId, ConversationNumber, ConversationPrefix, Timestamp, Version};
use store::agents::Assignable;
use store::bulletins::Bulletin;
use store::catalogue::CatalogueItem;
use store::conversation::RepoError;
use store::inbox::{self, InboxRow, ListFilter, SlaMark, ViewCounts};
use store::tags::{CatalogueTag, TagState};

use crate::bulletins_page::{self, Incident};
use crate::conversation_page::{LANGUAGES, known_language, label_in, priority_key, tag_label};
use crate::first_setup;
use crate::session::{Reread, Signed};
use crate::{AppState, assets, i18n, render, speaking, with_csrf};

pub(crate) struct Row {
    pub(crate) number: String,
    pub(crate) subject: String,
    pub(crate) contact: String,
    /// Texte de l'heure relative : le nombre éventuel, puis la clé de traduction de l'unité, ou la date `AAAA-MM-JJ`.
    pub(crate) when_count: Option<u32>,
    pub(crate) when_key: Option<&'static str>,
    pub(crate) when_date: String,
    /// Date et heure UTC complètes (infobulle), puis ISO 8601 pour l'attribut `datetime`.
    pub(crate) updated: String,
    pub(crate) datetime: Option<String>,
    /// Le collègue absent qui a cette demande (P1-T24).
    pub(crate) absent: Option<String>,
    /// Marques d'exception écrites en mots : (variante de style, clé de traduction).
    pub(crate) marks: Vec<(&'static str, &'static str)>,
    /// Signes de la file (P1-T21b) : priorité haute ou urgente (clé du texte lu par les lecteurs d'écran), réponse prête.
    pub(crate) priority: Option<&'static str>,
    pub(crate) ready: bool,
    pub(crate) preview: Option<String>,
    pub(crate) awaiting_reply: bool,
    pub(crate) initials: String,
    /// Conversation ouverte à côté de la liste (page d'une conversation).
    pub(crate) current: bool,
}

/// `AAAA-MM-JJ HH:MI` (UTC, tel que la base le fournit) en `AAAA-MM-JJTHH:MIZ` ; `None` pour toute autre forme.
pub(crate) fn iso_minute(text: &str) -> Option<String> {
    let (date, time) = text.split_once(' ')?;
    let digits = |s: &str, sep: char| s.chars().all(|c| c.is_ascii_digit() || c == sep);
    (date.len() == 10 && time.len() == 5 && digits(date, '-') && digits(time, ':')).then(|| format!("{date}T{time}Z"))
}

/// Heure relative affichée : le nombre éventuel, puis la clé de traduction de l'unité (`None` : la date est affichée).
pub(crate) fn when(updated_us: i64, now: i64) -> (Option<u32>, Option<&'static str>) {
    match relative_time(updated_us, now) {
        RelativeTime::Now => (None, Some("time-now")),
        RelativeTime::Minutes(n) => (Some(n), Some("time-minutes")),
        RelativeTime::Hours(n) => (Some(n), Some("time-hours")),
        RelativeTime::Yesterday => (None, Some("time-yesterday")),
        RelativeTime::Date => (None, None),
    }
}

/// L'aperçu d'une réponse de l'équipe : son gras sans les étoiles, comme à la lecture. Coupé à la limite, un gras resté
/// ouvert perd aussi les siennes. Jamais pour un texte reçu, où `**` est ce que la personne a écrit.
fn reply_preview(text: &str) -> Option<String> {
    let cut = text.chars().count() >= usize::from(limits::INBOX_PREVIEW_CHARS);
    let mut plain = domain::richtext::authored_plain(text);
    if cut && plain.matches("**").count() % 2 == 1 {
        plain = plain.replacen("**", "", 1);
    }
    list_preview(&plain)
}

/// Dans la file, l'aperçu saute la salutation d'ouverture (P1-T30) : toutes les lignes se ressemblaient.
fn list_preview(text: &str) -> Option<String> {
    preview_text(domain::greeting::after_greeting(text))
}

/// Aperçu affiché : nom des images au lieu de leur marque, sans contrôle bidirectionnel, blancs réduits à une espace ; `None` s'il ne reste rien.
pub(crate) fn preview_text(text: &str) -> Option<String> {
    let line = neutralize_bidi(&domain::quote::name_images(text)).split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

impl Row {
    /// `None` : numéro ou statut incohérent en base.
    fn of(row: InboxRow, prefix: &ConversationPrefix, now: i64) -> Option<Self> {
        let number = ConversationNumber::new(u64::try_from(row.number).ok()?).ok()?;
        let status = status_key(&row.status)?;
        let priority = match priority_key(&row.priority)? {
            "priority-high" => Some("mark-priority-high"),
            "priority-urgent" => Some("mark-priority-urgent"),
            _ => None,
        };
        let marks = [
            (row.status != "open").then_some(("status", status)),
            (row.suspicious || row.sender_mismatch).then_some(("warn", "mark-unverified-sender")),
            row.from_junk.then_some(("warn", "mark-from-junk")),
            row.mention_unseen.then_some(("mention", "mark-mention-unseen")),
            row.send_failed.then_some(("late", "mark-send-failed")),
            match row.sla {
                SlaMark::Late => Some(("late", "mark-sla-late")),
                SlaMark::Soon => Some(("soon", "mark-sla-soon")),
                SlaMark::OnTime => None,
            },
        ];
        let name = neutralize_bidi(row.contact_name.as_deref().unwrap_or_default());
        let contact = if name.trim().is_empty() {
            neutralize_bidi(row.contact_email.as_deref().unwrap_or_default())
        } else {
            name
        };
        let (when_count, when_key) = when(row.updated_us, now);
        Some(Self {
            number: number.to_text(prefix),
            subject: neutralize_bidi(&row.subject),
            initials: crate::conversation_page::initials(&contact),
            contact,
            when_count,
            when_key,
            when_date: row.updated.get(..10).unwrap_or_default().to_owned(),
            datetime: iso_minute(&row.updated),
            updated: row.updated,
            absent: row.absent.then(|| neutralize_bidi(row.assignee.as_deref().unwrap_or_default())),
            marks: marks.into_iter().flatten().collect(),
            priority,
            ready: row.reply_ready,
            preview: row.preview.as_deref().and_then(if row.preview_ours { reply_preview } else { list_preview }),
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

/// Un lien vers une vue : nom dans l'URL (et icône), clé de traduction, compteur s'il y en a un. `here` : valeur de
/// `aria-current`, « page » pour la vue affichée, « true » pour l'entrée de la navigation qui la contient.
pub(crate) struct NavView {
    pub(crate) name: &'static str,
    pub(crate) label: String,
    pub(crate) count: Option<String>,
    pub(crate) here: Option<&'static str>,
}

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
    pub(crate) age: Option<AgeFilter>,
    pub(crate) reply: Option<ReplyFilter>,
    pub(crate) language: Option<LanguageFilter>,
    pub(crate) channel: Option<ChannelFilter>,
    pub(crate) product: Option<CodeFilter>,
    pub(crate) theme: Option<CodeFilter>,
    /// Le tri voyage avec les filtres : même lecture, mêmes liens, même pastille.
    pub(crate) sort: Option<InboxSort>,
}

/// Ce que l'adresse dit de chaque filtre : `Some(None)` sans filtre, `None` pour une valeur illisible. Paramètre
/// répété : une seule valeur illisible rend le filtre illisible, quelle que soit sa place ; sinon la dernière l'emporte.
pub(crate) struct FiltersRead {
    tag: Option<Option<TagSlug>>,
    priority: Option<Option<Priority>>,
    assignee: Option<Option<AssigneeFilter>>,
    age: Option<Option<AgeFilter>>,
    reply: Option<Option<ReplyFilter>>,
    language: Option<Option<LanguageFilter>>,
    channel: Option<Option<ChannelFilter>>,
    product: Option<Option<CodeFilter>>,
    theme: Option<Option<CodeFilter>>,
    sort: Option<Option<InboxSort>>,
}

impl FiltersRead {
    pub(crate) fn of(query: &str) -> Self {
        let mut read = Self {
            tag: Some(None),
            priority: Some(None),
            assignee: Some(None),
            age: Some(None),
            reply: Some(None),
            language: Some(None),
            channel: Some(None),
            product: Some(None),
            theme: Some(None),
            sort: Some(None),
        };
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                // Vide : pas de filtre (le formulaire envoie `tag=` quand « Toutes les étiquettes » est choisi).
                "tag" => read.tag = read.tag.and(filter_value(&value, |slug| TagSlug::parse(slug).ok())),
                "priority" => read.priority = read.priority.and(filter_value(&value, Priority::parse)),
                "assignee" => read.assignee = read.assignee.and(filter_value(&value, AssigneeFilter::parse)),
                "older" => read.age = read.age.and(filter_value(&value, AgeFilter::parse)),
                "reply" => read.reply = read.reply.and(filter_value(&value, ReplyFilter::parse)),
                "language" => read.language = read.language.and(filter_value(&value, LanguageFilter::parse)),
                "channel" => read.channel = read.channel.and(filter_value(&value, ChannelFilter::parse)),
                "product" => read.product = read.product.and(filter_value(&value, CodeFilter::parse)),
                "theme" => read.theme = read.theme.and(filter_value(&value, CodeFilter::parse)),
                "sort" => read.sort = read.sort.and(filter_value(&value, InboxSort::parse)),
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
        Self {
            tag: read.tag.flatten(),
            priority: read.priority.flatten(),
            assignee: read.assignee.flatten(),
            age: read.age.flatten(),
            reply: read.reply.flatten(),
            language: read.language.flatten(),
            channel: read.channel.flatten(),
            product: read.product.flatten(),
            theme: read.theme.flatten(),
            sort: read.sort.flatten(),
        }
    }

    /// Suite d'une adresse, `&priority=…&assignee=…&older=…&reply=…&language=…&channel=…&product=…&theme=…&tag=…&sort=…` : seules
    /// des formes canoniques (énumérations, identifiant d'agent réécrit, code de langue, code du catalogue et identifiant court d'étiquette déjà
    /// validés), jamais la valeur reçue.
    pub(crate) fn query(&self) -> String {
        let pairs = [
            ("priority", self.priority.map(|p| p.as_str().to_owned())),
            ("assignee", self.assignee.map(AssigneeFilter::param)),
            ("older", self.age.map(|age| age.as_str().to_owned())),
            ("reply", self.reply.map(|reply| reply.as_str().to_owned())),
            ("language", self.language.map(|language| language.as_str().to_owned())),
            ("channel", self.channel.map(|channel| channel.as_str().to_owned())),
            ("product", self.product.as_ref().map(|code| code.as_str().to_owned())),
            ("theme", self.theme.as_ref().map(|code| code.as_str().to_owned())),
            ("tag", self.tag.as_ref().map(|slug| slug.as_str().to_owned())),
            ("sort", self.sort.map(|sort| sort.as_str().to_owned())),
        ];
        pairs.into_iter().filter_map(|(key, value)| value.map(|v| format!("&{key}={v}"))).collect()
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

/// Clé de traduction d'un choix à nom fixe ; `None` pour un agent précis, montré par son nom.
fn assignee_label(assignee: AssigneeFilter) -> Option<&'static str> {
    match assignee {
        AssigneeFilter::Me => Some("filter-assignee-me"),
        AssigneeFilter::Unassigned => Some("details-unassigned"),
        AssigneeFilter::Away => Some("filter-assignee-away"),
        AssigneeFilter::Agent(_) => None,
    }
}

fn channel_label(channel: ChannelFilter) -> &'static str {
    match channel {
        ChannelFilter::Email => "reports-channel-email",
        ChannelFilter::Widget => "reports-channel-widget",
    }
}

fn age_label(age: AgeFilter) -> &'static str {
    match age {
        AgeFilter::Day1 => "filter-older-1d",
        AgeFilter::Days3 => "filter-older-3d",
        AgeFilter::Days7 => "filter-older-7d",
        AgeFilter::Days30 => "filter-older-30d",
    }
}

/// Nom d'un filtre par produit ou par thème dans la langue de l'agent ; hors du catalogue, son code.
fn code_name(items: &[CatalogueItem], field: CatalogueField, filter: &CodeFilter, tr: &i18n::Tr<'_>) -> String {
    let CodeFilter::Is(code) = filter else { return tr.msg("details-unspecified") };
    let item = items.iter().find(|item| item.kind == field.kind() && item.code == *code);
    item.map_or_else(|| code.as_str().to_owned(), |item| neutralize_bidi(label_in(&item.labels, tr.lang())))
}

/// Choix de ce filtre : les entrées en service, « Non précisé », et le choix en cours même retiré. Vide sans entrée en
/// service ni choix en cours.
fn code_options(
    items: &[CatalogueItem],
    field: CatalogueField,
    chosen: Option<&CodeFilter>,
    tr: &i18n::Tr<'_>,
) -> Vec<(String, String, bool)> {
    let active = items.iter().filter(|item| item.kind == field.kind() && !item.retired);
    let mut codes: Vec<CodeFilter> = active.map(|item| CodeFilter::Is(item.code.clone())).collect();
    if codes.is_empty() && chosen.is_none() {
        return Vec::new();
    }
    codes.push(CodeFilter::Missing);
    codes.extend(chosen.filter(|chosen| !codes.contains(chosen)).cloned());
    let option =
        |code: &CodeFilter| (code.as_str().to_owned(), code_name(items, field, code, tr), chosen == Some(code));
    codes.iter().map(option).collect()
}

/// Pastille d'un filtre posé : la suivre retire ce filtre et garde les autres.
pub(crate) struct Chip {
    /// Clé de traduction du nom du filtre, puis sa valeur déjà dans la langue de l'agent.
    pub(crate) kind: &'static str,
    pub(crate) value: String,
    pub(crate) href: String,
    /// Nom accessible du lien : « Retirer le filtre », puis le texte visible.
    pub(crate) label: String,
    /// Langue de la valeur quand elle est écrite dans une autre langue que celle de l'agent (nom d'une langue).
    pub(crate) lang: Option<String>,
}

/// Valeur d'un filtre de l'adresse : vide, pas de filtre (le formulaire envoie `priority=` pour « Toutes ») ; sinon une
/// des écritures exactes. `None` : valeur inconnue, à refuser plutôt qu'à ignorer.
fn filter_value<T>(value: &str, parse: impl Fn(&str) -> Option<T>) -> Option<Option<T>> {
    if value.is_empty() { Some(None) } else { parse(value).map(Some) }
}

/// Une page de la navigation : (adresse, clé de traduction, icône).
type ToolLink = (&'static str, &'static str, &'static str);

/// Un choix d'un filtre : (valeur dans l'adresse, clé de traduction, choisi).
type FilterOption = (&'static str, &'static str, bool);

/// Touches des pages sans liste, pour l'aide : (touche, clé de traduction).
pub(crate) const PAGE_SHORTCUTS: [(&str, &str); 4] =
    [("/", "go-search"), ("Ctrl K", "shortcut-palette"), ("Ctrl J", "parole-label"), ("?", "shortcut-help")];

/// Navigation commune (`rail.html`) et palette, sur les demandes comme sur les autres pages (P1-T22e).
pub(crate) struct Nav {
    /// À moi, Libres, Mentions, Toutes ; seulement les vues visibles pour ce rôle.
    pub(crate) rail: Vec<NavView>,
    /// Toutes les vues, pour la palette : (nom, clé de traduction).
    pub(crate) views: Vec<(&'static str, String)>,
    /// Commandes de la palette autres que les vues.
    pub(crate) actions: Vec<PaletteAction>,
    /// Adresse de l'entrée ouverte parmi `tools` ; vide sur les demandes.
    pub(crate) here: &'static str,
    /// Autres pages de la navigation (adresse, clé de traduction, icône) selon les droits. La page liée refait le contrôle.
    pub(crate) tools: Vec<ToolLink>,
    /// « Réglages » (`admin_home`) a au moins une ligne pour cette personne.
    pub(crate) settings: bool,
    /// Étapes qui restent de la première mise en route (P2-T42a) ; `None` : rien à en montrer.
    pub(crate) setup: Option<usize>,
    /// Identifiant de l'agent : `waqf-compose.js` efface de l'onglet les textes d'un autre compte.
    pub(crate) agent_id: String,
    pub(crate) agent: String,
    pub(crate) agent_initial: String,
    /// Présence de l'agent (P1-T13a) ; `None` pour un lecteur, qui ne reçoit pas de demande.
    pub(crate) availability: Option<Availability>,
    /// « Parler » dans « Demander » (P1-T25d).
    pub(crate) speaks: bool,
}

impl Nav {
    /// `view` : la vue affichée sur les demandes.
    fn of(
        principal: &Principal,
        counts: &ViewCounts,
        agent: Option<(String, Availability)>,
        view: Option<InboxView>,
        setup: Option<usize>,
    ) -> Self {
        // Seul qui peut écrire une note peut être nommé : un lecteur n'a pas de vue « Mentions ».
        let mentions = domain::authz::can_note(principal).is_ok().then_some(InboxView::Mentions);
        let rail = [Some(InboxView::Mine), Some(InboxView::Unassigned), mentions, Some(InboxView::Open)];
        let rail: Vec<InboxView> = rail.into_iter().flatten().collect();
        let beyond = [InboxView::Late, InboxView::Soon, InboxView::MinePending, InboxView::MineSnoozed];
        let beyond =
            beyond.into_iter().chain([InboxView::Pending, InboxView::Snoozed, InboxView::Resolved, InboxView::Spam]);
        let views = rail.iter().copied().chain(beyond).map(|v| (v.as_str(), view_link(v, counts, view).label));
        let views = views.collect();
        let whole = |v| view == Some(v) && v.tabs().is_none();
        let rail = rail.into_iter().map(|v| {
            let link = view_link(v, counts, view);
            NavView {
                // « Toutes » compte sur ses onglets : un nombre qui ne demande rien à personne n'est pas ici.
                count: link.count.filter(|_| v != InboxView::Open),
                here: (view.map(InboxView::place) == Some(v)).then_some(if whole(v) { "page" } else { "true" }),
                ..link
            }
        });
        let rail = rail.collect();
        let (agent, availability) = agent.unzip();
        let availability = availability.filter(|_| domain::authz::can_assign(principal).is_ok());
        let agent = neutralize_bidi(agent.as_deref().unwrap_or_default());
        let agent_initial = agent.trim().chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let agent_id = principal.agent().to_string();
        Self {
            rail,
            views,
            actions: Vec::new(),
            here: "",
            tools: tool_links(principal),
            settings: crate::admin_home::has_settings(principal),
            setup,
            agent_id,
            agent,
            agent_initial,
            availability,
            speaks: false,
        }
    }

    /// Pages montrées dans la bande (P1-T26) : toutes jusqu'à trois, sinon la première seule ; les autres sont sous « Plus ».
    pub(crate) fn front(&self) -> &[ToolLink] {
        let shown = if self.tools.len() > 3 { 1 } else { self.tools.len() };
        self.tools.split_at_checked(shown).unwrap_or_default().0
    }

    /// Pages rangées sous « Plus » : trois au moins, un menu plus court coûterait un clic pour rien.
    pub(crate) fn beyond(&self) -> &[ToolLink] {
        self.tools.split_at_checked(self.front().len()).unwrap_or_default().1
    }

    /// En absence : la bande le rappelle, dès qu'elle est dépliée.
    pub(crate) fn away(&self) -> bool {
        self.availability == Some(Availability::Away)
    }

    /// Exemples d'ordres sous « Demander » (P1-T25a), en clés de traduction : seulement ce que cet écran et ce rôle permettent.
    pub(crate) fn examples(&self) -> Vec<&'static str> {
        let offers = |id: &str| self.actions.iter().any(|action| action.id == id);
        let examples = [
            (offers("resolve"), "parole-example-resolve"),
            (offers("assign"), "parole-example-pass"),
            (true, "parole-example-search"),
            (true, "parole-example-request"),
            (self.settings, "parole-example-setting"),
        ];
        examples.into_iter().filter(|(on, _)| *on).map(|(_, key)| key).collect()
    }

    /// Marque de l'entrée « Réglages » : sa page, ou une page qu'elle contient. L'équipe a sa propre entrée.
    pub(crate) fn in_settings(&self) -> Option<&'static str> {
        match self.here {
            "/admin" => Some("page"),
            "/admin/team" => None,
            // Tant que le guide est ouvert, il a la sienne.
            first_setup::PATH if self.setup.is_some() => None,
            here => here.starts_with("/admin/").then_some("true"),
        }
    }

    /// Navigation d'une page `here` hors des demandes. L'erreur est déjà journalisée.
    pub(crate) async fn load(state: &AppState, principal: &Principal, here: &'static str) -> Result<Self, StatusCode> {
        let read = async {
            let (late, _) = crate::late_counts::read(state).await?;
            let mut conn = state.pool.acquire().await?;
            let counts = inbox::counts(&mut conn, principal.agent(), late).await?;
            let agent = store::agents::name_and_availability(&mut conn, principal.agent()).await?;
            Ok::<_, RepoError>((counts, agent))
        };
        let (counts, agent) = read.await.map_err(|error| {
            tracing::error!(%error, "navigation illisible");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
        let setup = first_setup::left(state, principal).await;
        let speaks = crate::parole::speaks(state, principal).await;
        Ok(Self { here, speaks, ..Self::of(principal, &counts, agent, None, setup) })
    }
}

/// Lien vers la vue `v` avec son compteur ; `view` : la vue affichée.
fn view_link(v: InboxView, counts: &ViewCounts, view: Option<InboxView>) -> NavView {
    let count = match v {
        InboxView::Unassigned => Some(counts.unassigned),
        InboxView::Mine => Some(counts.mine),
        InboxView::MinePending => Some(counts.mine_pending),
        InboxView::MineSnoozed => Some(counts.mine_snoozed),
        InboxView::Pending => Some(counts.pending),
        InboxView::Open => Some(counts.open),
        InboxView::Snoozed => Some(counts.snoozed),
        // Mentions non lues seulement : sans elles, pas de compteur.
        InboxView::Mentions => (counts.mentions > 0).then_some(counts.mentions),
        // En retard et bientôt en retard : compteur seulement s'il y en a, comme les mentions.
        InboxView::Late => (counts.late > 0).then_some(counts.late),
        InboxView::Soon => (counts.soon > 0).then_some(counts.soon),
        InboxView::Resolved | InboxView::Spam => None,
    };
    NavView {
        name: v.as_str(),
        label: format!("view-{}", v.as_str()),
        count: count.map(domain::inbox::count_label),
        here: (view == Some(v)).then_some("page"),
    }
}

/// Zones communes à l'inbox et à la page d'une conversation : la navigation et la liste de la vue.
pub(crate) struct Screen {
    pub(crate) nav: Nav,
    pub(crate) view: &'static str,
    /// Clé de traduction de la vue, titre de la liste.
    pub(crate) title: String,
    /// En tête de la liste (P1-T22c) : l'entrée de la navigation, ou la vue quand elle n'a pas d'onglets.
    pub(crate) heading: String,
    /// À traiter, En attente, En pause ; vide pour une vue sans onglets.
    pub(crate) tabs: Vec<NavView>,
    /// « En retard », en tête de la liste dès qu'il y en a ; sinon avec les autres vues.
    pub(crate) late: Option<NavView>,
    /// Demandes à traiter d'un collègue absent (P1-T24) : leur nombre et si la liste les montre déjà. `None` : aucune, ou un
    /// lecteur, qui ne peut pas les reprendre.
    pub(crate) absent: Option<(String, bool)>,
    /// Vues de « Trier et filtrer » : sans entrée dans la navigation ni onglet.
    pub(crate) others: Vec<NavView>,
    pub(crate) rows: Vec<Row>,
    pub(crate) next: Option<String>,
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
    /// Choix de ces filtres. Vides à côté d'une conversation : pas de barre de filtres.
    pub(crate) priority_options: Vec<FilterOption>,
    pub(crate) age_options: Vec<FilterOption>,
    pub(crate) reply_options: Vec<FilterOption>,
    pub(crate) sort_options: Vec<FilterOption>,
    /// Vide aussi quand le formulaire du site est éteint et le filtre absent : un seul canal, rien à choisir.
    pub(crate) channel_options: Vec<FilterOption>,
    /// Catalogue des produits et thèmes, puis les choix de ces deux filtres (`code_options`), remplis par `localise`.
    pub(crate) items: Vec<CatalogueItem>,
    pub(crate) product_options: Vec<(String, String, bool)>,
    pub(crate) theme_options: Vec<(String, String, bool)>,
    /// Choix du filtre par langue : (code, nom, choisi), remplis par `localise`.
    pub(crate) language_options: Vec<(String, String, bool)>,
    /// Choix du filtre par agent : (valeur, libellé, choisi), remplis par `localise` à partir de `agents`.
    pub(crate) assignee_options: Vec<(String, String, bool)>,
    /// Les collègues assignables (la liste de l'inbox seulement), puis le nom de l'agent précis du filtre en cours.
    pub(crate) agents: Vec<Assignable>,
    pub(crate) assignee_name: Option<String>,
    /// Bulletins en cours, lus avec la liste ; `localise` en fait `incidents`, dans la langue de l'agent.
    pub(crate) served: Vec<Bulletin>,
    pub(crate) incidents: Vec<Incident>,
    pub(crate) read_at: Timestamp,
    /// Le lien vers la page des bulletins (D13).
    pub(crate) edits_bulletins: bool,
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
    principal: &Principal,
    view: InboxView,
    after: Option<ConversationNumber>,
    filters: &Filters,
    current: Option<&str>,
) -> Result<Screen, StatusCode> {
    let prefix = &state.settings.conversation_prefix;
    let loaded = async {
        // Avant de prendre une connexion : attendre le compte d'un autre n'en retient aucune. La liste se lit à l'instant de ce
        // compte, avec les mêmes objectifs : une échéance qui tombe entre les deux serait comptée sans être montrée.
        let (late, sla) = crate::late_counts::read(state).await?;
        let now = sla.now;
        let mut conn = state.pool.acquire().await?;
        let tag_id = match &filters.tag {
            Some(slug) => store::tags::id_of(&mut conn, slug).await.map_err(|_| RepoError::Corrupt)?,
            None => None,
        };
        // Étiquette inconnue : page introuvable pour la liste seule ; à côté d'une demande, le filtre est abandonné.
        if filters.tag.is_some() && tag_id.is_none() && current.is_none() {
            return Ok(None);
        }
        // Agent précis inconnu, ou dont le rôle ne traite pas les demandes : même règle que l'étiquette inconnue. Un
        // compte désactivé garde son nom et ses demandes.
        let named = match filters.assignee {
            Some(AssigneeFilter::Agent(id)) => store::agents::assignee_name(&mut conn, id).await?,
            _ => None,
        };
        let assignee = match filters.assignee {
            Some(AssigneeFilter::Agent(_)) if named.is_none() && current.is_none() => return Ok(None),
            Some(AssigneeFilter::Agent(_)) if named.is_none() => None,
            other => other,
        };
        let created_before = filters.age.map(|age| age.cutoff(now));
        let filter = ListFilter {
            tag: tag_id,
            priority: filters.priority,
            assignee,
            created_before,
            reply: filters.reply,
            language: filters.language,
            channel: filters.channel,
            product: filters.product.clone(),
            theme: filters.theme.clone(),
            sort: filters.sort,
        };
        let agents = if current.is_none() { store::agents::assignable(&mut conn).await? } else { Vec::new() };
        let page = inbox::list(&mut conn, view, principal.agent(), after, filter, sla).await?;
        let counts = inbox::counts(&mut conn, principal.agent(), late).await?;
        let agent = store::agents::name_and_availability(&mut conn, principal.agent()).await?;
        // Le choix du filtre n'est offert que sur la liste de l'inbox ; à côté d'une conversation, le catalogue ne sert
        // qu'à nommer l'étiquette de la pastille.
        let catalogue = if current.is_none() || tag_id.is_some() {
            Some(store::tags::list(&mut conn).await.map_err(|_| RepoError::Corrupt)?)
        } else {
            None
        };
        let items = if current.is_none() || filters.product.is_some() || filters.theme.is_some() {
            store::catalogue::list(&mut conn).await.map_err(|error| {
                tracing::error!(%error, "liste : catalogue illisible");
                RepoError::Corrupt
            })?
        } else {
            Vec::new()
        };
        let served = bulletins_page::current(&mut conn, now).await;
        drop(conn);
        let setup = first_setup::left(state, principal).await;
        Ok::<_, RepoError>(Some((
            page,
            counts,
            agent,
            (catalogue, items),
            tag_id.is_some(),
            assignee,
            named,
            agents,
            (served, now),
            setup,
        )))
    };
    let Some((
        page,
        counts,
        agent,
        (catalogue, items),
        tag_known,
        assignee,
        assignee_name,
        agents,
        (served, at),
        setup,
    )) = loaded.await.map_err(|error| {
        tracing::error!(%error, "inbox illisible");
        StatusCode::INTERNAL_SERVER_ERROR
    })?
    else {
        return Err(StatusCode::NOT_FOUND);
    };
    let next = page.next.and_then(|n| ConversationNumber::new(u64::try_from(n).ok()?).ok()).map(|n| n.to_text(prefix));
    let (read_at, now) = (at, at.as_unix_micros());
    let rows = page.rows.into_iter().map(|row| Row::of(row, prefix, now)).collect::<Option<Vec<_>>>();
    let Some(mut rows) = rows else {
        tracing::error!("inbox : conversation incohérente en base");
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    };
    for row in &mut rows {
        row.current = current == Some(row.number.as_str());
        // Une vue d'un seul statut le dit déjà en tête : la ligne ne le répète pas.
        row.marks.retain(|(kind, _)| *kind != "status" || view == InboxView::Mentions);
    }
    let link = |v: InboxView| view_link(v, &counts, Some(view));
    let tabs = view.tabs().into_iter().flatten().zip(["tab-open", "tab-pending", "tab-snoozed"]);
    let tabs: Vec<NavView> = tabs.map(|(v, label)| NavView { label: label.to_owned(), ..link(v) }).collect();
    let late = (counts.late > 0).then(|| link(InboxView::Late));
    let absent = (counts.absent > 0 && domain::authz::can_assign(principal).is_ok()).then(|| {
        let here = view == InboxView::Open && filters.assignee == Some(AssigneeFilter::Away);
        (domain::inbox::count_label(counts.absent), here)
    });
    let mut others = vec![InboxView::Late, InboxView::Soon, InboxView::Resolved, InboxView::Spam];
    others.retain(|v| late.is_none() || *v != InboxView::Late);
    let heading = if tabs.is_empty() { view } else { view.place() };
    let filters = Filters { tag: filters.tag.clone().filter(|_| tag_known), assignee, ..filters.clone() };
    // Du plus pressant au moins pressant, comme le tri de la liste.
    let priorities = [Priority::Urgent, Priority::High, Priority::Normal, Priority::Low];
    let (priority_options, age_options, reply_options, sort_options) = if current.is_none() {
        (
            priorities.iter().map(|p| (p.as_str(), priority_label(*p), filters.priority == Some(*p))).collect(),
            AgeFilter::ALL.iter().map(|a| (a.as_str(), age_label(*a), filters.age == Some(*a))).collect(),
            vec![(ReplyFilter::Awaited.as_str(), "filter-reply-awaited", filters.reply.is_some())],
            vec![(InboxSort::Recent.as_str(), "filter-sort-recent", filters.sort.is_some())],
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new())
    };
    let channel_options = if current.is_none() && (state.desk().is_some() || filters.channel.is_some()) {
        ChannelFilter::ALL.iter().map(|c| (c.as_str(), channel_label(*c), filters.channel == Some(*c))).collect()
    } else {
        Vec::new()
    };
    let me = principal.agent().to_string();
    let speaks = crate::parole::speaks(state, principal).await;
    Ok(Screen {
        nav: Nav { speaks, ..Nav::of(principal, &counts, agent, Some(view), setup) },
        view: view.as_str(),
        title: format!("view-{}", view.as_str()),
        heading: format!("view-{}", heading.as_str()),
        tabs,
        late,
        absent,
        others: others.into_iter().map(link).collect(),
        rows,
        next,
        tag: filters.tag.as_ref().map(|slug| slug.as_str().to_owned()),
        filter_query: filters.query(),
        base: current.map_or_else(|| "/inbox".to_owned(), |number| format!("/c/{number}")),
        chips: Vec::new(),
        filters,
        priority_options,
        age_options,
        reply_options,
        sort_options,
        channel_options,
        items,
        product_options: Vec::new(),
        theme_options: Vec::new(),
        language_options: Vec::new(),
        assignee_options: Vec::new(),
        // « À moi » me désigne déjà.
        agents: agents.into_iter().filter(|a| a.id != me).collect(),
        assignee_name: assignee_name.map(|name| neutralize_bidi(&name)),
        tag_catalogue: catalogue,
        tag_options: Vec::new(),
        served,
        incidents: Vec::new(),
        read_at,
        edits_bulletins: domain::authz::can_edit_help_center(principal).is_ok(),
    })
}

/// Autres pages de la navigation, selon les droits : réponses types, bot, centre d'aide, équipe, chiffres.
pub(crate) fn tool_links(principal: &Principal) -> Vec<ToolLink> {
    let tools = [
        (domain::authz::can_reply(principal).is_ok(), ("/responses", "rail-responses", "book")),
        (domain::authz::can_see_bot(principal).is_ok(), ("/bot", "rail-bot", "bot")),
        (domain::authz::can_edit_help_center(principal).is_ok(), ("/kb", "rail-kb", "help")),
        (domain::authz::can_manage_team(principal).is_ok(), ("/admin/team", "rail-team", "team")),
        (domain::authz::can_see_reports(principal).is_ok(), ("/reports", "rail-reports", "chart")),
    ];
    tools.into_iter().filter(|(ok, _)| *ok).map(|(_, link)| link).collect()
}

impl Screen {
    /// Ce qui dépend de la langue de l'agent : les choix des filtres par étiquette et par agent, et les pastilles des
    /// filtres posés.
    pub(crate) fn localise(&mut self, tr: &i18n::Tr<'_>) {
        self.incidents = bulletins_page::incidents(tr, &self.served, self.read_at);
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
        // Nom du choix en cours : traduit pour un nom fixe, sinon le nom de l'agent précis.
        let assignee =
            all.assignee.and_then(|a| assignee_label(a).map(|key| tr.msg(key)).or(self.assignee_name.clone()));
        if !self.priority_options.is_empty() {
            let chosen = all.assignee.map(AssigneeFilter::param);
            // Seul, personne d'autre ne peut être absent : ce choix ne s'offre pas.
            let alone = self.agents.is_empty() && all.assignee != Some(AssigneeFilter::Away);
            let fixed = AssigneeFilter::FIXED.into_iter().filter(|a| *a != AssigneeFilter::Away || !alone);
            let fixed = fixed.filter_map(|a| Some((a.param(), tr.msg(assignee_label(a)?))));
            let named = self.agents.iter().map(|a| (a.id.clone(), neutralize_bidi(&a.display_name)));
            let mut options: Vec<(String, String)> = fixed.chain(named).collect();
            // Le choix en cours reste offert même s'il n'est plus assignable (compte désactivé) ou si c'est moi.
            if let (Some(value), Some(name)) = (&chosen, &self.assignee_name)
                && !options.iter().any(|(v, _)| v == value)
            {
                options.push((value.clone(), name.clone()));
            }
            self.assignee_options = options
                .into_iter()
                .map(|(value, label)| {
                    let selected = chosen.as_deref() == Some(value.as_str());
                    (value, label, selected)
                })
                .collect();
        }
        // Chaque langue dans sa propre langue, « Inconnue » dans celle de l'agent ; une langue reçue hors de la liste
        // reste nommée par son code.
        let language = all.language.map(|l| match l {
            LanguageFilter::Is(_) => known_language(l.as_str()).map_or(l.as_str(), |(_, name)| name).to_owned(),
            LanguageFilter::Unknown => tr.msg("details-language-unknown"),
        });
        if !self.priority_options.is_empty() {
            let chosen = all.language.map(|l| l.as_str().to_owned());
            let mut options: Vec<(String, String)> =
                LANGUAGES.iter().map(|(code, name)| ((*code).to_owned(), (*name).to_owned())).collect();
            options.push((LanguageFilter::Unknown.as_str().to_owned(), tr.msg("details-language-unknown")));
            if let (Some(value), Some(name)) = (&chosen, &language)
                && !options.iter().any(|(v, _)| v == value)
            {
                options.push((value.clone(), name.clone()));
            }
            self.language_options = options
                .into_iter()
                .map(|(value, label)| {
                    let selected = chosen.as_deref() == Some(value.as_str());
                    (value, label, selected)
                })
                .collect();
        }
        let items = std::mem::take(&mut self.items);
        if !self.priority_options.is_empty() {
            self.product_options = code_options(&items, CatalogueField::Product, all.product.as_ref(), tr);
            self.theme_options = code_options(&items, CatalogueField::Theme, all.theme.as_ref(), tr);
        }
        let product = all.product.as_ref().map(|code| code_name(&items, CatalogueField::Product, code, tr));
        let theme = all.theme.as_ref().map(|code| code_name(&items, CatalogueField::Theme, code, tr));
        let tag = catalogue.iter().find(|t| chosen == Some(t.slug.as_str())).map(|t| tag_label(t, tr.lang()));
        let chips = [
            (
                "triage-priority",
                all.priority.map(|p| tr.msg(priority_label(p))),
                Filters { priority: None, ..all.clone() },
            ),
            ("filter-assignee", assignee, Filters { assignee: None, ..all.clone() }),
            ("filter-older", all.age.map(|a| tr.msg(age_label(a))), Filters { age: None, ..all.clone() }),
            ("filter-reply", all.reply.map(|_| tr.msg("filter-reply-awaited")), Filters { reply: None, ..all.clone() }),
            ("filter-language", language, Filters { language: None, ..all.clone() }),
            (
                "reports-channel",
                all.channel.map(|c| tr.msg(channel_label(c))),
                Filters { channel: None, ..all.clone() },
            ),
            ("details-product", product, Filters { product: None, ..all.clone() }),
            ("reports-topic", theme, Filters { theme: None, ..all.clone() }),
            ("filter-tag", tag, Filters { tag: None, ..all.clone() }),
            ("filter-sort", all.sort.map(|_| tr.msg("filter-sort-recent")), Filters { sort: None, ..all.clone() }),
        ];
        self.chips = chips
            .into_iter()
            .filter_map(|(kind, value, rest)| {
                let value = value?;
                // Le tri n'est pas un filtre : sa pastille s'annonce « Revenir au tri par défaut ».
                let label = if kind == "filter-sort" {
                    tr.msg("filter-sort-reset")
                } else {
                    format!("{} {} {value}", tr.msg("filter-remove"), tr.msg(kind))
                };
                let lang = match all.language {
                    Some(LanguageFilter::Is(locale)) if kind == "filter-language" => Some(locale.as_str().to_owned()),
                    _ => None,
                };
                let href = format!("{}?view={}{}", self.base, self.view, rest.query());
                Some(Chip { kind, value, href, label, lang })
            })
            .collect();
        // Commandes « Filtrer par… » de la palette : chacune désigne un champ présent du panneau de filtres.
        if !self.priority_options.is_empty() {
            let fields = [
                (true, "filter-priority", "palette-filter-priority", "focus", "#priority-filter"),
                (true, "filter-assignee", "palette-filter-assignee", "focus", "#assignee-filter"),
                (true, "filter-older", "palette-filter-older", "focus", "#older-filter"),
                (true, "filter-reply", "palette-filter-reply", "focus", "#reply-filter"),
                (true, "filter-language", "palette-filter-language", "focus", "#language-filter"),
                (
                    !self.channel_options.is_empty(),
                    "filter-channel",
                    "palette-filter-channel",
                    "focus",
                    "#channel-filter",
                ),
                (
                    !self.product_options.is_empty(),
                    "filter-product",
                    "palette-filter-product",
                    "focus",
                    "#product-filter",
                ),
                (!self.theme_options.is_empty(), "filter-theme", "palette-filter-theme", "focus", "#theme-filter"),
                (true, "filter-sort", "palette-filter-sort", "focus", "#sort-filter"),
                (!self.tag_options.is_empty(), "filter-tag", "palette-filter-tag", "focus", "#tag-filter"),
                (!self.chips.is_empty(), "filter-clear", "filter-clear", "click", "#filter-clear"),
            ];
            let offered = fields.into_iter().filter(|(shown, ..)| *shown);
            self.nav.actions.extend(offered.map(|(_, id, label, run, target)| PaletteAction {
                id,
                label,
                run,
                target,
                key: None,
            }));
        }
    }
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

/// Même demande relue sans recharger la page (P1-T20c) : valeur de `HX-Location` vers l'adresse de
/// `conversation_location`. htmx relit la page et fusionne `#main` (morph) : les nœuds gardés gardent leur état (champ de
/// réponse, défilement, panneau ouvert, écouteurs des scripts) ; l'adresse est remplacée, l'historique n'empile rien.
pub(crate) fn conversation_refresh(headers: &HeaderMap, number: &str) -> Option<HeaderValue> {
    reread(conversation_location(headers, number)?.to_str().ok()?)
}

/// Accompagne `HX-Location` : les versions autour du geste, trouvée puis laissée. `waqf-htmx.js` ne donne la nouvelle au
/// brouillon en cours que s'il a été écrit sur la première, et que rien d'autre n'a changé la demande depuis (E17).
pub(crate) fn around(before: Version, after: Version) -> (&'static str, String) {
    ("X-Waqf-Version", format!("{} {}", before.get(), after.get()))
}

/// La même relecture, qui montre le bandeau du geste `done` et mène à la demande `next` (P1-T22f, module `done`).
/// `to` : le collègue à qui la demande est passée.
pub(crate) fn conversation_done(
    headers: &HeaderMap,
    number: &str,
    done: crate::done::Gesture,
    to: Option<AgentId>,
    next: Option<&str>,
) -> Option<HeaderValue> {
    let location = conversation_location(headers, number)?;
    let path = location.to_str().ok()?;
    let sep = if path.contains('?') { '&' } else { '?' };
    let to = to.map(|agent| format!("&vers={agent}")).unwrap_or_default();
    let next = next.map(|next| format!("&suite={next}")).unwrap_or_default();
    reread(&format!("{path}{sep}fait={}{to}{next}", done.as_str()))
}

fn reread(path: &str) -> Option<HeaderValue> {
    let value = serde_json::json!({
        "path": path, "target": "#main", "select": "#main", "swap": "outerMorph", "replace": path,
    });
    HeaderValue::from_str(&value.to_string()).ok()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Reread(Signed { principal, .. }, _): Reread,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (mut view, mut after) = (Some(InboxView::Unassigned), Some(None));
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            // Paramètre répété : même règle que les filtres (`FiltersRead`), une valeur illisible suffit à refuser.
            "view" => view = view.and(InboxView::parse(&value)),
            "after" => after = after.and(ConversationNumber::parse(&value, prefix).ok().map(Some)),
            _ => {}
        }
    }
    let read = FiltersRead::of(uri.query().unwrap_or_default());
    let (Some(view), Some(after), Some(tag)) = (view, after, read.tag) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Un filtre illisible est refusé : l'ignorer montrerait une liste non filtrée que l'agent croirait filtrée.
    let (Some(priority), Some(assignee), Some(age), Some(reply), Some(language), Some(channel), Some(sort)) =
        (read.priority, read.assignee, read.age, read.reply, read.language, read.channel, read.sort)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (Some(product), Some(theme)) = (read.product, read.theme) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let screen = match load_screen(
        &state,
        &principal,
        view,
        after,
        &Filters { tag, priority, assignee, age, reply, language, channel, product, theme, sort },
        None,
    )
    .await
    {
        Ok(screen) => screen,
        Err(code) => return code.into_response(),
    };
    let shortcuts = vec![
        ("j", "shortcut-next"),
        ("k", "shortcut-previous"),
        ("[", "shortcut-volet"),
        ("/", "go-search"),
        ("Ctrl K", "shortcut-palette"),
        ("?", "shortcut-help"),
    ];
    let speaks = screen.nav.speaks;
    let page = with_csrf(&state, &headers, |tr, csrf_token| {
        let mut screen = screen;
        screen.localise(&tr);
        render(&InboxPage { tr, csrf_token, screen, shortcuts })
    });
    speaking(speaks, page)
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

    /// Seul un aperçu coupé perd les étoiles d'un gras resté ouvert : ailleurs, elles sont ce que l'agent a écrit.
    #[test]
    fn ac_p1_t22_preview_drops_only_the_stars_of_a_cut_bold() {
        let limit = usize::from(limits::INBOX_PREVIEW_CHARS);
        let fill = |start: &str| format!("{start}{}", "a".repeat(limit - start.chars().count()));
        assert_eq!(reply_preview("2 ** 3").as_deref(), Some("2 ** 3"));
        assert_eq!(reply_preview(&fill("un **")), Some(fill("un **").replace("**", "")));
        assert_eq!(reply_preview(&fill("2 ** 3 ** ")), Some(fill("2 ** 3 ** ")));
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
