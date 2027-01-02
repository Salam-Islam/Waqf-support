//! Scripts servis par l'application elle-même (jamais de CDN), avec leur empreinte SRI figée ici.
//! Le test `ac_p0_t7_htmx_served_with_sri` recalcule l'empreinte du fichier servi : un fichier modifié sans mise à jour de l'empreinte le fait échouer.

use axum::extract::Path;
use axum::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64;
use domain::accent::{Accent, Shades};
use sha2::{Digest, Sha384};

pub(crate) struct Asset {
    pub(crate) name: &'static str,
    pub(crate) integrity: &'static str,
    body: &'static [u8],
}

/// htmx 4.0.2 (paquet npm `htmx.org`, `dist/htmx.min.js`) puis l'extension maison qui l'adapte à la CSP. L'ordre compte.
/// `waqf-time.js` n'agit que sur la page d'une conversation (heures locales du fil) et sur les `time[data-local]` (journal d'audit) et le fuseau des heures calmes, `waqf-compose.js` que sur son champ de réponse (boutons de mise en forme, brouillon gardé dans l'onglet et enregistré toutes les 5 s, texte rendu après « Annuler l'envoi », présence « écrit »).
/// `waqf-keys.js` n'agit que sur les pages qui portent l'aide des raccourcis, `waqf-palette.js` que sur celles qui portent la palette `#palette` (les mêmes : tout l'outil sauf avant la connexion). `waqf-passkey.js` n'agit que sur les pages d'invitation et d'ajout de passkey (formulaire `#enrol`) et `/passkeys`, `waqf-login.js` que sur celle de connexion, `waqf-search.js` que sur la page « Demandes » (`main.recherche`). `waqf-nouvelles.js` n'agit que sur les pages qui portent la navigation (`.rail`), une fois les notifications activées, et sur leur bouton dans `/passkeys`.
pub(crate) const SCRIPTS: [Asset; 11] = [
    Asset {
        name: "htmx-4.0.2.min.js",
        integrity: "sha384-6NzMyCdh08UZ4b4M17SJJKQLdDijx4z2IqqKLKD0Q/PzCFQLpFuk3konY0WgqbTy",
        body: include_bytes!("../static/htmx-4.0.2.min.js"),
    },
    Asset {
        name: "waqf-htmx.js",
        integrity: "sha384-MCuo9rsz2bVt4q7hPwZsFH0+NzQj7s3vBlyc0iG9fCSly58I2kdbGt847MXElL28",
        body: include_bytes!("../static/waqf-htmx.js"),
    },
    Asset {
        name: "waqf-keys.js",
        integrity: "sha384-Hp7Aja3NdMRJv3oOUjtjFpdaFsK3Qj+JJc/8jJPRhULrs0v+mT69WllGjy1LosIT",
        body: include_bytes!("../static/waqf-keys.js"),
    },
    // Avant `waqf-compose.js`, qui lui rend les actions de macro au chargement (événement `restore`).
    Asset {
        name: "waqf-palette.js",
        integrity: "sha384-C0/zSU+avH1OKqmDNPl1FYRVlowiVDbZoEHLvxugr3SAg8yIJV38qZpWEWMpKmyH",
        body: include_bytes!("../static/waqf-palette.js"),
    },
    // « Parler » (P1-T25d) : n'agit que si la page en porte le bouton.
    Asset {
        name: "waqf-voix.js",
        integrity: "sha384-wBKH1vADIkmbcdJHoAwOCJvOEQyZkLX4FALFtb/5aBvrUWUgk+fLk44CpXWfzgfi",
        body: include_bytes!("../static/waqf-voix.js"),
    },
    Asset {
        name: "waqf-compose.js",
        integrity: "sha384-X8xTpN4iCT9PUkgyo2eF+SeCpaCjBMXVp5ZfwlocmsLZ/+McuHGCE6omDuRNPzU3",
        body: include_bytes!("../static/waqf-compose.js"),
    },
    Asset {
        name: "waqf-time.js",
        integrity: "sha384-3NzLOOzSJm9zlst2PVGjSMP66MlpcLKX+wvxuCQXptHkEDVSO+8AUlQNUs6uQgWn",
        body: include_bytes!("../static/waqf-time.js"),
    },
    Asset {
        name: "waqf-passkey.js",
        integrity: "sha384-Yzp9na8/45FoHAuqf2pdJwsKjvaa2Fdeuus4twZmFxvi29rbDuXxRaMtcI+PDCnz",
        body: include_bytes!("../static/waqf-passkey.js"),
    },
    Asset {
        name: "waqf-login.js",
        integrity: "sha384-c1EhB1e0PgqOOCmLRXILji1d1oZXaWfQ0P3UnlPhgS6yfn+iIRmDSsP9ATZcRM5T",
        body: include_bytes!("../static/waqf-login.js"),
    },
    Asset {
        name: "waqf-search.js",
        integrity: "sha384-29LwiK4Epq2WAPUUJQfoY3lqjs1fzn/qxP0LO8XN5rYkmgFUtgYZozCSG5uUCFV9",
        body: include_bytes!("../static/waqf-search.js"),
    },
    Asset {
        name: "waqf-nouvelles.js",
        integrity: "sha384-yisJCsEeHYNk/0tj3XQu2qi57eZuAGjcnmaqJW19XfT++w3Kza+7uZ7eL3RfBVYY",
        body: include_bytes!("../static/waqf-nouvelles.js"),
    },
];

/// Script du formulaire du site (P3-T2a), seul sur sa page et dernier écran du bot ; l'interface de l'équipe ne le charge pas.
pub(crate) const FORM_SCRIPT: Asset = Asset {
    name: "waqf-formulaire.js",
    integrity: "sha384-GYWBv/uDt1rB5V1oFV+IH/ZheXFAK7L/ZZc5UyCiI7SwH5Eojwc8W8noYPzDRV/6",
    body: include_bytes!("../static/waqf-formulaire.js"),
};

/// Script du parcours du bot (P5-T15c) : questions au visiteur.
pub(crate) const JOURNEY_SCRIPT: Asset = Asset {
    name: "waqf-parcours.js",
    integrity: "sha384-bam5TlQOJxRtjbIm9T7+8Mamq9L1ZAkAEbS0eIXONJtstslORjOQ1hvBNPBRG0qB",
    body: include_bytes!("../static/waqf-parcours.js"),
};

/// Aperçu du bot (P5-T9) : dit à l'éditeur la langue choisie dans le cadre et les numéros des blocs montrés, rien d'autre. La page publique ne le charge pas.
pub(crate) const PREVIEW_SCRIPT: Asset = Asset {
    name: "waqf-apercu.js",
    integrity: "sha384-/siylz/xpmaGC8/w27FZCRVuUtAkEyQgjzu6VeD1zaeB/tAMOJbfhGfBcMBJZ+FW",
    body: include_bytes!("../static/waqf-apercu.js"),
};

/// Script du dessin du bot dans l'éditeur (P5-T11), seul sur `/bot`.
pub(crate) const CANVAS_SCRIPT: Asset = Asset {
    name: "waqf-canevas.js",
    integrity: "sha384-E8Zxj2jmcJDiMqOyNVqSz8ZD9mEw+WQvmESxWD5Y82gcP23Xf2zKmltewhGkwyz2",
    body: include_bytes!("../static/waqf-canevas.js"),
};

/// Bloc choisi et son panneau, vue Plan et recherche dans l'éditeur (P5-T5a), seul sur `/bot`.
pub(crate) const EDITOR_SCRIPT: Asset = Asset {
    name: "waqf-editeur.js",
    integrity: "sha384-hfRDZfoT7AvZRiV/amqT4skrkZz7pXIfKFnPPACQxM63l4ru3FZpn1K9p7wrMs58",
    body: include_bytes!("../static/waqf-editeur.js"),
};

/// Ajouter, relier et retirer un bloc du bot (P5-T7b), avec le précédent.
pub(crate) const SHAPES_SCRIPT: Asset = Asset {
    name: "waqf-blocs.js",
    integrity: "sha384-WgRYIljuvqV18AGDhQEt2WLQ5gAcBUTARns1aD7FRC6JI9mNdziTu5MTy1CqtOW5",
    body: include_bytes!("../static/waqf-blocs.js"),
};

/// Plusieurs blocs du bot à la fois (P5-T7d3), avec les précédents.
pub(crate) const GROUP_SCRIPT: Asset = Asset {
    name: "waqf-groupe.js",
    integrity: "sha384-fYPWmOxNR3lje5Tno2MOIIq9/KK+B+fkV0d9Aane7BqIt+qUQKwerRy8m3MhUCFC",
    body: include_bytes!("../static/waqf-groupe.js"),
};

/// Écrire sur le bloc lui-même (P5-T18b), avec les précédents.
pub(crate) const WRITE_SCRIPT: Asset = Asset {
    name: "waqf-ecrire.js",
    integrity: "sha384-le0leg06mnRsEwghT6eLQcU+ej+ccdJhiuyhKlsoLknoieLZb1ArzU/wk3NnBXwv",
    body: include_bytes!("../static/waqf-ecrire.js"),
};

/// Le clic droit sur un bloc (P5-T18b), avec les précédents.
pub(crate) const MENU_SCRIPT: Asset = Asset {
    name: "waqf-menu.js",
    integrity: "sha384-+WcYU7jj21RQv0htydirTycsDc+NPo2pkmgB1FczleASg6rawj4+3QTcLsMzoLKB",
    body: include_bytes!("../static/waqf-menu.js"),
};

/// Modifier le bot à plusieurs (P5-T12b), avec les précédents.
pub(crate) const COLLEAGUES_SCRIPT: Asset = Asset {
    name: "waqf-collegues.js",
    integrity: "sha384-dHnB/AMJP98Y0pzHKiYst5PbOxzovcPlrZeIt5NDPzU2Wqo4itL8Q05DpUnLSeTI",
    body: include_bytes!("../static/waqf-collegues.js"),
};

/// Gestes de l'éditeur du bot (P5-T7), seul sur `/bot`, pour qui modifie le bot.
pub(crate) const GESTURES_SCRIPT: Asset = Asset {
    name: "waqf-gestes.js",
    integrity: "sha384-xTrpvmBxSz4ANGcUNeSQuRHcmKx8ttxHlLNUpYMU6zPekAd+LPkbDOvrsER9cH4L",
    body: include_bytes!("../static/waqf-gestes.js"),
};

/// Envoi du logo (P2-T35b) ou d'une capture de réponse type (P1-T21f6), seul sur leurs pages.
pub(crate) const IMAGE_SCRIPT: Asset = Asset {
    name: "waqf-image.js",
    integrity: "sha384-wokN1v0KcKg5UfArsMt+9WNPg1XTt/az8kGpDWUQtCXM6sT8K/6zYlBWg7MRuOiU",
    body: include_bytes!("../static/waqf-image.js"),
};

/// Petites aides des pages de réglages (P1-T27e) : des heures dites en jours, nom du fichier choisi, repli ouvert par un lien direct.
pub(crate) const SETTINGS_SCRIPT: Asset = Asset {
    name: "waqf-reglages.js",
    integrity: "sha384-6nQzxmrycO4ek0jefuAkG30NlQEYdPoLT4L1T3I05SRO0TaQ/s35qI2+DJUt7afM",
    body: include_bytes!("../static/waqf-reglages.js"),
};

/// Filtre de la liste des réponses types (P1-T30).
pub(crate) const RESPONSES_SCRIPT: Asset = Asset {
    name: "waqf-reponses.js",
    integrity: "sha384-0t5ajCb4nxxfj7VhHuyLQU03a3bYP3Au9vbZHInZ9ZeBeXaCVGSek9NSdJjjXPq8",
    body: include_bytes!("../static/waqf-reponses.js"),
};

/// Script de l'accueil du cadre (P3-T5) : transmet Échap au bouton du site, rien d'autre.
pub(crate) const HOME_SCRIPT: Asset = Asset {
    name: "waqf-accueil.js",
    integrity: "sha384-ctRaZLEC/6P2j2eksJjx4bXpv9w19JlW8Wdfwayc+2WY3fgY8xDkLOnN069PpzoY",
    body: include_bytes!("../static/waqf-accueil.js"),
};

/// Feuille de style unique de l'interface (P1-T8d) : propriétés logiques seulement (le RTL n'a pas de règle à part),
/// aucune ressource externe (les polices sont dans `FONT_STYLESHEET`). Son empreinte est figée ici et vérifiée par `ac_p1_t8d_stylesheet_served_with_sri`.
pub(crate) const STYLESHEET: Asset = Asset {
    name: "waqf.css",
    integrity: "sha384-RgeVWrBtIIexDigfBQKK/efoFHz0COYvcp9OI4kSnTJYMQEi37i+rE5FgKdZxSoy",
    body: include_bytes!("../static/waqf.css"),
};

/// Polices de l'interface (P1-T21a) : `@font-face` de Readex Pro et IBM Plex Mono. Feuille à part, car c'est la
/// seule qui a le droit de contenir `url(` (vers `/static/` seulement, test `ac_p1_t21_fonts_stylesheet_only_local_urls`).
pub(crate) const FONT_STYLESHEET: Asset = Asset {
    name: "waqf-fonts.css",
    integrity: "sha384-c32nj1trmBGH3YY8jWD32JyogIqXCoBtcUwkRy+lZloHE+gr1+/4ILUP3se8VKjk",
    body: include_bytes!("../static/waqf-fonts.css"),
};

/// Pages publiques : une feuille à part et courte, sans rien de l'outil de l'équipe. Ses jetons
/// sont ceux de `docs/design/jetons.json` (test `ac_p4_t2_stylesheet_small_and_on_tokens`).
pub(crate) const HELP_STYLESHEET: Asset = Asset {
    name: "waqf-aide.css",
    integrity: "sha384-0cgh/u0a3IOuI/e8KZmGCCTS8xQ75GRXXB9iwjvgzspP5VJ6rGLjXdQlqmf7UGGL",
    body: include_bytes!("../static/waqf-aide.css"),
};

/// Écrire et suivre (accueil du cadre, formulaire, bot, suivi ; P3-T6) : en plus de la précédente, que les articles lisent seule.
pub(crate) const REQUEST_STYLESHEET: Asset = Asset {
    name: "waqf-demande.css",
    integrity: "sha384-0wCR0aTaR9QIUX4YPm2hhR2H6LUvVG19yivRf+1Z2m9OkCrm0qT6wL9GBbs+na8r",
    body: include_bytes!("../static/waqf-demande.css"),
};

/// Écrans du bot, page publique et aperçu de l'équipe : en plus de la feuille des pages publiques, qui a les jetons.
pub(crate) const JOURNEY_STYLESHEET: Asset = Asset {
    name: "waqf-bot.css",
    integrity: "sha384-Xm2594cg8fsqh/k2TfFQ4dfOLezBE1GjGnyR88j+sTFik5Tw1sUHGQoqHp5E5BPP",
    body: include_bytes!("../static/waqf-bot.css"),
};

/// Site inventé qui montre le bot à l'équipe (P5-T5e), seuls sur `/bot/site`.
pub(crate) const SITE_STYLESHEET: Asset = Asset {
    name: "waqf-site.css",
    integrity: "sha384-7tEgbJ+fET5Z7lZmKfQD5F5la9JvPNj9jPqNnnCgr+0IOQguUVf9HscJtcetrTdP",
    body: include_bytes!("../static/waqf-site.css"),
};
pub(crate) const RIGHTS_SCRIPT: Asset = Asset {
    name: "waqf-droits.js",
    integrity: "sha384-5VRPw8tZ9Tx/NmT8YGnXUnaZ0bpdNBUQvb7nM4OvI1YMkogtc4HU3E6HIcNSJ6Hk",
    body: include_bytes!("../static/waqf-droits.js"),
};
pub(crate) const SITE_SCRIPT: Asset = Asset {
    name: "waqf-site.js",
    integrity: "sha384-K8XMXVkfwXjWZ/TrPuM5SaDZy/qnfTveUtS6grFM+I8vc+YKRnVMKxb7aHzAiRtc",
    body: include_bytes!("../static/waqf-site.js"),
};

/// Fichiers de police (paquets npm de Fontsource `@fontsource-variable/readex-pro` 5.3.1 et
/// `@fontsource/ibm-plex-mono` 5.3.2), non modifiés, seulement renommés. Une feuille de style ne peut pas porter
/// d'empreinte SRI pour ses `url(` : l'empreinte de chaque fichier est figée dans le test `ac_p1_t21_fonts_served_with_fixed_hash`.
const FONTS: [(&str, &[u8]); 4] = [
    ("readex-pro-latin.woff2", include_bytes!("../static/fonts/readex-pro-latin.woff2")),
    ("readex-pro-latin-ext.woff2", include_bytes!("../static/fonts/readex-pro-latin-ext.woff2")),
    ("readex-pro-arabic.woff2", include_bytes!("../static/fonts/readex-pro-arabic.woff2")),
    ("plex-mono-400.woff2", include_bytes!("../static/fonts/plex-mono-400.woff2")),
];
/// Licence des polices (SIL OFL 1.1), servie avec elles.
const FONT_LICENCE: (&str, &[u8]) = ("OFL.txt", include_bytes!("../static/fonts/OFL.txt"));
/// Icônes au trait de l'interface (P1-T8e) : un seul fichier, appelé par `<use href>` depuis les gabarits. Sans script,
/// sans style et sans adresse externe (test `ac_p1_t8e_icon_sprite_served_and_complete`).
const ICONS: (&str, &[u8]) = ("waqf-icons.svg", include_bytes!("../static/waqf-icons.svg"));
/// Icône de l'outil installé (P2-T12c) : l'étoile sur fond nuit, dessin dans les quatre cinquièmes du centre, que le téléphone peut
/// découper en rond. Servie aussi à l'iPhone (`apple-touch-icon`).
const APP_ICONS: [(&str, &[u8]); 2] = [
    ("waqf-app-192.png", include_bytes!("../static/waqf-app-192.png")),
    ("waqf-app-512.png", include_bytes!("../static/waqf-app-512.png")),
];
/// Un fichier de police ne change jamais sous le même nom : le navigateur peut le garder un an.
const FONT_CACHE: &str = "public, max-age=31536000, immutable";

/// Nom de la feuille d'une couleur, entre ces deux textes : ses six chiffres.
const ACCENT_NAME: (&str, &str) = ("waqf-couleur-", ".css");

/// La couleur de l'organisation (P2-T35b) : une feuille de quatre jetons, chargée après celle de la page. Tout est dans son nom, sans
/// lire la base ; son empreinte est calculée avec elle.
pub(crate) struct AccentSheet {
    /// `#rrggbb`.
    pub(crate) colour: String,
    pub(crate) name: String,
    pub(crate) integrity: String,
}

impl AccentSheet {
    pub(crate) fn new(accent: Accent) -> Self {
        let colour = accent.hex();
        let name = format!("{}{}{}", ACCENT_NAME.0, colour.trim_start_matches('#'), ACCENT_NAME.1);
        let hash = Sha384::digest(accent_css(accent).as_bytes());
        Self { colour, name, integrity: format!("sha384-{}", BASE64.encode(&hash)) }
    }
}

fn accent_css(accent: Accent) -> String {
    let tokens = |shades: Shades| {
        format!(
            ":root {{ --action: {}; --action-fort: {}; --action-fond: {}; --sur-action: {}; }}",
            shades.action.hex(),
            shades.strong.hex(),
            shades.ground.hex(),
            shades.on.hex()
        )
    };
    let (light, dark) = (tokens(accent.light()), tokens(accent.dark()));
    format!("{light}\n@media screen and (prefers-color-scheme: dark) {{ {dark} }}\n")
}

/// La couleur que nomme ce fichier, écrite comme l'outil l'écrit et lisible.
fn named_accent(file: &str) -> Option<Accent> {
    let digits = file.strip_prefix(ACCENT_NAME.0)?.strip_suffix(ACCENT_NAME.1)?;
    let colour = format!("#{digits}");
    Accent::parse(&colour).ok().filter(|accent| accent.hex() == colour)
}

/// `Access-Control-Allow-Origin: *` : ces fichiers sont publics et les mêmes pour tous ; l'aperçu du bot (P5-T5b), cadre isolé donc
/// d'une autre origine, ne peut vérifier leur empreinte ni charger les polices qu'à cette condition.
pub(crate) async fn serve(Path(file): Path<String>) -> Response {
    let mut response = file_of(&file);
    response.headers_mut().insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    response
}

fn file_of(file: &str) -> Response {
    let sheets =
        [&STYLESHEET, &FONT_STYLESHEET, &HELP_STYLESHEET, &REQUEST_STYLESHEET, &JOURNEY_STYLESHEET, &SITE_STYLESHEET];
    if let Some(sheet) = sheets.into_iter().find(|sheet| sheet.name == file) {
        return ([(CONTENT_TYPE, "text/css; charset=utf-8")], sheet.body).into_response();
    }
    if let Some(accent) = named_accent(file) {
        return ([(CONTENT_TYPE, "text/css; charset=utf-8")], accent_css(accent)).into_response();
    }
    if let Some((_, body)) = FONTS.iter().find(|(name, _)| *name == file) {
        return ([(CONTENT_TYPE, "font/woff2"), (CACHE_CONTROL, FONT_CACHE)], *body).into_response();
    }
    if let Some((_, body)) = APP_ICONS.iter().find(|(name, _)| *name == file) {
        return ([(CONTENT_TYPE, "image/png")], *body).into_response();
    }
    if file == ICONS.0 {
        return ([(CONTENT_TYPE, "image/svg+xml")], ICONS.1).into_response();
    }
    if file == FONT_LICENCE.0 {
        return ([(CONTENT_TYPE, "text/plain; charset=utf-8")], FONT_LICENCE.1).into_response();
    }
    match SCRIPTS
        .iter()
        .chain([
            &FORM_SCRIPT,
            &JOURNEY_SCRIPT,
            &PREVIEW_SCRIPT,
            &CANVAS_SCRIPT,
            &EDITOR_SCRIPT,
            &GESTURES_SCRIPT,
            &SHAPES_SCRIPT,
            &GROUP_SCRIPT,
            &WRITE_SCRIPT,
            &MENU_SCRIPT,
            &COLLEAGUES_SCRIPT,
            &HOME_SCRIPT,
            &IMAGE_SCRIPT,
            &SETTINGS_SCRIPT,
            &RESPONSES_SCRIPT,
            &SITE_SCRIPT,
            &RIGHTS_SCRIPT,
        ])
        .find(|asset| asset.name == file)
    {
        Some(asset) => ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], asset.body).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
