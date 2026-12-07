//! Page d'une conversation (P1-T8b), en lecture seule. Texte nouveau d'abord (P1-T6a), corps complet sous « Afficher
//! tout » ; le HTML d'un email s'ouvre à la demande dans une iframe isolée servie par `frame` (P1-T6c). Un `viewer` reçoit 404 pour une conversation sensible, comme pour un numéro inconnu ; la lecture
//! d'une conversation sensible est auditée avant l'affichage, et un audit impossible empêche l'affichage.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::authz::{can_assign, can_reply, read_scope};
use domain::inbox::neutralize_bidi;
use store::conversation::RepoError;
use store::inbox::{self, MessageRow};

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
            at: row.at,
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
    number: String,
    subject: String,
    contact: String,
    email: String,
    status: &'static str,
    sensitive: bool,
    messages: Vec<Message>,
    older: i64,
    /// Formulaire de réponse : seulement pour qui peut répondre (P1-T9a), avec la version lue.
    reply_version: Option<i64>,
    /// L'adresse affichée dans le formulaire est vérifiée (sinon avertissement).
    email_verified: bool,
    /// Tri (statut, assignation, priorité) : seulement pour qui traite les conversations (P1-T11a).
    triage: Option<Triage>,
    /// Raccourcis de la page, pour l'aide : (touche, clé de traduction).
    shortcuts: Vec<(&'static str, &'static str)>,
}

struct Triage {
    version: i64,
    /// Actions de statut possibles depuis le statut actuel : (valeur du formulaire, libellé).
    actions: Vec<(&'static str, &'static str)>,
    priority: String,
    priorities: [(&'static str, &'static str); 4],
    assignee: Option<String>,
    agents: Vec<(String, String)>,
}

/// Actions de statut offertes depuis un statut (la table d'états en refuse d'autres : le serveur décide).
fn status_actions(status: &str) -> Vec<(&'static str, &'static str)> {
    let all = [
        ("resolve", "action-resolve", ["open", "pending", "snoozed"]),
        ("reopen", "action-reopen", ["resolved", "", ""]),
        ("snooze", "action-snooze", ["open", "pending", ""]),
        ("unsnooze", "action-unsnooze", ["snoozed", "", ""]),
        ("spam", "action-spam", ["open", "pending", "snoozed"]),
    ];
    all.into_iter().filter(|(_, _, from)| from.contains(&status)).map(|(value, key, _)| (value, key)).collect()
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

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap, Path(number): Path<String>) -> Response {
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
        let page = inbox::conversation(&mut conn, number, read_scope(&principal)).await?;
        if let Some(page) = page.as_ref().filter(|p| p.head.sensitive) {
            inbox::audit_sensitive_view(&mut conn, principal.agent(), &page.head.id).await?;
        }
        let agents =
            if can_assign(&principal).is_ok() { store::agents::assignable(&mut conn).await? } else { Vec::new() };
        Ok::<_, RepoError>(page.map(|page| (page, agents)))
    };
    let (page, agents) = match found.await {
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
    let contact = neutralize_bidi(head.contact_name.as_deref().unwrap_or_default());
    let email = neutralize_bidi(head.contact_email.as_deref().unwrap_or_default());
    let Some(status) = crate::inbox::status_key(&head.status) else {
        tracing::error!("conversation : statut incohérent en base");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let (sensitive, email_verified) = (head.sensitive, head.contact_email_verified);
    let triage = can_assign(&principal).ok().and_then(|_| {
        priority_key(&head.priority)?;
        let priorities = ["low", "normal", "high", "urgent"].map(|p| (p, priority_key(p).unwrap_or("priority-normal")));
        Some(Triage {
            version: head.version,
            actions: status_actions(&head.status),
            priority: head.priority.clone(),
            priorities,
            assignee: head.assignee_id.clone(),
            agents: agents.into_iter().map(|a| (a.id, neutralize_bidi(&a.display_name))).collect(),
        })
    });
    let resolvable = triage.as_ref().is_some_and(|t| t.actions.iter().any(|(value, _)| *value == "resolve"));
    let me = can_reply(&principal).ok().map(|cap| cap.agent().to_string());
    let reply_version = me.as_ref().map(|_| head.version);
    let can = reply_version.is_some();
    let shortcuts = [
        (can, "r", "shortcut-reply"),
        (triage.is_some(), "a", "shortcut-assign"),
        (resolvable, "e", "shortcut-resolve"),
        (true, "?", "shortcut-help"),
    ];
    let shortcuts = shortcuts.into_iter().filter(|(on, ..)| *on).map(|(_, key, label)| (key, label)).collect();
    let now = state.clock.now();
    let messages = page
        .messages
        .into_iter()
        .map(|row| {
            // Seul l'auteur d'une réponse peut l'annuler (F-MAIL-OUT-4) : le bouton n'est offert qu'à lui.
            let own = me.is_some() && row.author_agent_id == me;
            let mut message = Message::of(row);
            message.resend = can && message.delivery == Some("reply-unknown");
            let left_us = message.cancel_until_us.map(|until| until.saturating_sub(now.as_unix_micros()));
            message.cancel = left_us.filter(|left| own && *left > 0).and_then(|left| u64::try_from(left / 1_000).ok());
            message
        })
        .collect();
    with_csrf(&state, &headers, |tr, csrf_token| {
        let view = ConversationPage {
            tr,
            csrf_token,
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
