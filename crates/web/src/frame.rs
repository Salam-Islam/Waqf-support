//! HTML d'un email dans une iframe isolée (P1-T6c, EMAIL §6, plan P1-T6 D1 et D3) : `GET /c/WS-n/m/{message}/html`.
//! Réservé à un agent connecté, message vérifié dans la conversation. Le HTML stocké est nettoyé de nouveau avec la règle en vigueur. CSP propre, avec `sandbox` : enfermé même ouvert hors de l'iframe.

use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use mail::html::{Sanitized, sanitize_apart};
use store::conversation::RepoError;
use store::inbox;

use crate::AppState;
use crate::session::Signed;

/// CSP exacte de cette route (plan P1-T6, ajout 2 de l'architecte au point D3).
pub(crate) const FRAME_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; \
     base-uri 'none'; frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox";

/// Marque une réponse qui porte sa propre CSP et sa politique de Referer : `security_headers` ne les remplace pas.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OwnPolicy;

pub(crate) async fn html(
    State(state): State<AppState>,
    _: Signed,
    Path((number, message)): Path<(String, String)>,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (Ok(number), Ok(message)) = (ConversationNumber::parse(&number, prefix), uuid::Uuid::try_parse(&message))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let found = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        inbox::message_html(&mut conn, number, &message.to_string()).await
    };
    let html = match found.await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "html d'un message illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let html = match sanitize_apart(html).await {
        Ok(Sanitized::Clean { html, .. }) => html,
        Ok(Sanitized::TooLarge) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "html d'un message non nettoyé");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Un email mis en page a une largeur fixe, sur plusieurs tableaux emboîtés : dans un cadre étroit, il faudrait le faire glisser,
    // et un email en arabe, aligné à droite, paraîtrait vide. Une largeur en pourcentage est gardée ; dans une cellule, un mot
    // reste entier, sinon les colonnes étroites se liraient lettre par lettre (sauf une longue adresse : `breakable`) ; les titres sont donc plus petits, pour y tenir.
    // Au téléphone, les grandes marges intérieures d'une cellule prendraient la place du texte ; une marge nulle le reste.
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\">\
         <style>body{{overflow-wrap:anywhere}}pre{{white-space:pre-wrap}}table{{max-width:100%}}\
         @media(max-width:40rem){{:is(table,td,th,div,p):not([width$='%'],[style^='width:100%'],[style*=';width:100%']){{width:auto!important}}\
         td,th{{overflow-wrap:break-word}}h1{{font-size:1.5rem}}h2{{font-size:1.25rem}}}}\
         @media(max-width:24rem){{:is(td,th)[style*='padding']:not([style$='padding:0'],[style*='padding:0;'],[style$='padding:0px'],[style*='padding:0px;']){{padding-inline:.5rem!important}}}}</style></head>\
         <body dir=\"auto\" style=\"font-family: system-ui, sans-serif\">{}</body></html>",
        breakable(html.as_str())
    );
    document(body)
}

/// Au-delà de `LONG_WORD` caractères sans espace, ce n'est plus un mot mais une adresse ou un code : coupure permise tous les
/// `WORD_PIECE` caractères. Sans elle, une adresse écrite dans une cellule élargit tout le tableau, coupé à droite du cadre.
const LONG_WORD: usize = 30;
const WORD_PIECE: usize = 10;

/// Le HTML nettoyé, où un très long mot peut passer à la ligne (`<wbr>`, que la copie du texte ignore). Seul le texte change,
/// jamais une balise ni un attribut.
fn breakable(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut word = String::new();
    let mut tag = false;
    for c in html.chars() {
        if tag {
            out.push(c);
            // Le nettoyage écrit `&gt;` dans un attribut : le premier `>` ferme la balise.
            tag = c != '>';
        } else if c == '<' || c.is_whitespace() {
            push_word(&mut out, &word);
            word.clear();
            out.push(c);
            tag = c == '<';
        } else {
            word.push(c);
        }
    }
    push_word(&mut out, &word);
    out
}

fn push_word(out: &mut String, word: &str) {
    // Une espace insécable sépare aussi deux mots ; le nettoyage l'écrit toujours en entité.
    for (at, word) in word.split("&nbsp;").enumerate() {
        if at > 0 {
            out.push_str("&nbsp;");
        }
        if word.chars().count() <= LONG_WORD {
            out.push_str(word);
            continue;
        }
        // Coupé seulement entre deux caractères ASCII, hors d'une entité : des lettres arabes liées ou un emoji composé restent entiers.
        let (mut piece, mut entity, mut after_ascii) = (0, false, false);
        for c in word.chars() {
            if piece >= WORD_PIECE && !entity && after_ascii && c.is_ascii() {
                out.push_str("<wbr>");
                piece = 0;
            }
            out.push(c);
            entity = c == '&' || (entity && c != ';');
            after_ascii = c.is_ascii();
            if !entity {
                piece += 1;
            }
        }
    }
}

/// Un document HTML enfermé : CSP de cette route, jamais gardé en cache, aucun `Referer`.
pub(crate) fn document(body: String) -> Response {
    let mut response = (
        [
            (CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
            (CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (CONTENT_SECURITY_POLICY, HeaderValue::from_static(FRAME_CSP)),
            (REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
        ],
        body,
    )
        .into_response();
    response.extensions_mut().insert(OwnPolicy);
    response
}
