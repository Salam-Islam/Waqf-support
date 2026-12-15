//! Ligne de journal unique par requête (P2-T19) : méthode, gabarit de route, statut, issue, durée, rôle de l'agent,
//! nombre de requêtes SQL et temps passé en base. Rien d'autre.
//!
//! Chaque champ est un nombre ou un mot fixe du code. Aucun ne recopie un texte choisi par le client : ni l'URL réelle
//! (elle peut porter un jeton ou une adresse), ni une méthode inventée, ni un en-tête. Cette ligne donne le trafic, les
//! erreurs et la lenteur de chaque écran sans outil en plus.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::extract::{MatchedPath, Request};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use domain::Role;
use tracing::Instrument;

/// Les méthodes connues par leur nom ; toute autre (le client peut en inventer) devient `AUTRE`.
fn method_name(method: &Method) -> &'static str {
    const KNOWN: [(Method, &str); 7] = [
        (Method::GET, "GET"),
        (Method::HEAD, "HEAD"),
        (Method::POST, "POST"),
        (Method::PUT, "PUT"),
        (Method::PATCH, "PATCH"),
        (Method::DELETE, "DELETE"),
        (Method::OPTIONS, "OPTIONS"),
    ];
    KNOWN.iter().find(|(known, _)| known == method).map_or("AUTRE", |(_, name)| name)
}

/// Issue d'une requête, d'après la classe de son statut.
fn outcome(status: StatusCode) -> &'static str {
    if status.is_server_error() {
        "server_error"
    } else if status.is_client_error() {
        "client_error"
    } else if status.is_redirection() {
        "redirect"
    } else {
        "ok"
    }
}

fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// Ce qu'une requête accumule pendant son traitement : le travail fait en base et le rôle de l'agent reconnu.
#[derive(Default)]
struct Tally {
    queries: AtomicU32,
    db_micros: AtomicU64,
    role: OnceLock<Role>,
}

thread_local! {
    /// Le compte de la requête en cours de traitement sur ce fil : posé le temps de chaque tour de `Tallied`.
    static CURRENT: RefCell<Option<Arc<Tally>>> = const { RefCell::new(None) };
}

/// Remet en place le compte précédent du fil à la fin d'un tour, même si le traitement panique.
struct Restore(Option<Arc<Tally>>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        // `try_with` : à la fin d'un fil, la variable peut déjà être détruite ; il n'y a alors plus rien à remettre.
        let _ = CURRENT.try_with(|current| current.replace(previous));
    }
}

/// Le traitement d'une requête, avec son compte posé sur le fil à chaque tour : ce qui se passe pendant ce tour
/// (une requête SQL qui finit, une session reconnue) est porté au compte de cette requête, et d'aucune autre.
struct Tallied {
    inner: Pin<Box<dyn Future<Output = Response> + Send>>,
    tally: Arc<Tally>,
}

impl Future for Tallied {
    type Output = Response;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Response> {
        let mine = Some(Arc::clone(&self.tally));
        let _restore = Restore(CURRENT.try_with(|current| current.replace(mine)).unwrap_or_default());
        self.inner.as_mut().poll(context)
    }
}

/// Signale une requête SQL finie, avec sa durée : elle est portée au compte de la requête web en cours sur ce fil.
/// Hors d'une requête web (tâche de fond), ne fait rien. Appelée par le journal de `app`, qui ne lit de chaque
/// requête SQL que sa durée, jamais son texte.
pub fn note_query(elapsed: Duration) {
    let _ = CURRENT.try_with(|current| {
        if let Some(tally) = current.borrow().as_ref() {
            tally.queries.fetch_add(1, Ordering::Relaxed);
            tally.db_micros.fetch_add(u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    });
}

/// Signale le rôle de l'agent reconnu par sa session, pour la ligne de la requête en cours.
pub(crate) fn note_role(role: Role) {
    let _ = CURRENT.try_with(|current| {
        if let Some(tally) = current.borrow().as_ref() {
            // Une requête n'a qu'une session : un second appel dirait le même rôle.
            let _ = tally.role.set(role);
        }
    });
}

/// Issue d'une requête dont la réponse n'est jamais partie : client parti avant la fin, ou panique du traitement.
const ABANDONED: &str = "abandoned";

/// La ligne d'une requête en cours. Elle s'écrit une seule fois : à la réponse, ou sinon quand la requête est
/// abandonnée (`Drop`), pour que les requêtes les plus lentes ne manquent pas au journal.
struct Line {
    method: &'static str,
    route: String,
    start: Instant,
    tally: Arc<Tally>,
    written: bool,
}

impl Line {
    /// Un statut 5xx s'écrit en erreur (il se voit même si le journal ne garde que les erreurs), le reste en information.
    fn write(&mut self, status: u16, outcome: &'static str) {
        self.written = true;
        let (method, route, duration_ms) = (self.method, self.route.as_str(), millis(self.start.elapsed()));
        let role = self.tally.role.get().map_or("aucun", Role::as_str);
        let queries = self.tally.queries.load(Ordering::Relaxed);
        let db_ms = millis(Duration::from_micros(self.tally.db_micros.load(Ordering::Relaxed)));
        if outcome == "server_error" {
            tracing::error!(method, route, status, outcome, duration_ms, role, queries, db_ms, "requete");
        } else {
            tracing::info!(method, route, status, outcome, duration_ms, role, queries, db_ms, "requete");
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if !self.written {
            self.write(0, ABANDONED);
        }
    }
}

/// Sert la requête dans un span `http` (méthode et gabarit de route, repris par les lignes écrites pendant le
/// traitement), puis écrit la ligne « requete ». La durée s'arrête aux en-têtes de la réponse.
pub(crate) async fn layer(request: Request, next: Next) -> Response {
    let method = method_name(request.method());
    let route = request.extensions().get::<MatchedPath>().map_or("(aucune)", MatchedPath::as_str).to_owned();
    let span = tracing::info_span!("http", method, route);
    let tally = Arc::new(Tally::default());
    let mut line = Line { method, route, start: Instant::now(), tally: Arc::clone(&tally), written: false };
    let response = Tallied { inner: Box::pin(next.run(request).instrument(span)), tally }.await;
    let status = response.status();
    line.write(status.as_u16(), outcome(status));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La durée est en millisecondes entières ; une durée démesurée sature au lieu de déborder.
    #[test]
    fn ac_p2_t19_duration_is_in_whole_milliseconds() {
        assert_eq!(millis(Duration::from_micros(1_500_999)), 1_500);
        assert_eq!(millis(Duration::ZERO), 0);
        assert_eq!(millis(Duration::MAX), u64::MAX);
    }

    fn tallied(tally: &Arc<Tally>, work: impl Future<Output = ()> + Send + 'static) -> Tallied {
        let inner = Box::pin(async move {
            work.await;
            Response::default()
        });
        Tallied { inner, tally: Arc::clone(tally) }
    }

    /// Le travail en base et le rôle sont portés au compte de la requête en cours, et seulement pendant son
    /// traitement : hors d'une requête, rien n'est compté, et deux requêtes ne se mélangent pas.
    #[test]
    fn ac_p2_t19_database_work_is_tallied_per_request() {
        let (first, second) = (Arc::new(Tally::default()), Arc::new(Tally::default()));
        note_query(Duration::from_millis(900));
        note_role(Role::Admin);
        let mut context = Context::from_waker(std::task::Waker::noop());
        let mut one = tallied(&first, async {
            note_query(Duration::from_micros(1_500));
            note_query(Duration::from_micros(1_000));
            note_role(Role::Viewer);
            note_role(Role::Admin);
        });
        assert!(Pin::new(&mut one).poll(&mut context).is_ready());
        let mut two = tallied(&second, async { note_query(Duration::from_micros(7)) });
        assert!(Pin::new(&mut two).poll(&mut context).is_ready());
        note_query(Duration::from_millis(900));
        let read = |tally: &Tally| {
            (tally.queries.load(Ordering::Relaxed), tally.db_micros.load(Ordering::Relaxed), tally.role.get().copied())
        };
        assert_eq!(read(&first), (2, 2_500, Some(Role::Viewer)));
        assert_eq!(read(&second), (1, 7, None));
    }

    /// Chaque classe de statut a son issue, aux bornes près.
    #[test]
    fn ac_p2_t19_outcome_follows_the_status_class() {
        let outcomes = [(200, "ok"), (204, "ok"), (101, "ok"), (300, "redirect"), (399, "redirect")];
        let errors = [(400, "client_error"), (499, "client_error"), (500, "server_error"), (599, "server_error")];
        for (code, expected) in outcomes.into_iter().chain(errors) {
            assert_eq!(StatusCode::from_u16(code).map(outcome).ok(), Some(expected), "statut {code}");
        }
    }
}
