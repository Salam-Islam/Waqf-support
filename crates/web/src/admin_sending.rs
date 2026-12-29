//! Page `/admin/sending` (P2-T37b, F-ADMIN-1) : ce que l'outil envoie par email. Réponses, accusés de réception et email canari
//! s'y règlent sans redémarrer ; jamais enregistrés, ils suivent la configuration du serveur. Envoyer plus est au propriétaire
//! (D20) ; envoyer moins, à un administrateur aussi.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::outgoing::{Lock, Outgoing, Sending};
use store::conversation::RepoError;
use store::mailboxes::{self, Gaps, MailboxError};
use store::service_settings::{SaveError, Saved, Waiting, save_outgoing, waiting};

use crate::admin_settings::{field, internal};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

#[derive(Clone, Copy)]
enum Notice {
    Saved,
    Unchanged,
    Stale,
    OwnerOnly,
    Locked,
    /// Aucun état choisi.
    Mode,
}

impl Notice {
    const fn key(self) -> &'static str {
        match self {
            Self::Saved => "settings-saved",
            Self::Unchanged => "settings-unchanged",
            Self::Stale => "settings-stale",
            Self::OwnerOnly => "sending-owner",
            Self::Locked => "sending-locked",
            Self::Mode => "sending-mode",
        }
    }

    const fn is_error(self) -> bool {
        !matches!(self, Self::Saved | Self::Unchanged)
    }
}

#[derive(Template)]
#[template(path = "admin_sending.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    owner: bool,
    version: i64,
    /// Ce qui est demandé, montré dans le formulaire.
    wanted: Outgoing,
    /// Ce qui part vraiment.
    now: Outgoing,
    lock: Option<Lock>,
    /// Décidé pour une autre adresse : l'envoi attend une confirmation.
    elsewhere: bool,
    waiting: Waiting,
    gaps: Vec<Gaps>,
}

impl Page<'_> {
    /// Pourquoi rien ne part, ou ne peut partir.
    fn held(&self) -> Option<&'static str> {
        match self.lock {
            Some(Lock::Server) => Some("sending-lock-server"),
            Some(Lock::Secrets) => Some("sending-lock-secrets"),
            Some(Lock::ReplyKey) => Some("sending-lock-reply-key"),
            None => self.elsewhere.then_some("sending-elsewhere"),
        }
    }

    /// Ce choix enverrait-il plus, pour quelqu'un qui n'en a pas le droit, ou malgré un verrou ?
    fn is_closed(&self, mode: &Sending) -> bool {
        self.lock.is_some() && *mode != Sending::Off || !self.owner && *mode > self.now.sending
    }

    fn is_canary_closed(&self) -> bool {
        self.lock.is_some_and(|lock| !lock.allows_canary()) || !self.owner && !self.now.canary
    }
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Mailbox(#[from] MailboxError),
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    notice: Option<Notice>,
) -> Response {
    let read = async {
        state.service.reload(&state.pool).await?;
        let mut waiting = waiting(&state.pool, state.clock.now()).await?;
        if state.service.serves_team() {
            waiting.notices = 0; // Elles partent déjà.
        }
        Ok::<_, ReadError>((waiting, mailboxes::gaps(&state.pool).await?))
    };
    let (waiting, gaps) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let (decided, version) = state.service.decided();
    let ground = state.service.ground();
    let (now, elsewhere) = (state.service.outgoing(), ground.is_some_and(|g| g.is_elsewhere(decided.as_ref())));
    // Sans rien savoir du serveur, ce processus n'envoie rien.
    let lock = ground.map_or(Some(Lock::Server), |ground| ground.lock);
    let wanted = decided.filter(|_| elsewhere && lock.is_none()).map_or(now, |decided| decided.outgoing);
    let owner = can_change_sensitive_settings(principal).is_ok();
    let mut res = with_nav(state, headers, principal, "/admin/sending", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, notice, owner, version, wanted, now, lock, elsewhere, waiting, gaps })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    show(&state, &headers, &principal, StatusCode::OK, None).await
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let owner = can_change_sensitive_settings(&principal).ok();
    let Some(sending) = Sending::parse(&field(&form, "sending")) else {
        return show(&state, &headers, &principal, StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Mode)).await;
    };
    let new = Outgoing { sending, canary: !field(&form, "canary").is_empty() };
    let seen = field(&form, "version").parse().unwrap_or(-1);
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_outgoing(&mut conn, (&cap, owner.as_ref()), &state.service, new, seen).await
    };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(SaveError::OwnerOnly) => (StatusCode::FORBIDDEN, Notice::OwnerOnly),
        Err(SaveError::Locked) => (StatusCode::UNPROCESSABLE_ENTITY, Notice::Locked),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice)).await
}
