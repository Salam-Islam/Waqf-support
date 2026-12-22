//! Scripts servis par l'application elle-même (jamais de CDN), avec leur empreinte SRI figée ici.
//! Le test `ac_p0_t7_htmx_served_with_sri` recalcule l'empreinte du fichier servi : un fichier modifié sans mise à jour de l'empreinte le fait échouer.

use axum::extract::Path;
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};

pub(crate) struct Asset {
    pub(crate) name: &'static str,
    pub(crate) integrity: &'static str,
    body: &'static [u8],
}

/// htmx 4.0.2 (paquet npm `htmx.org`, `dist/htmx.min.js`) puis l'extension maison qui l'adapte à la CSP. L'ordre compte.
/// `waqf-time.js` n'agit que sur la page d'une conversation (heures locales du fil), `waqf-compose.js` que sur son champ de réponse (boutons de mise en forme, brouillon gardé dans l'onglet et enregistré toutes les 5 s, texte rendu après « Annuler l'envoi », présence « écrit »).
/// `waqf-keys.js` n'agit que sur les pages qui portent l'aide des raccourcis (inbox, conversation), `waqf-palette.js` que sur celles qui portent la palette `#palette` (les mêmes). `waqf-passkey.js` n'agit que sur les pages d'invitation et d'ajout de passkey (formulaire `#enrol`) et `/passkeys`, `waqf-login.js` que sur celle de connexion, `waqf-search.js` que sur la page « Demandes » (`main.recherche`).
pub(crate) const SCRIPTS: [Asset; 9] = [
    Asset {
        name: "htmx-4.0.2.min.js",
        integrity: "sha384-6NzMyCdh08UZ4b4M17SJJKQLdDijx4z2IqqKLKD0Q/PzCFQLpFuk3konY0WgqbTy",
        body: include_bytes!("../static/htmx-4.0.2.min.js"),
    },
    Asset {
        name: "waqf-htmx.js",
        integrity: "sha384-uXLxzkfa4cXwHiuv1TGxoD/3eaXTphwLlirRGaLjqj5c2BKO2HWz4UdPekwj8W8A",
        body: include_bytes!("../static/waqf-htmx.js"),
    },
    Asset {
        name: "waqf-keys.js",
        integrity: "sha384-YWsonS8Dnw2VHAr9PA8xfsAnbFEajpkgAVB+CckxU222mjKXe3n79DPzO7sMm1ss",
        body: include_bytes!("../static/waqf-keys.js"),
    },
    Asset {
        name: "waqf-palette.js",
        integrity: "sha384-Frdlflcs+mPB5AAZ9V2QOZ2TodM8zZxv1Kmc3kQTHuRHOv59BiIrDtA8qoUG/Ics",
        body: include_bytes!("../static/waqf-palette.js"),
    },
    Asset {
        name: "waqf-compose.js",
        integrity: "sha384-elR2iFQPpk7A/QKl02Qmx8kU/HMXK/ObtXm5BKfvvzzl4npJ0HBlLULpiLnUspWl",
        body: include_bytes!("../static/waqf-compose.js"),
    },
    Asset {
        name: "waqf-time.js",
        integrity: "sha384-4xvpmZzGbDkEIPKCm4pcNsvcBRNQuBwQs0FYvgxRTXUQM5Hn9ESw4dedNGvybJ49",
        body: include_bytes!("../static/waqf-time.js"),
    },
    Asset {
        name: "waqf-passkey.js",
        integrity: "sha384-wxVWEHZdgyB9yZ8XY5/xSwJzpBjwf2qfihp+uHuWc0wkI8Df+a78bQqZox7vS3t4",
        body: include_bytes!("../static/waqf-passkey.js"),
    },
    Asset {
        name: "waqf-login.js",
        integrity: "sha384-c1EhB1e0PgqOOCmLRXILji1d1oZXaWfQ0P3UnlPhgS6yfn+iIRmDSsP9ATZcRM5T",
        body: include_bytes!("../static/waqf-login.js"),
    },
    Asset {
        name: "waqf-search.js",
        integrity: "sha384-5Z9EReJL1Ug7i22a6nIk18CoXpxJmEiTOB08zRDnJJwFhoCabGQVqqyy56+KZSQB",
        body: include_bytes!("../static/waqf-search.js"),
    },
];

/// Feuille de style unique de l'interface (P1-T8d) : propriétés logiques seulement (le RTL n'a pas de règle à part),
/// aucune ressource externe (les polices sont dans `FONT_STYLESHEET`). Son empreinte est figée ici et vérifiée par `ac_p1_t8d_stylesheet_served_with_sri`.
pub(crate) const STYLESHEET: Asset = Asset {
    name: "waqf.css",
    integrity: "sha384-EBvdusV0+2BHsZB6tpgb+PtypD09BvkrTrLhv9kvoSFsqNknw9Is/liV5g1eGNm2",
    body: include_bytes!("../static/waqf.css"),
};

/// Polices de l'interface (P1-T21a) : `@font-face` de Readex Pro, Markazi Text et IBM Plex Mono. Feuille à part, car c'est la
/// seule qui a le droit de contenir `url(` (vers `/static/` seulement, test `ac_p1_t21_fonts_stylesheet_only_local_urls`).
pub(crate) const FONT_STYLESHEET: Asset = Asset {
    name: "waqf-fonts.css",
    integrity: "sha384-vV4E5GpQs5gTasCQtmTBB2HpjSJRnV6MSiuEKNzysRITfus+IUvmTB+gl7xciu2x",
    body: include_bytes!("../static/waqf-fonts.css"),
};

/// Fichiers de police (paquets npm de Fontsource `@fontsource-variable/readex-pro` 5.3.1, `@fontsource-variable/markazi-text`
/// 5.3.1 et `@fontsource/ibm-plex-mono` 5.3.2), non modifiés, seulement renommés. Une feuille de style ne peut pas porter
/// d'empreinte SRI pour ses `url(` : l'empreinte de chaque fichier est figée dans le test `ac_p1_t21_fonts_served_with_fixed_hash`.
const FONTS: [(&str, &[u8]); 7] = [
    ("readex-pro-latin.woff2", include_bytes!("../static/fonts/readex-pro-latin.woff2")),
    ("readex-pro-latin-ext.woff2", include_bytes!("../static/fonts/readex-pro-latin-ext.woff2")),
    ("readex-pro-arabic.woff2", include_bytes!("../static/fonts/readex-pro-arabic.woff2")),
    ("markazi-text-latin.woff2", include_bytes!("../static/fonts/markazi-text-latin.woff2")),
    ("markazi-text-latin-ext.woff2", include_bytes!("../static/fonts/markazi-text-latin-ext.woff2")),
    ("markazi-text-arabic.woff2", include_bytes!("../static/fonts/markazi-text-arabic.woff2")),
    ("plex-mono-400.woff2", include_bytes!("../static/fonts/plex-mono-400.woff2")),
];
/// Licence des polices (SIL OFL 1.1), servie avec elles.
const FONT_LICENCE: (&str, &[u8]) = ("OFL.txt", include_bytes!("../static/fonts/OFL.txt"));
/// Icônes au trait de l'interface (P1-T8e) : un seul fichier, appelé par `<use href>` depuis les gabarits. Sans script,
/// sans style et sans adresse externe (test `ac_p1_t8e_icon_sprite_served_and_complete`).
const ICONS: (&str, &[u8]) = ("waqf-icons.svg", include_bytes!("../static/waqf-icons.svg"));
/// Un fichier de police ne change jamais sous le même nom : le navigateur peut le garder un an.
const FONT_CACHE: &str = "public, max-age=31536000, immutable";

pub(crate) async fn serve(Path(file): Path<String>) -> Response {
    if let Some(sheet) = [&STYLESHEET, &FONT_STYLESHEET].into_iter().find(|sheet| sheet.name == file) {
        return ([(CONTENT_TYPE, "text/css; charset=utf-8")], sheet.body).into_response();
    }
    if let Some((_, body)) = FONTS.iter().find(|(name, _)| *name == file) {
        return ([(CONTENT_TYPE, "font/woff2"), (CACHE_CONTROL, FONT_CACHE)], *body).into_response();
    }
    if file == ICONS.0 {
        return ([(CONTENT_TYPE, "image/svg+xml")], ICONS.1).into_response();
    }
    if file == FONT_LICENCE.0 {
        return ([(CONTENT_TYPE, "text/plain; charset=utf-8")], FONT_LICENCE.1).into_response();
    }
    match SCRIPTS.iter().find(|asset| asset.name == file) {
        Some(asset) => ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], asset.body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
