//! Page `/c/{numéro}/contact` (P1-T16d, SPEC F-CONTACT-1, D2) : corriger le nom, la langue, la mosquée liée et les notes de la
//! personne d'une demande. Un champ renvoyé tel que montré garde sa valeur en base, même venue d'un email et hors des règles
//! d'une saisie. `store::contact_card::edit` relit tout sous verrou.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_edit_contact};
use domain::contact_card::{CardEdit, ContactNotes, Field, MosqueRef};
use domain::display_name::DisplayName;
use domain::inbox::neutralize_bidi;
use domain::{ContactId, ConversationNumber, Locale};
use store::contact_card::{self, CardError, ContactCard};
use store::conversation::RepoError;

use crate::admin_tags::field;
use crate::conversation_page::{LANGUAGES, known_language};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Les quatre champs, tels que la page les montre ou les reçoit.
#[derive(Clone, PartialEq, Eq)]
struct Typed {
    name: String,
    language: String,
    mosque: String,
    notes: String,
}

/// Pourquoi rien n'a été enregistré, et le champ à corriger s'il y en a un.
#[derive(Clone, Copy)]
struct Refusal {
    status: StatusCode,
    message: &'static str,
    field: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "contact_card.html")]
struct CardPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    number: String,
    contact: String,
    revision: String,
    typed: Typed,
    /// (code, nom) : les langues de l'outil, et celle de la fiche si elle n'en est pas.
    languages: Vec<(String, String)>,
    refusal: Option<Refusal>,
}

impl CardPage<'_> {
    fn wrong(&self, field: &str) -> bool {
        self.refusal.is_some_and(|refusal| refusal.field == Some(field))
    }

    fn stale(&self) -> bool {
        self.refusal.is_some_and(|refusal| refusal.message == "card-stale")
    }
}

/// Un texte de plusieurs lignes sans contrôle qui retourne l'affichage ; les retours à la ligne restent.
pub(crate) fn neutralized_lines(text: &str) -> String {
    text.lines().map(neutralize_bidi).collect::<Vec<_>>().join("\n")
}

fn shown(card: &ContactCard) -> Typed {
    let line = |text: &Option<String>| neutralize_bidi(text.as_deref().unwrap_or_default()).trim().to_owned();
    Typed {
        name: line(&card.name),
        language: card.language.clone().unwrap_or_default(),
        mosque: line(&card.mosque),
        notes: neutralized_lines(card.notes.as_deref().unwrap_or_default()).trim().to_owned(),
    }
}

fn received(form: &[u8]) -> Typed {
    let text = |name| field(form, name).trim().to_owned();
    // Le navigateur envoie les retours à la ligne en `\r\n`.
    Typed {
        name: text("name"),
        language: text("language"),
        mosque: text("mosque"),
        notes: text("notes").replace("\r\n", "\n"),
    }
}

fn changed<T, E>(typed: &str, shown: &str, parse: impl Fn(&str) -> Result<T, E>) -> Result<Field<T>, E> {
    if typed == shown {
        return Ok(Field::Keep);
    }
    if typed.is_empty() { Ok(Field::Clear) } else { parse(typed).map(Field::Set) }
}

/// Ce que l'agent a changé, ou le premier champ refusé.
fn parsed(typed: &Typed, shown: &Typed) -> Result<CardEdit, Refusal> {
    let wrong = |field, message| Refusal { status: StatusCode::UNPROCESSABLE_ENTITY, message, field: Some(field) };
    let language = |code: &str| known_language(code).and_then(|(code, _)| Locale::parse(code).ok()).ok_or(());
    Ok(CardEdit {
        name: changed(&typed.name, &shown.name, DisplayName::parse).map_err(|_| wrong("name", "card-name-bad"))?,
        language: changed(&typed.language, &shown.language, language)
            .map_err(|()| wrong("language", "card-language-bad"))?,
        mosque: changed(&typed.mosque, &shown.mosque, MosqueRef::parse)
            .map_err(|_| wrong("mosque", "card-mosque-bad"))?,
        notes: changed(&typed.notes, &shown.notes, ContactNotes::parse)
            .map_err(|_| wrong("notes", "card-notes-bad"))?,
    })
}

fn failure(error: &CardError) -> Response {
    tracing::error!(%error, "fiche contact : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// La page. `seen` : la fiche que le formulaire porte, celle que l'agent a lue, pour qu'un nouvel envoi reste refusé si elle a changé.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    number: ConversationNumber,
    seen: (ContactId, String),
    typed: Typed,
    refusal: Option<Refusal>,
) -> Response {
    let mut languages: Vec<(String, String)> =
        LANGUAGES.iter().map(|(code, name)| ((*code).to_owned(), (*name).to_owned())).collect();
    if known_language(&typed.language).is_none()
        && let Ok(other) = Locale::parse(&typed.language)
    {
        languages.push((other.to_string(), other.to_string().to_uppercase()));
    }
    let mut res = with_nav(state, headers, principal, "", |tr, csrf_token, nav| {
        render(&CardPage {
            tr,
            nav,
            csrf_token,
            number: number.to_text(&state.settings.conversation_prefix),
            contact: seen.0.to_string(),
            revision: seen.1,
            typed,
            languages,
            refusal,
        })
    })
    .await;
    if let Some(refusal) = refusal.filter(|_| res.status().is_success()) {
        *res.status_mut() = refusal.status;
    }
    res
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let Ok(cap) = can_edit_contact(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(number) = ConversationNumber::parse(&number, &state.settings.conversation_prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let card = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        contact_card::read(&mut conn, &cap, number).await
    };
    match card.await {
        Ok(card) => {
            let typed = shown(&card);
            show(&state, &headers, &principal, number, (card.contact, card.revision), typed, None).await
        }
        Err(CardError::Gone) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => failure(&error),
    }
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_edit_contact(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(contact) = ContactId::parse(&field(&form, "contact")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (revision, typed) = (field(&form, "revision"), received(&form));
    let saved = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        let card = contact_card::read(&mut conn, &cap, number).await?;
        // Avant de lire les champs : comparés à une autre fiche que celle de la page, ils ne diraient rien.
        if (card.contact, card.revision.as_str()) != (contact, revision.as_str()) {
            return Err(CardError::Stale);
        }
        match parsed(&typed, &shown(&card)) {
            Ok(edit) => contact_card::edit(&mut conn, &cap, number, (contact, &revision), &edit, state.clock.now())
                .await
                .map(|_| None),
            Err(refusal) => Ok(Some(refusal)),
        }
    };
    let conflict = |message| Refusal { status: StatusCode::CONFLICT, message, field: None };
    let refusal = match saved.await {
        Ok(None) => {
            return no_store([("HX-Redirect", format!("/c/{}?fiche=edited", number.to_text(prefix)))].into_response());
        }
        Ok(Some(refusal)) => refusal,
        Err(CardError::Stale) => conflict("card-stale"),
        Err(CardError::Busy) => conflict("card-busy"),
        Err(CardError::Gone) => return StatusCode::NOT_FOUND.into_response(),
        Err(CardError::Denied) => return StatusCode::FORBIDDEN.into_response(),
        Err(error) => return failure(&error),
    };
    show(&state, &headers, &principal, number, (contact, revision), typed, Some(refusal)).await
}
