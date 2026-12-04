//! Scripts servis par l'application elle-même (jamais de CDN), avec leur empreinte SRI figée ici.
//! Le test `ac_p0_t7_htmx_served_with_sri` recalcule l'empreinte du fichier servi : un fichier modifié sans mise à jour de l'empreinte le fait échouer.

use axum::extract::Path;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};

pub(crate) struct Asset {
    pub(crate) name: &'static str,
    pub(crate) integrity: &'static str,
    body: &'static [u8],
}

/// htmx 4.0.2 (paquet npm `htmx.org`, `dist/htmx.min.js`) puis l'extension maison qui l'adapte à la CSP. L'ordre compte.
/// `waqf-passkey.js` n'agit que sur les pages d'invitation et d'ajout de passkey (formulaire `#enrol`) et `/passkeys`, `waqf-login.js` que sur celle de connexion.
pub(crate) const SCRIPTS: [Asset; 4] = [
    Asset {
        name: "htmx-4.0.2.min.js",
        integrity: "sha384-6NzMyCdh08UZ4b4M17SJJKQLdDijx4z2IqqKLKD0Q/PzCFQLpFuk3konY0WgqbTy",
        body: include_bytes!("../static/htmx-4.0.2.min.js"),
    },
    Asset {
        name: "waqf-htmx.js",
        integrity: "sha384-YxN8QQhcHcNsjiCT3Ez7wZ5FgJACob44ZYSuIRkoh3ym5kWhfWyHrltpp1I01ghC",
        body: include_bytes!("../static/waqf-htmx.js"),
    },
    Asset {
        name: "waqf-passkey.js",
        integrity: "sha384-lvzTIfxD4x+VdAJy5KHGmAjgTR9F9gGTq5jP68zmBqOfZqPzZ8e54PE0eGyqE8+y",
        body: include_bytes!("../static/waqf-passkey.js"),
    },
    Asset {
        name: "waqf-login.js",
        integrity: "sha384-EAcx3BBEWi8Fyfz057YIGNaRJMNlPC3nD/B6VKnJmmt0WOA762nKB063acIT7bru",
        body: include_bytes!("../static/waqf-login.js"),
    },
];

pub(crate) async fn serve(Path(file): Path<String>) -> Response {
    match SCRIPTS.iter().find(|asset| asset.name == file) {
        Some(asset) => ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], asset.body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
