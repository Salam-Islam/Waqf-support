//! Page d'une conversation (P1-T8b), en lecture seule. Texte nouveau d'abord (P1-T6a), corps complet sous « Afficher
//! tout » ; le HTML d'un email s'ouvre à la demande dans une iframe isolée servie par `frame` (P1-T6c). Un `viewer` reçoit 404 pour une conversation sensible, comme pour un numéro inconnu ; la lecture
//! d'une conversation sensible est auditée avant l'affichage, et un audit impossible empêche l'affichage.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::Uri;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::authz::{can_admin, can_assign, can_reply, read_scope};
use domain::inbox::{InboxView, neutralize_bidi, utc_day};
use store::conversation::RepoError;
use store::inbox::{self, MessageRow, RecentRequest};
use store::tags::{CatalogueTag, TagState};

use crate::inbox::{PaletteAction, Screen, load_screen, view_visible};
use crate::session::signed_in;
use crate::{AppState, assets, i18n, render, with_csrf};

struct Message {
    id: String,
    /// Bouton « renvoyer » : seulement pour un envoi au résultat inconnu, et pour qui peut répondre (P1-T9c2).
    resend: bool,
    /// Bouton « annuler l'envoi » : sous une réponse en file, pour qui peut répondre, et seulement dans la fenêtre de
    /// 10 s (P1-T9c3) ; la valeur est le temps restant en millisecondes, que le script de la page utilise pour le retirer.
    cancel: Option<u64>,
    cancel_until_us: Option<i64>,
    /// Heure seule (UTC) : le jour est porté par le séparateur de jour ; `at` (infobulle) est complet.
    shown: String,
    /// Séparateur de jour à afficher avant ce message, s'il est le premier de son jour (UTC) : chaîne vide pour
    /// aujourd'hui (le gabarit écrit « Aujourd'hui »), sinon la date ISO.
    day: Option<String>,
    at: String,
    /// Date ISO 8601 (UTC) de l'attribut `datetime`.
    datetime: Option<String>,
    inbound: bool,
    author: String,
    from_address: String,
    body: String,
    new_text: Option<String>,
    has_html: bool,
    /// Clé du libellé d'une réponse de l'agent : en file, envoyée ou en échec.
    delivery: Option<&'static str>,
    /// Échec ou résultat inconnu : style de danger.
    delivery_failed: bool,
    warnings: Vec<&'static str>,
}

impl Message {
    fn of(row: MessageRow) -> Self {
        let suspicion = |reason: &str| row.suspicion.iter().any(|s| s == reason);
        let warnings = [
            (row.sender_mismatch, "warn-sender-mismatch"),
            (row.attached_unverified, "warn-unverified-attach"),
            (suspicion("dmarc_not_pass"), "warn-dmarc"),
            (suspicion("ambiguous_from"), "warn-ambiguous-from"),
            (suspicion("display_name_impersonation"), "warn-impersonation"),
            (row.from_junk, "warn-from-junk"),
        ];
        Self {
            id: row.id,
            resend: false,
            cancel: None,
            cancel_until_us: row.cancel_until_us,
            datetime: crate::inbox::iso_minute(&row.at),
            shown: row.at.get(11..).unwrap_or_default().to_owned(),
            day: None,
            at: row.at,
            delivery_failed: matches!(row.delivery.as_str(), "failed" | "unknown"),
            inbound: row.kind == "inbound",
            author: neutralize_bidi(row.author_name.as_deref().unwrap_or_default()),
            from_address: neutralize_bidi(row.from_address.as_deref().unwrap_or_default()),
            body: row.body,
            new_text: row.new_text,
            has_html: row.has_html,
            delivery: match row.delivery.as_str() {
                "queued" => Some("reply-queued"),
                "sent" => Some("reply-sent"),
                "failed" => Some("reply-failed"),
                "unknown" => Some("reply-unknown"),
                "cancelled" => Some("reply-cancelled"),
                _ => None,
            },
            warnings: warnings.into_iter().filter(|(on, _)| *on).map(|(_, key)| key).collect(),
        }
    }
}

#[derive(Template)]
#[template(path = "conversation.html")]
struct ConversationPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    screen: Screen,
    number: String,
    subject: String,
    contact: String,
    email: String,
    status: &'static str,
    /// Le statut n'est affiché en en-tête que s'il n'est pas « ouverte ».
    open: bool,
    sensitive: bool,
    /// Assignation et priorité en lecture seule, pour qui ne peut pas les modifier.
    assignee_name: String,
    priority: &'static str,
    messages: Vec<Message>,
    older: i64,
    /// Formulaire de réponse : seulement pour qui peut répondre (P1-T9a), avec la version lue.
    reply_version: Option<i64>,
    /// L'adresse affichée dans le formulaire est vérifiée (sinon avertissement).
    email_verified: bool,
    /// Tri (statut, assignation, priorité) : seulement pour qui traite les conversations (P1-T11a).
    triage: Option<Triage>,
    /// Étiquettes de la demande, et celles qu'on peut encore ajouter (actives, pas déjà posées ; vide pour un lecteur).
    tags: Vec<TagChip>,
    addable: Vec<TagChip>,
    /// Autres demandes du même contact (panneau de détails).
    recent: Vec<Recent>,
    /// Raccourcis de la page, pour l'aide : (touche, clé de traduction).
    shortcuts: Vec<(&'static str, &'static str)>,
}

/// Étiquette affichée : libellé dans la langue de l'agent et couleur du catalogue.
struct TagChip {
    id: String,
    label: String,
    color: String,
}

/// Libellé de l'étiquette dans la langue de l'agent (français par défaut).
pub(crate) fn tag_label(tag: &CatalogueTag, lang: &str) -> String {
    match lang {
        "ar" => tag.labels.ar(),
        "en" => tag.labels.en(),
        _ => tag.labels.fr(),
    }
    .to_owned()
}

fn tag_chip(tag: &CatalogueTag, lang: &str) -> TagChip {
    TagChip { id: tag.id.as_uuid().to_string(), label: tag_label(tag, lang), color: tag.color.as_str().to_owned() }
}

/// Autre demande du contact : le sujet est absent pour une conversation sensible (« Sensible » est affiché à la place).
struct Recent {
    number: String,
    subject: Option<String>,
    status: &'static str,
}

struct Triage {
    version: i64,
    /// Actions de statut de l'en-tête : (valeur du formulaire, libellé, classe du bouton), au plus deux.
    head: Vec<(&'static str, &'static str, &'static str)>,
    /// Les autres actions de statut possibles, sous « Autres actions ».
    more: Vec<(&'static str, &'static str)>,
    priority: String,
    priorities: [(&'static str, &'static str); 4],
    assignee: Option<String>,
    /// Réassigner est possible : sur une demande sensible, seulement pour un admin (le domaine refuse sinon).
    reassign: bool,
    /// L'agent connecté : « Me l'assigner » (même route, sa propre identité).
    me: String,
    agents: Vec<(String, String)>,
}

/// Actions de statut offertes depuis un statut (la table d'états en refuse d'autres : le serveur décide). Sur une demande
/// sensible, le spam est réservé à l'admin ; « pas un spam » ne s'offre qu'à lui (audit G6).
fn status_actions(status: &str, sensitive: bool, admin: bool) -> Vec<(&'static str, &'static str)> {
    let all = [
        ("resolve", "action-resolve", ["open", "pending", "snoozed"]),
        ("reopen", "action-reopen", ["resolved", "", ""]),
        ("snooze", "action-snooze", ["open", "pending", ""]),
        ("unsnooze", "action-unsnooze", ["snoozed", "", ""]),
        ("spam", "action-spam", ["open", "pending", "snoozed"]),
        ("not-spam", "action-not-spam", ["spam", "", ""]),
    ];
    let offered = |value: &str| match value {
        "spam" => admin || !sensitive,
        "not-spam" => admin,
        _ => true,
    };
    all.into_iter()
        .filter(|(value, _, from)| from.contains(&status) && offered(value))
        .map(|(value, key, _)| (value, key))
        .collect()
}

pub(crate) fn priority_key(priority: &str) -> Option<&'static str> {
    Some(match priority {
        "low" => "priority-low",
        "normal" => "priority-normal",
        "high" => "priority-high",
        "urgent" => "priority-urgent",
        _ => return None,
    })
}

/// Vue de la liste affichée à côté de la conversation : `?view=`, sinon « Toutes ouvertes » (valeur absente, inconnue ou
/// réservée à un rôle qui ne la lit pas).
fn list_view(uri: &Uri, scope: domain::authz::ReadScope) -> InboxView {
    let asked = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "view")
        .and_then(|(_, value)| InboxView::parse(&value));
    asked.filter(|view| view_visible(scope, view)).unwrap_or(InboxView::Open)
}

pub(crate) async fn page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(number): Path<String>,
    uri: Uri,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "conversation : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let found = async {
        let mut conn = state.pool.acquire().await?;
        let page = inbox::conversation(&mut conn, number, read_scope(&principal), principal.agent()).await?;
        if let Some(page) = page.as_ref().filter(|p| p.head.sensitive) {
            crate::audit_sensitive_view_once(&state, &mut conn, principal.agent(), &page.head.id).await?;
        }
        let agents =
            if can_assign(&principal).is_ok() { store::agents::assignable(&mut conn).await? } else { Vec::new() };
        let recent = match page.as_ref() {
            Some(page) => {
                inbox::recent_requests(&mut conn, &page.head.id, read_scope(&principal), principal.agent()).await?
            }
            None => Vec::new(),
        };
        // Catalogue et étiquettes posées : lus seulement pour une demande trouvée dans le périmètre de lecture.
        let (catalogue, posed) = match page.as_ref() {
            Some(page) => {
                let catalogue = store::tags::list(&mut conn).await.map_err(|error| {
                    tracing::error!(%error, "conversation : catalogue des étiquettes illisible");
                    RepoError::Corrupt
                })?;
                (catalogue, inbox::conversation_tags(&mut conn, &page.head.id).await?)
            }
            None => (Vec::new(), Vec::new()),
        };
        Ok::<_, RepoError>(page.map(|page| (page, agents, recent, catalogue, posed)))
    };
    let (page, agents, recent, catalogue, posed) = match found.await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "conversation illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let head = page.head;
    let (number, older) = (number.to_text(prefix), page.older);
    let subject = neutralize_bidi(&head.subject);
    let email = neutralize_bidi(head.contact_email.as_deref().unwrap_or_default());
    let name = neutralize_bidi(head.contact_name.as_deref().unwrap_or_default());
    let contact = if name.trim().is_empty() { email.clone() } else { name };
    let Some(status) = crate::inbox::status_key(&head.status) else {
        tracing::error!("conversation : statut incohérent en base");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let (sensitive, email_verified) = (head.sensitive, head.contact_email_verified);
    let triage = can_assign(&principal).ok().and_then(|_| {
        priority_key(&head.priority)?;
        let priorities = ["low", "normal", "high", "urgent"].map(|p| (p, priority_key(p).unwrap_or("priority-normal")));
        // En-tête : l'action neutre (reporter ou réveiller), puis l'action principale (résoudre ou rouvrir).
        let admin = can_admin(&principal).is_ok();
        let actions = status_actions(&head.status, head.sensitive, admin);
        let class_of = |value: &str| match value {
            "snooze" | "unsnooze" => Some((0, "icon-button")),
            "resolve" | "reopen" => Some((1, "button-dark")),
            _ => None,
        };
        let mut top: Vec<_> =
            actions.iter().filter_map(|(v, k)| class_of(v).map(|(order, class)| (order, *v, *k, class))).collect();
        top.sort_by_key(|(order, ..)| *order);
        let top: Vec<_> = top.into_iter().map(|(_, value, key, class)| (value, key, class)).collect();
        Some(Triage {
            version: head.version,
            more: actions.iter().filter(|(value, _)| !top.iter().any(|(shown, ..)| shown == value)).copied().collect(),
            head: top,
            me: principal.agent().to_string(),
            priority: head.priority.clone(),
            priorities,
            assignee: head.assignee_id.clone(),
            reassign: admin || !head.sensitive,
            agents: agents.into_iter().map(|a| (a.id, neutralize_bidi(&a.display_name))).collect(),
        })
    });
    let can_triage = triage.is_some();
    let resolvable = triage.as_ref().is_some_and(|t| t.head.iter().any(|(value, ..)| *value == "resolve"));
    let me = can_reply(&principal).ok().map(|cap| cap.agent().to_string());
    let reply_version = me.as_ref().map(|_| head.version);
    let can = reply_version.is_some();
    // Une action de statut est offerte (en-tête ou « Autres actions ») : la commande de la palette en dépend.
    let offers = |value: &str| {
        triage
            .as_ref()
            .is_some_and(|t| t.head.iter().any(|(v, ..)| *v == value) || t.more.iter().any(|(v, _)| *v == value))
    };
    let snoozable = offers("snooze") || offers("unsnooze");
    // Le sélecteur d'ajout n'existe que s'il reste une étiquette active à poser : la commande en dépend.
    let can_tag = can_triage && catalogue.iter().any(|t| t.state == TagState::Active && !posed.contains(&t.id));
    let shortcuts = [
        (can, "r", "shortcut-reply"),
        (triage.is_some(), "a", "shortcut-assign"),
        (resolvable, "e", "shortcut-resolve"),
        (snoozable, "z", "shortcut-snooze"),
        (triage.is_some(), "p", "shortcut-priority"),
        (can_tag, "t", "shortcut-tag"),
        (true, "Ctrl K", "shortcut-palette"),
        (true, "?", "shortcut-help"),
    ];
    let shortcuts = shortcuts.into_iter().filter(|(on, ..)| *on).map(|(_, key, label)| (key, label)).collect();
    let assignable = triage.as_ref().is_some_and(|t| t.assignee.is_none());
    let actions = [
        (can, "reply", "palette-reply", "focus", "#reply-body", Some("r")),
        (triage.is_some(), "assign", "palette-assign", "focus", "#triage-assignee", Some("a")),
        (assignable, "assign-me", "triage-assign-me", "click", "#assign-me", None),
        (offers("snooze"), "snooze", "action-snooze", "click", "#status-snooze", Some("z")),
        (offers("unsnooze"), "unsnooze", "action-unsnooze", "click", "#status-unsnooze", Some("z")),
        (offers("resolve"), "resolve", "action-resolve", "click", "#status-resolve", Some("e")),
        (offers("reopen"), "reopen", "action-reopen", "click", "#status-reopen", None),
        (triage.is_some(), "priority", "triage-priority", "focus", "#triage-priority", Some("p")),
        (can_tag, "tag", "palette-tag", "focus", "#triage-tag", Some("t")),
        (offers("spam"), "spam", "action-spam", "click", "#status-spam", None),
        (true, "shortcuts", "shortcuts-open", "click", "#shortcuts-open", Some("?")),
    ];
    let actions: Vec<_> = actions
        .into_iter()
        .filter(|(on, ..)| *on)
        .map(|(_, id, label, run, target, key)| PaletteAction { id, label, run, target, key })
        .collect();
    let now = state.clock.now();
    let today = utc_day(now.as_unix_micros());
    let mut previous_day = None;
    let messages = page
        .messages
        .into_iter()
        .map(|row| {
            let day = utc_day(row.at_us);
            // Seul l'auteur d'une réponse peut l'annuler (F-MAIL-OUT-4) : le bouton n'est offert qu'à lui.
            let own = me.is_some() && row.author_agent_id == me;
            let mut message = Message::of(row);
            let date = || message.at.get(..10).unwrap_or_default().to_owned();
            message.day = (previous_day != Some(day)).then(|| if day == today { String::new() } else { date() });
            previous_day = Some(day);
            message.resend = can && message.delivery == Some("reply-unknown");
            let left_us = message.cancel_until_us.map(|until| until.saturating_sub(now.as_unix_micros()));
            message.cancel = left_us.filter(|left| own && *left > 0).and_then(|left| u64::try_from(left / 1_000).ok());
            message
        })
        .collect();
    let mut screen =
        match load_screen(&state, &principal, list_view(&uri, read_scope(&principal)), None, None, Some(&number)).await
        {
            Ok(screen) => screen,
            Err(code) => return code.into_response(),
        };
    screen.actions = actions;
    let recent = recent.into_iter().filter_map(|r| recent_request(r, prefix)).collect();
    with_csrf(&state, &headers, |tr, csrf_token| {
        let lang = tr.lang().to_owned();
        let tags = catalogue.iter().filter(|t| posed.contains(&t.id)).map(|t| tag_chip(t, &lang)).collect();
        let addable = catalogue
            .iter()
            .filter(|t| t.state == TagState::Active && !posed.contains(&t.id))
            .map(|t| tag_chip(t, &lang))
            .collect();
        let view = ConversationPage {
            tr,
            tags,
            addable: if can_triage { addable } else { Vec::new() },
            csrf_token,
            screen,
            assignee_name: neutralize_bidi(head.assignee_name.as_deref().unwrap_or_default()),
            priority: priority_key(&head.priority).unwrap_or("priority-normal"),
            open: head.status == "open",
            recent,
            number,
            subject,
            contact,
            email,
            status,
            sensitive,
            messages,
            older,
            reply_version,
            email_verified,
            triage,
            shortcuts,
        };
        render(&view)
    })
}

fn recent_request(row: RecentRequest, prefix: &domain::ConversationPrefix) -> Option<Recent> {
    let number = ConversationNumber::new(u64::try_from(row.number).ok()?).ok()?.to_text(prefix);
    let subject = row.subject.filter(|_| !row.sensitive).map(|s| neutralize_bidi(&s));
    Some(Recent { number, subject, status: crate::inbox::status_key(&row.status)? })
}
