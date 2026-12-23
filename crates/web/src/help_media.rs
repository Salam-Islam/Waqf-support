//! Images du centre d'aide public (P4-T2a, SPEC F-KB-1) à `/media/{id}`, et ce que toutes ses adresses partagent : le
//! réglage, la limite par IP, l'`ETag`. Le public ne lit aucune session ; seul l'aperçu d'une image de brouillon la lit.

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, IF_NONE_MATCH, REFERRER_POLICY,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article_image::parse_address;
use domain::attachment::FileKind;
use domain::audit::IpHash;
use domain::authz::can_edit_help_center;
use domain::{ArticleImageId, limits};
use store::article_images;
use store::sessions::Activity;
use tokio::sync::Semaphore;

use crate::attachment::COPY_CSP;
use crate::client_ip::{client_ip, ip_hash};
use crate::frame::OwnPolicy;
use crate::help_public::Cache;
use crate::rate_limit::{RateLimiter, Verdict};
use crate::{AppState, HelpCenter, no_store, session};

pub(crate) type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

/// Gardé peu de temps : une page dépubliée doit disparaître vite, ses images aussi.
const CACHE: &str = "public, max-age=300";

/// L'état du centre d'aide public, commun à toutes les requêtes.
pub(crate) struct Help {
    pub(crate) mode: HelpCenter,
    pub(crate) pages: RateLimiter<IpHash>,
    pub(crate) images: RateLimiter<IpHash>,
    pub(crate) cache: Cache,
    pub(crate) renders: Arc<Semaphore>,
}

impl Help {
    pub(crate) fn new(mode: HelpCenter) -> Self {
        Self {
            mode,
            pages: RateLimiter::help_pages(),
            images: RateLimiter::help_images(),
            cache: Cache::new(limits::HELP_CACHE_MAX_PAGES, limits::HELP_CACHE_MAX_BYTES),
            renders: Arc::new(Semaphore::new(limits::HELP_RENDERS_MAX)),
        }
    }
}

/// Une requête de plus pour l'IP du client : 400 sans IP sûre, 429 au-delà de la limite.
pub(crate) fn gate(
    state: &AppState,
    limiter: &RateLimiter<IpHash>,
    headers: &HeaderMap,
    peer: Peer,
) -> Result<(), StatusCode> {
    let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
    let ip = client_ip(&state.settings.client_ip, headers, peer).ok_or(StatusCode::BAD_REQUEST)?;
    let hash = ip_hash(&state.settings.ip_hash_key, ip).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    match limiter.hit(hash, state.clock.now()) {
        Verdict::Allowed => Ok(()),
        Verdict::Limited => Err(StatusCode::TOO_MANY_REQUESTS),
    }
}

pub(crate) fn failed(error: &dyn fmt::Display) -> StatusCode {
    tracing::error!(%error, "centre d'aide : page impossible");
    StatusCode::INTERNAL_SERVER_ERROR
}

/// Hors du mode `public`, aucun moteur de recherche.
pub(crate) fn robots(mode: HelpCenter, mut res: Response) -> Response {
    if mode != HelpCenter::Public {
        res.headers_mut().insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    }
    res
}

/// La réponse avec son `ETag`, ou 304 si le navigateur a déjà ce contenu.
pub(crate) fn cached(headers: &HeaderMap, tag: &str, body: impl IntoResponse) -> Response {
    let known = headers.get_all(IF_NONE_MATCH).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(','));
    let same = known.map(str::trim).any(|known| known == "*" || known.strip_prefix("W/").unwrap_or(known) == tag);
    let head = [(CACHE_CONTROL, CACHE), (ETAG, tag)];
    if same { (StatusCode::NOT_MODIFIED, head).into_response() } else { (head, body).into_response() }
}

/// `GET /media/{id}` : l'image d'une page en ligne pour tous ; sinon, pour qui écrit le centre d'aide (D13), l'aperçu.
pub(crate) async fn image(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    let id = path.ok().and_then(|Path(id)| parse_address(&format!("/media/{id}")));
    let Some(id) = id else { return StatusCode::NOT_FOUND.into_response() };
    let mode = state.help.mode;
    if mode != HelpCenter::Off {
        let public = async {
            gate(&state, &state.help.images, &headers, peer)?;
            let mut conn = state.pool.acquire().await.map_err(|error| failed(&error))?;
            article_images::for_public(&mut conn, id, state.clock.now()).await.map_err(|error| failed(&error))
        };
        match public.await {
            Ok(Some(png)) => {
                let tag = format!("\"{}\"", id.as_uuid());
                return robots(mode, picture(png, |body| cached(&headers, &tag, body)));
            }
            Ok(None) => {}
            Err(status) => return no_store(status.into_response()),
        }
    }
    match draft_image(&state, &headers, id).await {
        Ok(Some(png)) => picture(png, |body| no_store(body.into_response())),
        Ok(None) => no_store(StatusCode::NOT_FOUND.into_response()),
        Err(status) => no_store(status.into_response()),
    }
}

async fn draft_image(state: &AppState, headers: &HeaderMap, id: ArticleImageId) -> Result<Option<Vec<u8>>, StatusCode> {
    let signed = session::signed_in(state, headers, Activity::Agent).await.map_err(|error| failed(&error))?;
    let Some(Ok(editor)) = signed.map(|signed| can_edit_help_center(&signed.principal)) else { return Ok(None) };
    let mut conn = state.pool.acquire().await.map_err(|error| failed(&error))?;
    article_images::for_editor(&mut conn, &editor, id).await.map_err(|error| failed(&error))
}

/// Une image enfermée, comme la copie d'une pièce jointe (`attachment`) ; seul un PNG part.
fn picture(png: Vec<u8>, send: impl FnOnce(Vec<u8>) -> Response) -> Response {
    if FileKind::sniff(&png) != FileKind::Png {
        failed(&"la copie rangée n'est pas un PNG");
        return no_store(StatusCode::NOT_FOUND.into_response());
    }
    let mut res = send(png);
    for (name, value) in [
        (CONTENT_TYPE, "image/png"),
        (CONTENT_DISPOSITION, "inline"),
        (CONTENT_SECURITY_POLICY, COPY_CSP),
        (REFERRER_POLICY, "no-referrer"),
    ] {
        res.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    res.extensions_mut().insert(OwnPolicy);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    type R = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn ac_p4_t2_etag_matches_as_browsers_write_it() -> R {
        for (sent, status) in
            [("\"a\"", 304), ("W/\"a\"", 304), ("\"b\", \"a\"", 304), ("*", 304), ("\"b\"", 200), ("a", 200)]
        {
            let headers = HeaderMap::from_iter([(IF_NONE_MATCH, HeaderValue::from_str(sent)?)]);
            let res = cached(&headers, "\"a\"", "corps");
            assert_eq!(res.status().as_u16(), status, "{sent}");
            assert_eq!(res.headers()[ETAG], "\"a\"");
            assert_eq!(res.headers()[CACHE_CONTROL], "public, max-age=300");
        }
        Ok(())
    }
}
