//! Ligne de journal unique par requête (P2-T19) : méthode, gabarit de route, statut, issue, durée. Rien d'autre.
//!
//! Chaque champ est un nombre ou un mot fixe du code. Aucun ne recopie un texte choisi par le client : ni l'URL réelle
//! (elle peut porter un jeton ou une adresse), ni une méthode inventée, ni un en-tête. Cette ligne donne le trafic, les
//! erreurs et la lenteur de chaque écran sans outil en plus.

use std::time::{Duration, Instant};

use axum::extract::{MatchedPath, Request};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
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

/// Issue d'une requête dont la réponse n'est jamais partie : client parti avant la fin, ou panique du traitement.
const ABANDONED: &str = "abandoned";

/// La ligne d'une requête en cours. Elle s'écrit une seule fois : à la réponse, ou sinon quand la requête est
/// abandonnée (`Drop`), pour que les requêtes les plus lentes ne manquent pas au journal.
struct Line {
    method: &'static str,
    route: String,
    start: Instant,
    written: bool,
}

impl Line {
    /// Un statut 5xx s'écrit en erreur (il se voit même si le journal ne garde que les erreurs), le reste en information.
    fn write(&mut self, status: u16, outcome: &'static str) {
        self.written = true;
        let (method, route, duration_ms) = (self.method, self.route.as_str(), millis(self.start.elapsed()));
        if outcome == "server_error" {
            tracing::error!(method, route, status, outcome, duration_ms, "requete");
        } else {
            tracing::info!(method, route, status, outcome, duration_ms, "requete");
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
    let mut line = Line { method, route, start: Instant::now(), written: false };
    let response = next.run(request).instrument(span).await;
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
