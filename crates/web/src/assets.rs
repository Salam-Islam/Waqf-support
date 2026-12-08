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
/// `waqf-keys.js` n'agit que sur les pages qui portent l'aide des raccourcis (inbox, conversation), `waqf-palette.js` que sur celles qui portent la palette `#palette` (les mêmes). `waqf-passkey.js` n'agit que sur les pages d'invitation et d'ajout de passkey (formulaire `#enrol`) et `/passkeys`, `waqf-login.js` que sur celle de connexion.
pub(crate) const SCRIPTS: [Asset; 6] = [
    Asset {
        name: "htmx-4.0.2.min.js",
        integrity: "sha384-6NzMyCdh08UZ4b4M17SJJKQLdDijx4z2IqqKLKD0Q/PzCFQLpFuk3konY0WgqbTy",
        body: include_bytes!("../static/htmx-4.0.2.min.js"),
    },
    Asset {
        name: "waqf-htmx.js",
        integrity: "sha384-rxqy1i11shWngHtVNXrV68PyCFCCYPSI4v2+89txmfxivxsY4DtvqJRvtNCufGum",
        body: include_bytes!("../static/waqf-htmx.js"),
    },
    Asset {
        name: "waqf-keys.js",
        integrity: "sha384-a9ruakBVIUTSjuY9Y6hohB6ZQlkppjv60WnJL1mWEOHC6c2m9RbJOscfCRHGrsBO",
        body: include_bytes!("../static/waqf-keys.js"),
    },
    Asset {
        name: "waqf-palette.js",
        integrity: "sha384-m1KVK+hYg9qAk2nfgwAq1gxaD/t+0S9Js6STDOpGw+5FrdnU9w0yAd06bSEqI4wD",
        body: include_bytes!("../static/waqf-palette.js"),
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

/// Feuille de style unique de l'interface (P1-T8d) : propriétés logiques seulement (le RTL n'a pas de règle à part),
/// polices du système, aucune ressource externe. Son empreinte est figée ici et vérifiée par `ac_p1_t8d_stylesheet_served_with_sri`.
pub(crate) const STYLESHEET: Asset = Asset {
    name: "waqf.css",
    integrity: "sha384-ZMx8Upu7hRaA0cMX1Dge0snvEesePdGT8f5wEAilkNLeGLv6jUpAAY9tL6y47CQ7",
    body: include_bytes!("../static/waqf.css"),
};

pub(crate) async fn serve(Path(file): Path<String>) -> Response {
    if file == STYLESHEET.name {
        return ([(CONTENT_TYPE, "text/css; charset=utf-8")], STYLESHEET.body).into_response();
    }
    match SCRIPTS.iter().find(|asset| asset.name == file) {
        Some(asset) => ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], asset.body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
