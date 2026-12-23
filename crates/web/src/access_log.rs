//! Ligne de journal unique par requête (P2-T19) : méthode, gabarit de route, statut, issue, durée, rôle de l'agent,
//! nombre de requêtes SQL et temps passé en base. Rien d'autre.
//!
//! Chaque champ est un nombre ou un mot fixe du code. Aucun ne recopie un texte choisi par le client : ni l'URL réelle
//! (elle peut porter un jeton ou une adresse), ni une méthode inventée, ni un en-tête. Cette ligne donne le trafic, les
//! erreurs et la lenteur de chaque écran sans outil en plus.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{MatchedPath, Request};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use store::tally::{Tallied, Tally, millis};
use tracing::Instrument;

/// Les méthodes connues ; toute autre (le client peut en inventer) devient `AUTRE`.
#[derive(Clone, Copy)]
enum Verb {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
    Options,
    Other,
}

impl Verb {
    fn of(method: &Method) -> Self {
        match *method {
            Method::GET => Self::Get,
            Method::HEAD => Self::Head,
            Method::POST => Self::Post,
            Method::PUT => Self::Put,
            Method::PATCH => Self::Patch,
            Method::DELETE => Self::Delete,
            Method::OPTIONS => Self::Options,
            _ => Self::Other,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Options => "OPTIONS",
            Self::Other => "AUTRE",
        }
    }
}

/// Issue d'une requête.
#[derive(Clone, Copy)]
enum Outcome {
    Ok,
    Redirect,
    ClientError,
    ServerError,
    /// La réponse n'est jamais partie : client parti avant la fin, ou panique du traitement.
    Abandoned,
}

impl Outcome {
    /// D'après la classe du statut de la réponse.
    fn of(status: StatusCode) -> Self {
        if status.is_server_error() {
            Self::ServerError
        } else if status.is_client_error() {
            Self::ClientError
        } else if status.is_redirection() {
            Self::Redirect
        } else {
            Self::Ok
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Redirect => "redirect",
            Self::ClientError => "client_error",
            Self::ServerError => "server_error",
            Self::Abandoned => "abandoned",
        }
    }
}

/// Le gabarit de la route servie, jamais l'URL réelle ; une route inconnue a un nom fixe.
fn template(route: Option<&MatchedPath>) -> &str {
    route.map_or("(aucune)", MatchedPath::as_str)
}

/// La ligne d'une requête en cours. Elle s'écrit une seule fois : à la réponse, ou sinon quand la requête est
/// abandonnée (`Drop`), pour que les requêtes les plus lentes ne manquent pas au journal.
struct Line {
    method: Verb,
    route: Option<MatchedPath>,
    start: Instant,
    tally: Arc<Tally>,
    written: bool,
}

impl Line {
    /// Un statut 5xx s'écrit en erreur (il se voit même si le journal ne garde que les erreurs), le reste en information.
    fn write(&mut self, status: u16, outcome: Outcome) {
        self.written = true;
        let (method, route) = (self.method.as_str(), template(self.route.as_ref()));
        let duration_ms = millis(self.start.elapsed());
        let role = self.tally.role().map_or("aucun", |role| role.as_str());
        let (queries, db_ms) = (self.tally.queries(), self.tally.db_ms());
        let failed = matches!(outcome, Outcome::ServerError);
        let outcome = outcome.as_str();
        if failed {
            tracing::error!(method, route, status, outcome, duration_ms, role, queries, db_ms, "requete");
        } else {
            tracing::info!(method, route, status, outcome, duration_ms, role, queries, db_ms, "requete");
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if !self.written {
            self.write(0, Outcome::Abandoned);
        }
    }
}

/// Sert la requête dans un span `http` (méthode et gabarit de route, repris par les lignes écrites pendant le
/// traitement), puis écrit la ligne « requete ». La durée s'arrête aux en-têtes de la réponse.
pub(crate) async fn layer(request: Request, next: Next) -> Response {
    let method = Verb::of(request.method());
    let route = request.extensions().get::<MatchedPath>().cloned();
    let span = tracing::info_span!("http", method = method.as_str(), route = template(route.as_ref()));
    let tally = Arc::new(Tally::default());
    let mut line = Line { method, route, start: Instant::now(), tally: Arc::clone(&tally), written: false };
    let response = Tallied::new(&tally, next.run(request).instrument(span)).await;
    let status = response.status();
    line.write(status.as_u16(), Outcome::of(status));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque classe de statut a son issue, aux bornes près.
    #[test]
    fn ac_p2_t19_outcome_follows_the_status_class() {
        let outcomes = [(200, "ok"), (204, "ok"), (101, "ok"), (300, "redirect"), (399, "redirect")];
        let errors = [(400, "client_error"), (499, "client_error"), (500, "server_error"), (599, "server_error")];
        for (code, expected) in outcomes.into_iter().chain(errors) {
            assert_eq!(
                StatusCode::from_u16(code).map(|status| Outcome::of(status).as_str()).ok(),
                Some(expected),
                "statut {code}"
            );
        }
    }
}
