//! Images du centre d'aide public (P4-T2a, SPEC F-KB-1) à `/media/{id}`, et ce que toutes ses adresses partagent : le
//! réglage, la limite par IP, l'`ETag`. Le public ne lit aucune session ; seul l'aperçu d'une image de brouillon la lit.

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, IF_NONE_MATCH, REFERRER_POLICY,
    RETRY_AFTER,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article_image::parse_address;
use domain::attachment::FileKind;
use domain::audit::IpHash;
use domain::authz::can_edit_help_center;
use domain::{ArticleImageId, limits};
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres};
use store::article_images;
use store::sessions::Activity;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::attachment::COPY_CSP;
use crate::client_ip::{client_ip, ip_hash, ip_prefix_hash};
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
    pub(crate) pages: Gate,
    images: Gate,
    pub(crate) cache: Arc<Cache>,
    pub(crate) renders: Arc<Semaphore>,
    /// Lectures publiques de la base en cours.
    reads: Arc<Semaphore>,
    /// Images en cours d'envoi.
    sending: Arc<Semaphore>,
}

impl Help {
    pub(crate) fn new(mode: HelpCenter) -> Self {
        Self {
            mode,
            pages: Gate { ips: RateLimiter::help_pages(), networks: RateLimiter::help_pages_prefix() },
            images: Gate { ips: RateLimiter::help_images(), networks: RateLimiter::help_images_prefix() },
            cache: Arc::new(Cache::new(limits::HELP_CACHE_MAX_PAGES, limits::HELP_CACHE_MAX_BYTES)),
            renders: Arc::new(Semaphore::new(limits::HELP_RENDERS_MAX)),
            reads: Arc::new(Semaphore::new(limits::HELP_READS_MAX)),
            sending: Arc::new(Semaphore::new(limits::HELP_IMAGES_SENT_MAX)),
        }
    }

    /// Une connexion pour le public, qui ne peut pas prendre toutes celles de l'équipe.
    pub(crate) async fn read(&self, pool: &PgPool) -> Result<Reading, StatusCode> {
        let place = place(&self.reads).await?;
        Ok(Reading { conn: connection(pool).await?, _place: place })
    }
}

/// Une lecture publique : la connexion est rendue avant la place.
pub(crate) struct Reading {
    pub(crate) conn: PoolConnection<Postgres>,
    _place: OwnedSemaphorePermit,
}

/// Une place, attendue `HELP_PLACE_WAIT` au plus, puis 503. L'attente évite de refuser les images d'une même page, que
/// le navigateur demande ensemble.
pub(crate) async fn place(places: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, StatusCode> {
    match tokio::time::timeout(limits::HELP_PLACE_WAIT, Arc::clone(places).acquire_owned()).await {
        Ok(Ok(place)) => Ok(place),
        _ => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// Aucune connexion libre à temps : 503, à retenter ; toute autre panne : 500.
async fn connection(pool: &PgPool) -> Result<PoolConnection<Postgres>, StatusCode> {
    pool.acquire().await.map_err(|error| match error {
        sqlx::Error::PoolTimedOut => {
            tracing::warn!("centre d'aide : aucune connexion libre à la base");
            StatusCode::SERVICE_UNAVAILABLE
        }
        error => failed(&error),
    })
}

/// Limites d'un genre de requête, par IP puis par réseau.
pub(crate) struct Gate {
    ips: RateLimiter<IpHash>,
    networks: RateLimiter<IpHash>,
}

impl Gate {
    /// Une requête de plus pour l'IP du client et son réseau : 400 sans IP sûre, 429 au-delà d'une limite.
    pub(crate) fn hit(&self, state: &AppState, headers: &HeaderMap, peer: Peer) -> Result<(), StatusCode> {
        let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
        let ip = client_ip(&state.settings.client_ip, headers, peer).ok_or(StatusCode::BAD_REQUEST)?;
        let key = &state.settings.ip_hash_key;
        let (Some(hash), Some(prefix)) = (ip_hash(key, ip), ip_prefix_hash(key, ip)) else {
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let now = state.clock.now();
        // Comme la connexion : une IP déjà bloquée n'use pas la limite de son réseau.
        if self.ips.hit(hash, now) == Verdict::Allowed && self.networks.hit(prefix, now) == Verdict::Allowed {
            Ok(())
        } else {
            Err(StatusCode::TOO_MANY_REQUESTS)
        }
    }
}

/// Un refus passager (429, 503) dit quand revenir.
pub(crate) fn come_back(mut res: Response) -> Response {
    if matches!(res.status(), StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE) {
        res.headers_mut().insert(RETRY_AFTER, HeaderValue::from(limits::HELP_WINDOW.as_secs()));
    }
    res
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

/// Le navigateur a-t-il déjà ce contenu ?
fn known(headers: &HeaderMap, tag: &str) -> bool {
    let known = headers.get_all(IF_NONE_MATCH).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(','));
    known.map(str::trim).any(|known| known == "*" || known.strip_prefix("W/").unwrap_or(known) == tag)
}

/// La réponse avec son `ETag`, ou 304 si le navigateur a déjà ce contenu.
pub(crate) fn cached(headers: &HeaderMap, tag: &str, body: impl IntoResponse) -> Response {
    let head = [(CACHE_CONTROL, CACHE), (ETAG, tag)];
    if known(headers, tag) { (StatusCode::NOT_MODIFIED, head).into_response() } else { (head, body).into_response() }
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
    let served = async {
        if mode != HelpCenter::Off {
            state.help.images.hit(&state, &headers, peer)?;
            if let Some(shown) = public_image(&state, &headers, id).await? {
                return Ok(Some(robots(mode, shown)));
            }
        }
        Ok::<_, StatusCode>(draft_image(&state, &headers, id).await?.map(no_store))
    };
    match served.await {
        Ok(Some(res)) => res,
        Ok(None) => no_store(StatusCode::NOT_FOUND.into_response()),
        Err(status) => come_back(no_store(status.into_response())),
    }
}

/// La copie n'est lue qu'en dernier : ni pour une image cachée, ni pour un navigateur qui l'a déjà, ni sans place pour
/// l'envoyer. Aucune connexion n'est gardée pendant l'attente de cette place.
async fn public_image(
    state: &AppState,
    headers: &HeaderMap,
    id: ArticleImageId,
) -> Result<Option<Response>, StatusCode> {
    let mut reading = state.help.read(&state.pool).await?;
    let shown = article_images::is_public(&mut reading.conn, id, state.clock.now()).await;
    drop(reading);
    if !shown.map_err(|error| failed(&error))? {
        return Ok(None);
    }
    let tag = format!("\"{}\"", id.as_uuid());
    if known(headers, &tag) {
        return Ok(Some(cached(headers, &tag, ())));
    }
    let place = place(&state.help.sending).await?;
    let mut reading = state.help.read(&state.pool).await?;
    let png = article_images::for_public(&mut reading.conn, id, state.clock.now()).await;
    drop(reading);
    let png = png.map_err(|error| failed(&error))?;
    Ok(png.and_then(|png| picture(png, place)).map(|picture| cached(headers, &tag, picture)))
}

async fn draft_image(
    state: &AppState,
    headers: &HeaderMap,
    id: ArticleImageId,
) -> Result<Option<Response>, StatusCode> {
    let Some(session) = session::session_hash(headers) else { return Ok(None) };
    let mut conn = connection(&state.pool).await?;
    let signed = session::signed_in_with(state, &mut conn, session, Activity::Agent).await;
    drop(conn);
    let signed = signed.map_err(|error| failed(&error))?;
    let Some(Ok(editor)) = signed.map(|signed| can_edit_help_center(&signed.principal)) else { return Ok(None) };
    let place = place(&state.help.sending).await?;
    let mut conn = connection(&state.pool).await?;
    let png = article_images::for_editor(&mut conn, &editor, id).await.map_err(|error| failed(&error))?;
    Ok(png.and_then(|png| picture(png, place)))
}

/// Une image enfermée, comme la copie d'une pièce jointe (`attachment`) ; seul un PNG part.
fn picture(png: Vec<u8>, place: OwnedSemaphorePermit) -> Option<Response> {
    if FileKind::sniff(&png) != FileKind::Png {
        failed(&"la copie rangée n'est pas un PNG");
        return None;
    }
    let mut res = Response::new(sent(png, place, limits::HELP_IMAGE_SEND_MAX));
    for (name, value) in [
        (CONTENT_TYPE, "image/png"),
        (CONTENT_DISPOSITION, "inline"),
        (CONTENT_SECURITY_POLICY, COPY_CSP),
        (REFERRER_POLICY, "no-referrer"),
    ] {
        res.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    res.extensions_mut().insert(OwnPolicy);
    Some(res)
}

/// Un morceau donné au réseau : sa place parmi les morceaux est rendue quand ses octets sont partis.
struct Chunk {
    bytes: Bytes,
    _room: OwnedSemaphorePermit,
}

impl AsRef<[u8]> for Chunk {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// Le corps d'une image. `place` est tenue jusqu'au départ du dernier octet, pas seulement jusqu'à ce que le serveur web
/// l'ait mis dans sa file : peu de morceaux y sont à la fois, et la fin n'est dite que quand tous sont partis. Au-delà de
/// `within`, le corps finit en erreur et la connexion est coupée. Pas de `Content-Length` : le serveur web cesserait de
/// lire le corps dès le dernier morceau, avant son départ.
fn sent(png: Vec<u8>, place: OwnedSemaphorePermit, within: Duration) -> Body {
    let end = Instant::now() + within;
    let rooms = Arc::new(Semaphore::new(limits::HELP_IMAGE_CHUNKS_MAX));
    let start = Some((Bytes::from(png), place));
    Body::from_stream(futures_util::stream::unfold(start, move |left| {
        let rooms = Arc::clone(&rooms);
        async move {
            let (mut left, place) = left?;
            let wanted = if left.is_empty() { limits::HELP_IMAGE_CHUNKS_MAX } else { 1 };
            let wanted = u32::try_from(wanted).unwrap_or(u32::MAX);
            let Ok(Ok(room)) = tokio::time::timeout_at(end, rooms.acquire_many_owned(wanted)).await else {
                return Some((Err(std::io::Error::from(std::io::ErrorKind::TimedOut)), None));
            };
            if left.is_empty() {
                return None;
            }
            let bytes = left.split_to(left.len().min(limits::HELP_IMAGE_CHUNK_BYTES));
            Some((Ok(Bytes::from_owner(Chunk { bytes, _room: room })), Some((left, place))))
        }
    }))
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

    /// Sur une vraie connexion : un lecteur normal reçoit tout ; un lecteur arrêté est coupé au délai et rend sa place ;
    /// un lecteur parti la rend tout de suite.
    #[tokio::test]
    async fn ac_p4_t2_slow_reader_cut_and_place_returned() -> R {
        use std::io::{Read, Write};
        // Plus que ce que le système garde pour une connexion.
        const SIZE: usize = 32 * limits::MIB;
        let places = Arc::new(Semaphore::new(1));
        let shared = Arc::clone(&places);
        let app = axum::routing::get(async move |uri: axum::http::Uri| {
            let within = if uri.path() == "/court" { Duration::from_millis(500) } else { Duration::from_secs(60) };
            place(&shared).await.map(|one| sent(vec![7; SIZE], one, within))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let _server = tokio::spawn(axum::serve(listener, app.into_make_service()).into_future());
        let ask = async move |path: &'static str, read: bool| {
            let asked = tokio::task::spawn_blocking(move || {
                let mut stream = std::net::TcpStream::connect(address)?;
                stream.write_all(format!("GET {path} HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n").as_bytes())?;
                let mut got = vec![0; 15];
                stream.read_exact(&mut got)?;
                if read {
                    stream.read_to_end(&mut got)?;
                }
                Ok::<_, std::io::Error>((stream, got))
            });
            asked.await.map_err(std::io::Error::other)?
        };
        let free = async || tokio::time::timeout(Duration::from_secs(5), places.acquire()).await;

        let (_, whole) = ask("/long", true).await?;
        assert!(whole.starts_with(b"HTTP/1.1 200 OK") && whole.ends_with(b"\r\n0\r\n\r\n"), "fin annoncée");
        assert!(whole.len() > SIZE);
        drop(free().await??);

        let (stuck, _) = ask("/court", false).await?;
        assert_eq!(places.available_permits(), 0, "place tenue tant que l'envoi dure");
        drop(free().await.map_err(|_| "un lecteur arrêté garde sa place")??);
        drop(stuck);

        let (gone, _) = ask("/long", false).await?;
        assert_eq!(places.available_permits(), 0);
        drop(gone);
        drop(free().await.map_err(|_| "un lecteur parti garde sa place")??);
        Ok(())
    }
}
