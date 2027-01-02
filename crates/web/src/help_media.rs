//! Images publiques du centre d'aide et du bot (P4-T2a, P5-T15f, SPEC F-KB-1 et F-BOT-15) à `/media/{id}`, et ce que toutes ses adresses partagent : le
//! réglage, la limite par IP, l'`ETag`. Le public ne lit aucune session ; seul l'aperçu d'une image de brouillon la lit.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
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
use domain::authz::can_add_images;
use domain::{ArticleImageId, Locale, Timestamp, limits};
use futures_util::future::BoxFuture;
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres};
use store::article_images::Open;
use store::help_public::BEGIN;
use store::sessions::Activity;
use store::tally::carried;
use store::{article_feedback, article_images};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use tracing::Instrument;

use crate::attachment::COPY_CSP;
use crate::bot_cards;
use crate::bot_page::Source;
use crate::client_ip::{client_ip, ip_hash, ip_prefix_hash};
use crate::contact_page::{HomeEntries, Products};
use crate::frame::OwnPolicy;
use crate::help_public::{Cache, Online, Rendered};
use crate::help_shelf::Lists;
use crate::rate_limit::{RateLimiter, Verdict};
use crate::{AppState, HelpCenter, no_store, session};

pub(crate) type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

/// Gardé peu de temps : une page dépubliée doit disparaître vite, ses images aussi.
const CACHE: &str = "public, max-age=300";

/// L'état du centre d'aide public, commun à toutes les requêtes.
pub(crate) struct Help {
    /// L'état du serveur, tant que rien n'est enregistré à l'écran (`AppState::help_center`).
    pub(crate) server: HelpCenter,
    pub(crate) pages: Gate,
    images: Gate,
    /// Visites du parcours du bot (P5-T4) : elles n'usent pas la limite des articles.
    pub(crate) bot: Gate,
    /// Avis envoyés sur les articles.
    pub(crate) feedback: Gate,
    pub(crate) cache: Arc<Rendered>,
    /// Accueils, collections et plan du site, gardés `HELP_LISTS_KEPT`.
    pub(crate) lists: Lists,
    /// Langues qui ont un article en ligne, pour la page « introuvable », gardées autant.
    pub(crate) online: Cache<(), (Timestamp, Online)>,
    /// Ce que montre l'accueil du cadre, dans chaque langue, gardé autant.
    pub(crate) homes: Cache<Locale, (Timestamp, Arc<HomeEntries>)>,
    /// Produits que propose le formulaire, dans chaque langue, gardés autant.
    pub(crate) products: Cache<Locale, (Timestamp, Products)>,
    /// Cartes d'articles du parcours du bot (P5-T15g), gardées autant.
    pub(crate) cards: Arc<bot_cards::Kept>,
    pub(crate) renders: Arc<Semaphore>,
    /// Lectures et écritures publiques de la base en cours.
    reads: Arc<Semaphore>,
    /// Recherches en cours, parmi ces lectures.
    pub(crate) searches: Arc<Semaphore>,
    /// Images en cours d'envoi au public.
    sending: Sending,
    /// Images de brouillon en cours d'envoi à l'équipe.
    pub(crate) drafts: Arc<Semaphore>,
}

impl Help {
    pub(crate) fn new(server: HelpCenter) -> Self {
        Self {
            server,
            pages: Gate { ips: RateLimiter::help_pages(), networks: RateLimiter::help_pages_prefix() },
            images: Gate { ips: RateLimiter::help_images(), networks: RateLimiter::help_images_prefix() },
            bot: Gate { ips: RateLimiter::help_pages(), networks: RateLimiter::help_pages_prefix() },
            feedback: Gate { ips: RateLimiter::feedback(), networks: RateLimiter::feedback_prefix() },
            cache: Arc::new(Cache::new(|page| page.html.as_str().len())),
            lists: Cache::new(|(_, page)| page.body.len()),
            online: Cache::new(|_| 0),
            // Une entrée par langue de l'outil : le nombre suffit.
            homes: Cache::new(|_| 0),
            products: Cache::new(|_| 0),
            cards: Arc::new(Cache::new(|(_, cards)| bot_cards::bytes(cards))),
            renders: Arc::new(Semaphore::new(limits::HELP_RENDERS_MAX)),
            reads: Arc::new(Semaphore::new(limits::HELP_READS_MAX)),
            searches: Arc::new(Semaphore::new(limits::HELP_SEARCHES_MAX)),
            sending: Sending::new(),
            drafts: Arc::new(Semaphore::new(limits::HELP_DRAFT_IMAGES_SENT_MAX)),
        }
    }

    /// Une lecture de la base par le public, qui ne peut pas prendre toutes les connexions de l'équipe. Elle tourne dans sa
    /// propre tâche : la base finit la requête d'un visiteur parti, donc sa place n'est rendue qu'à ce moment.
    pub(crate) async fn read<T, E>(
        &self,
        pool: &PgPool,
        query: impl for<'a> FnOnce(&'a mut PgConnection) -> BoxFuture<'a, Result<T, E>> + Send + 'static,
    ) -> Result<T, StatusCode>
    where
        T: Send + 'static,
        E: fmt::Display + Send + 'static,
    {
        self.transaction(pool, BEGIN, query).await
    }

    /// Une écriture par le public, dans les mêmes places.
    pub(crate) async fn write<T, E>(
        &self,
        pool: &PgPool,
        query: impl for<'a> FnOnce(&'a mut PgConnection) -> BoxFuture<'a, Result<T, E>> + Send + 'static,
    ) -> Result<T, StatusCode>
    where
        T: Send + 'static,
        E: fmt::Display + Send + 'static,
    {
        self.transaction(pool, article_feedback::BEGIN, query).await
    }

    async fn transaction<T, E>(
        &self,
        pool: &PgPool,
        begin: &'static str,
        query: impl for<'a> FnOnce(&'a mut PgConnection) -> BoxFuture<'a, Result<T, E>> + Send + 'static,
    ) -> Result<T, StatusCode>
    where
        T: Send + 'static,
        E: fmt::Display + Send + 'static,
    {
        let place = place(&self.reads).await?;
        let mut tx = pool.begin_with(begin).await.map_err(|error| unavailable(&error))?;
        let running = async move {
            let found = query(&mut tx).await.map_err(|error| failed(&error));
            // La connexion est rendue avant la place. Après une requête en échec, `COMMIT` annule tout.
            let ended = tx.commit().await;
            drop(place);
            found.and_then(|found| ended.map(|()| found).map_err(|error| failed(&error)))
        };
        tokio::spawn(carried(running.in_current_span())).await.unwrap_or_else(|error| Err(failed(&error)))
    }
}

/// Une place, attendue `HELP_PLACE_WAIT` au plus, puis 503. L'attente évite de refuser les images d'une même page, que
/// le navigateur demande ensemble.
pub(crate) async fn place(places: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, StatusCode> {
    match tokio::time::timeout(limits::HELP_PLACE_WAIT, Arc::clone(places).acquire_owned()).await {
        Ok(Ok(place)) => Ok(place),
        _ => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// Les places d'envoi du public : `HELP_IMAGES_SENT_MAX` en tout, `HELP_IMAGES_SENT_MAX_PER_PREFIX` par réseau.
struct Sending {
    all: Arc<Semaphore>,
    /// Seulement les réseaux qui tiennent ou attendent une place.
    networks: Mutex<HashMap<IpHash, Arc<Semaphore>>>,
}

impl Sending {
    fn new() -> Self {
        Self { all: Arc::new(Semaphore::new(limits::HELP_IMAGES_SENT_MAX)), networks: Mutex::default() }
    }

    /// Une place du réseau, puis une place commune : un réseau qui attend la sienne n'en prend aucune aux autres.
    async fn place(&self, network: IpHash) -> Result<[OwnedSemaphorePermit; 2], StatusCode> {
        let own = place(&self.network(network)?).await?;
        Ok([own, place(&self.all).await?])
    }

    fn network(&self, network: IpHash) -> Result<Arc<Semaphore>, StatusCode> {
        // Verrou empoisonné (jamais : aucune panique sous le verrou) : refus, par prudence.
        let mut networks = self.networks.lock().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        // Une place tenue ou attendue garde son sémaphore ; seul ici, il ne sert plus.
        networks.retain(|_, places| Arc::strong_count(places) > 1);
        if networks.len() >= limits::RATE_LIMIT_ENTRIES_MAX && !networks.contains_key(&network) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let places = networks.entry(network);
        Ok(Arc::clone(places.or_insert_with(|| Arc::new(Semaphore::new(limits::HELP_IMAGES_SENT_MAX_PER_PREFIX)))))
    }
}

/// Aucune connexion libre à temps : 503, à retenter ; toute autre panne : 500.
async fn connection(pool: &PgPool) -> Result<PoolConnection<Postgres>, StatusCode> {
    pool.acquire().await.map_err(|error| unavailable(&error))
}

fn unavailable(error: &sqlx::Error) -> StatusCode {
    if matches!(error, sqlx::Error::PoolTimedOut) {
        tracing::warn!("centre d'aide : aucune connexion libre à la base");
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    failed(error)
}

/// Limites d'un genre de requête, par IP puis par réseau.
pub(crate) struct Gate {
    ips: RateLimiter<IpHash>,
    networks: RateLimiter<IpHash>,
}

impl Gate {
    /// Une requête de plus pour l'IP du client et son réseau, rendu : 400 sans IP sûre, 429 au-delà d'une limite.
    pub(crate) fn hit(&self, state: &AppState, headers: &HeaderMap, peer: Peer) -> Result<IpHash, StatusCode> {
        let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
        let ip = client_ip(&state.settings.client_ip, headers, peer).ok_or(StatusCode::BAD_REQUEST)?;
        let key = &state.settings.ip_hash_key;
        let (Some(hash), Some(prefix)) = (ip_hash(key, ip), ip_prefix_hash(key, ip)) else {
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let now = state.clock.now();
        // Comme la connexion : une IP déjà bloquée n'use pas la limite de son réseau.
        if self.ips.hit(hash, now) == Verdict::Allowed && self.networks.hit(prefix, now) == Verdict::Allowed {
            Ok(prefix)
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
pub(crate) fn robots(mode: HelpCenter, res: Response) -> Response {
    if mode == HelpCenter::Public { res } else { noindex(res) }
}

pub(crate) fn noindex(mut res: Response) -> Response {
    res.headers_mut().insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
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

/// `GET /media/{id}` : pour tous, l'image d'un article en ligne ou du bot en marche ; sinon, pour qui écrit le centre
/// d'aide (D13) ou le bot (D10), l'aperçu.
pub(crate) async fn image(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    let id = path.ok().and_then(|Path(id)| parse_address(&format!("/media/{id}")));
    let Some(id) = id else { return StatusCode::NOT_FOUND.into_response() };
    let mode = state.help_center();
    let open = Open {
        help: mode != HelpCenter::Off,
        bot: state.desk().is_some() && matches!(state.bot(), Some(Source::Live(_))),
    };
    let served = async {
        if open.help || open.bot {
            let network = state.help.images.hit(&state, &headers, peer)?;
            if let Some(shown) = public_image(&state, &headers, network, id, open).await? {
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
    network: IpHash,
    id: ArticleImageId,
    open: Open,
) -> Result<Option<Response>, StatusCode> {
    let now = state.clock.now();
    if !state.help.read(&state.pool, move |conn| Box::pin(article_images::is_public(conn, id, open, now))).await? {
        return Ok(None);
    }
    let tag = format!("\"{}\"", id.as_uuid());
    if known(headers, &tag) {
        return Ok(Some(cached(headers, &tag, ())));
    }
    let place = state.help.sending.place(network).await?;
    let now = state.clock.now();
    let png =
        state.help.read(&state.pool, move |conn| Box::pin(article_images::for_public(conn, id, open, now))).await?;
    Ok(png.and_then(|png| picture(png, place)).map(|picture| cached(headers, &tag, picture)))
}

/// Une image publique qui ne dépend ni du centre d'aide ni du bot (le logo, P2-T35b) : mêmes limites, mêmes places.
pub(crate) async fn public_png<E: fmt::Display + Send + 'static>(
    state: &AppState,
    headers: &HeaderMap,
    peer: Peer,
    tag: &str,
    read: impl for<'a> FnOnce(&'a mut PgConnection) -> BoxFuture<'a, Result<Option<Vec<u8>>, E>> + Send + 'static,
) -> Result<Option<Response>, StatusCode> {
    let network = state.help.images.hit(state, headers, peer)?;
    if known(headers, tag) {
        return Ok(Some(cached(headers, tag, ())));
    }
    let place = state.help.sending.place(network).await?;
    let png = state.help.read(&state.pool, read).await?;
    Ok(png.and_then(|png| picture(png, place)).map(|picture| cached(headers, tag, picture)))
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
    let Some(Ok(editor)) = signed.map(|signed| can_add_images(&signed.principal)) else { return Ok(None) };
    let place = place(&state.help.drafts).await?;
    let mut conn = connection(&state.pool).await?;
    let png = article_images::for_editor(&mut conn, &editor, id).await.map_err(|error| failed(&error))?;
    Ok(png.and_then(|png| picture(png, place)))
}

/// Une image enfermée, comme la copie d'une pièce jointe (`attachment`) ; seul un PNG part.
pub(crate) fn picture(png: Vec<u8>, place: impl Send + 'static) -> Option<Response> {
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
fn sent(png: Vec<u8>, place: impl Send + 'static, within: Duration) -> Body {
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

    /// Un réseau ne tient que ses places, une image finie les rend, et un réseau absent n'est plus retenu.
    #[tokio::test(start_paused = true)]
    async fn ac_p4_t2b_network_places_returned_and_forgotten() -> R {
        let sending = Sending::new();
        let network =
            |n: usize| u32::try_from(n).map(|n| IpHash::from_bytes([n.to_be_bytes(); 8].concat().try_into().unwrap()));
        let mut held = Vec::new();
        for _ in 0..limits::HELP_IMAGES_SENT_MAX_PER_PREFIX {
            held.push(sending.place(network(1)?).await.map_err(|s| s.to_string())?);
        }
        assert_eq!(sending.place(network(1)?).await.err(), Some(StatusCode::SERVICE_UNAVAILABLE));
        assert_eq!(
            sending.all.available_permits(),
            limits::HELP_IMAGES_SENT_MAX - held.len(),
            "un refus ne garde rien"
        );
        held.pop();
        held.push(sending.place(network(1)?).await.map_err(|s| s.to_string())?);
        drop(held);
        let _other = sending.place(network(2)?).await.map_err(|s| s.to_string())?;
        assert_eq!(sending.networks.lock().map_err(|_| "verrou")?.len(), 1, "le réseau 1 est oublié");
        // Table pleine de réseaux servis : un nouveau attend son tour, un connu passe.
        let mut all = Vec::new();
        for n in 3..limits::RATE_LIMIT_ENTRIES_MAX + 2 {
            all.push(sending.network(network(n)?).map_err(|s| s.to_string())?);
        }
        assert_eq!(sending.network(network(1)?).err(), Some(StatusCode::SERVICE_UNAVAILABLE));
        assert!(sending.network(network(2)?).is_ok());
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
