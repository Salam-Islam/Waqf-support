//! Aperçu d'un article (P4-T1f, SPEC F-KB-1) : `POST /kb/preview` rend le texte **saisi**, jamais enregistré, par
//! `kb::article_html`, hors du fil des requêtes et au plus `ARTICLE_PREVIEWS_MAX` à la fois. Publier passe par le même
//! contrôle (`check`).

use std::fmt;
use std::sync::Arc;

use askama::Template;
use askama::filters::HtmlSafe;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use domain::article::ArticleBody;
use domain::article_image::{address, cited};
use domain::authz::CanEditHelpCenter;
use domain::locale::Locale;
use kb::article_html::{self, ArticleHtml, Dropped, RenderError, Rendered};
use store::article_images::{self, ImageState};
use store::articles::ArticlesError;
use tokio::sync::Semaphore;

use crate::admin_tags::field;
use crate::help_article::{Refusal, body_error};
use crate::help_center::Editor;
use crate::{AppState, i18n, no_store, render};

/// Le seul contenu qu'un gabarit insère sans échappement : `ArticleHtml` ne sort que de `kb::article_html::render`.
struct Shown(ArticleHtml);

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl HtmlSafe for Shown {}

#[derive(Template)]
#[template(path = "help_preview.html")]
struct PreviewFragment<'a> {
    tr: i18n::Tr<'a>,
    preview: Result<Checked, Refusal>,
}

/// Ce que le rendu a écarté : la raison (clé de traduction), et le texte ou l'adresse en cause.
pub(crate) struct Lost {
    pub(crate) why: &'static str,
    pub(crate) label: String,
}

impl From<Dropped> for Lost {
    fn from(dropped: Dropped) -> Self {
        match dropped {
            Dropped::Link(label) => Self { why: "kb-lost-link", label },
            Dropped::ImageAddress(label) => Self { why: "kb-lost-image", label },
            Dropped::ImageText(id) => Self { why: "kb-lost-image-text", label: address(id) },
        }
    }
}

/// Un texte rendu, et ce qu'il faut en dire avant de publier.
pub(crate) struct Checked {
    html: Shown,
    pub(crate) lost: Vec<Lost>,
    /// Il y en a d'autres, au-delà de ceux qui sont listés.
    pub(crate) more: bool,
    /// Une image citée manque, attend sa copie ou a été refusée : la publication sera refusée.
    pub(crate) blocked: bool,
}

/// Le contrôle avant publication, le même dans l'aperçu.
pub(crate) async fn check(
    state: &AppState,
    editor: &CanEditHelpCenter,
    body: ArticleBody,
    locale: Locale,
) -> Result<Checked, Refusal> {
    let cap = editor.images();
    let images = cited(&body).unwrap_or_default();
    let Rendered { html, dropped, more_dropped } = rendered(&state.kb_previews, body, locale).await?;
    let blocked = async {
        let mut conn = state.pool.acquire().await?;
        for id in images {
            if !matches!(article_images::state(&mut conn, &cap, id).await?, Some(ImageState::Ready { .. })) {
                return Ok::<_, ArticlesError>(true);
            }
        }
        Ok(false)
    };
    let blocked = blocked.await.map_err(|error| {
        tracing::error!(%error, "images d'un article : lecture impossible");
        (StatusCode::INTERNAL_SERVER_ERROR, "", "kb-preview-failed")
    })?;
    Ok(Checked { html: Shown(html), lost: dropped.into_iter().map(Lost::from).collect(), more: more_dropped, blocked })
}

async fn rendered(slots: &Arc<Semaphore>, body: ArticleBody, locale: Locale) -> Result<Rendered, Refusal> {
    let Ok(slot) = Arc::clone(slots).try_acquire_owned() else {
        return Err((StatusCode::TOO_MANY_REQUESTS, "kb-field-body", "kb-preview-busy"));
    };
    // La place suit le calcul, pas la requête : une page fermée ne la rend pas avant la fin.
    let done = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        article_html::render(&body, locale)
    });
    match done.await {
        Ok(Ok(rendered)) => Ok(rendered),
        Ok(Err(RenderError::TooDeep)) => Err((StatusCode::UNPROCESSABLE_ENTITY, "kb-field-body", "kb-preview-deep")),
        Ok(Err(RenderError::TooLarge)) => Err((StatusCode::UNPROCESSABLE_ENTITY, "kb-field-body", "kb-preview-heavy")),
        Ok(Err(RenderError::TooManyImages)) => {
            Err((StatusCode::UNPROCESSABLE_ENTITY, "kb-field-body", "kb-preview-images"))
        }
        Err(error) => {
            tracing::error!(%error, "aperçu d'un article interrompu");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "kb-field-body", "kb-preview-failed"))
        }
    }
}

pub(crate) async fn preview(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let done = match (Locale::parse(&field(&form, "lang")), ArticleBody::parse(&field(&form, "body"))) {
        (Err(_), _) => Err((StatusCode::UNPROCESSABLE_ENTITY, "kb-field-lang", "kb-error-lang")),
        (_, Err(error)) => Err(body_error(error)),
        (Ok(locale), Ok(body)) => check(&state, &editor.edit, body, locale).await,
    };
    let status = done.as_ref().err().map_or(StatusCode::OK, |(status, ..)| *status);
    let mut res = no_store(render(&PreviewFragment { tr: state.i18n.negotiate(&headers), preview: done }));
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Toutes les places prises : refus tout de suite, et une place rendue sert au suivant.
    #[tokio::test]
    async fn ac_p4_t1f_previews_bounded() -> Result<(), Box<dyn std::error::Error>> {
        let slots = Arc::new(Semaphore::new(1));
        let (body, locale) = (ArticleBody::parse("x")?, Locale::parse("fr")?);
        let held = slots.acquire().await?;
        let refused = rendered(&slots, body.clone(), locale).await;
        assert_eq!(refused.err(), Some((StatusCode::TOO_MANY_REQUESTS, "kb-field-body", "kb-preview-busy")));
        drop(held);
        for _ in 0..2 {
            assert!(rendered(&slots, body.clone(), locale).await.is_ok());
        }
        Ok(())
    }
}
