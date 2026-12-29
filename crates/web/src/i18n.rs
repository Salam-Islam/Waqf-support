//! Langue de l'interface (Fluent, NFR-5) : FR, AR, EN. Le choix de l'agent (menu du profil, cookie `__Host-waqf-lang`,
//! P1-T20d) passe avant `Accept-Language`.

use axum::http::HeaderMap;
use axum::http::header::{ACCEPT_LANGUAGE, COOKIE};
use domain::Locale;
use domain::service_settings::ServiceSettings;
use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};
use store::service_settings::Live;
use unic_langid::LanguageIdentifier;

/// Langues livrées. La première sert par défaut.
const CATALOGS: [(&str, &str); 3] = [
    ("fr", include_str!("../locales/fr.ftl")),
    ("ar", include_str!("../locales/ar.ftl")),
    ("en", include_str!("../locales/en.ftl")),
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("traductions « {0} » illisibles")]
pub struct I18nError(&'static str);

struct Catalog {
    locale: Locale,
    bundle: FluentBundle<FluentResource>,
}

pub(crate) struct I18n {
    catalogs: Vec<Catalog>,
    /// Porte le nom de l'outil en vigueur.
    live: Live,
}

impl I18n {
    pub(crate) fn load() -> Result<Self, I18nError> {
        let mut catalogs = Vec::new();
        for (code, source) in CATALOGS {
            let langid: LanguageIdentifier = code.parse().map_err(|_| I18nError(code))?;
            let mut bundle = FluentBundle::new_concurrent(vec![langid]);
            // Les seules valeurs insérées sont un nombre ou un nom de langue déjà traduit : rien à isoler.
            bundle.set_use_isolating(false);
            bundle
                .add_resource(FluentResource::try_new(source.to_owned()).map_err(|_| I18nError(code))?)
                .map_err(|_| I18nError(code))?;
            catalogs.push(Catalog { locale: Locale::parse(code).map_err(|_| I18nError(code))?, bundle });
        }
        Ok(Self { catalogs, live: Live::new(ServiceSettings::default()) })
    }

    /// Le nom de l'outil vient des réglages `live`.
    pub(crate) fn named_by(self, live: Live) -> Self {
        Self { live, ..self }
    }

    fn tr<'a>(&'a self, catalog: Option<&'a Catalog>) -> Tr<'a> {
        Tr(catalog, &self.live)
    }

    /// Langue choisie par l'agent si elle est livrée, sinon la première langue livrée citée par le navigateur (ordre de
    /// l'en-tête), sinon le français.
    pub(crate) fn negotiate(&self, headers: &HeaderMap) -> Tr<'_> {
        if let Some(chosen) =
            chosen_language(headers).and_then(|code| self.catalogs.iter().find(|c| c.locale.as_str() == code))
        {
            return self.tr(Some(chosen));
        }
        self.negotiate_browser(headers)
    }

    /// Comme `negotiate`, sans lire aucun cookie : pour les adresses publiques.
    pub(crate) fn negotiate_browser(&self, headers: &HeaderMap) -> Tr<'_> {
        let wanted = headers.get(ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        let tags = wanted.split(',').filter_map(|item| Locale::parse(item.split(';').next()?.trim()).ok());
        let chosen = tags.filter_map(|locale| self.catalogs.iter().find(|c| c.locale == locale)).next();
        self.tr(chosen.or_else(|| self.catalogs.first()))
    }

    /// La langue d'une adresse publique (P4-T2a), sans rien lire du navigateur ; l'anglais si elle n'est pas livrée.
    pub(crate) fn of_address(&self, code: &str) -> Tr<'_> {
        let find = |code: &str| self.catalogs.iter().find(|c| c.locale.as_str() == code);
        self.tr(find(code).or_else(|| find("en")))
    }
}

/// Cookie du choix de langue (P1-T20d) : une des langues livrées, rien d'autre.
pub(crate) const LANGUAGE_COOKIE: &str = "__Host-waqf-lang";

/// Code d'une langue livrée, ou `None`.
pub(crate) fn shipped(code: &str) -> Option<&'static str> {
    CATALOGS.into_iter().map(|(known, _)| known).find(|known| *known == code)
}

/// Langue du cookie de choix, si c'est une langue livrée.
fn chosen_language(headers: &HeaderMap) -> Option<&'static str> {
    let pairs = headers.get_all(COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';'));
    pairs.filter_map(|pair| pair.trim().strip_prefix(LANGUAGE_COOKIE)?.strip_prefix('=')).find_map(shipped)
}

/// Traducteur d'une page. `None` seulement si aucun catalogue n'est chargé (impossible après `load`).
pub(crate) struct Tr<'a>(Option<&'a Catalog>, &'a Live);

impl Tr<'_> {
    pub(crate) fn lang(&self) -> &str {
        self.0.map_or("fr", |c| c.locale.as_str())
    }

    pub(crate) fn dir(&self) -> &'static str {
        if self.0.is_some_and(|c| c.locale.is_rtl()) { "rtl" } else { "ltr" }
    }

    /// Le nom donné à l'outil par l'organisation (P2-T35a), sinon celui d'origine dans la langue de la page.
    pub(crate) fn app_name(&self) -> String {
        self.1.tool().chosen().map_or_else(|| self.msg("app-name"), str::to_owned)
    }

    /// Texte du message `id` ; l'identifiant lui-même s'il manque (visible en test, jamais une panique).
    pub(crate) fn msg(&self, id: &str) -> String {
        self.format(id, None)
    }

    /// Le même, avec sa valeur `$v` (un nombre choisit la bonne forme du pluriel).
    pub(crate) fn with<'v>(&'v self, id: &str, value: impl Into<FluentValue<'v>>) -> String {
        let mut args = FluentArgs::new();
        args.set("v", value);
        self.format(id, Some(&args))
    }

    fn format(&self, id: &str, args: Option<&FluentArgs<'_>>) -> String {
        let Some(catalog) = self.0 else { return id.to_owned() };
        let Some(pattern) = catalog.bundle.get_message(id).and_then(|m| m.value()) else { return id.to_owned() };
        let mut errors = Vec::new();
        catalog.bundle.format_pattern(pattern, args, &mut errors).into_owned()
    }

    /// Le même jour, mois abrégé (« 23 déc. 2026 ») : liste des demandes, où la place manque (P1-T22j).
    pub(crate) fn brief_day(&self, iso: &str) -> String {
        self.written_day(iso, "months-brief")
    }

    /// Un jour `AAAA-MM-JJ` en toutes lettres (« 23 décembre 2026 ») ; ce qui suit (une heure) est gardé, et un texte
    /// d'une autre forme rendu tel quel.
    pub(crate) fn day(&self, iso: &str) -> String {
        self.written_day(iso, "months")
    }

    fn written_day(&self, iso: &str, months: &'static str) -> String {
        let read = || {
            let (date, rest) = iso.split_at_checked(10)?;
            let mut parts = date.split('-');
            let year = parts.next()?;
            let month = parts.next()?.parse::<usize>().ok()?.checked_sub(1)?;
            let day = parts.next()?.parse::<u8>().ok()?;
            let months = self.msg(months);
            let first = if day == 1 && self.lang() == "fr" { "er" } else { "" };
            Some(format!("{day}{first} {} {year}{rest}", months.split(' ').nth(month)?))
        };
        read().unwrap_or_else(|| iso.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::CATALOGS;

    #[test]
    fn ac_p1_t22_days_are_written_out() -> Result<(), super::I18nError> {
        let i18n = super::I18n::load()?;
        let day = |lang: &str, iso: &str| {
            let mut headers = axum::http::HeaderMap::new();
            headers.extend(lang.parse().ok().map(|lang| (axum::http::header::ACCEPT_LANGUAGE, lang)));
            i18n.negotiate(&headers).day(iso)
        };
        assert_eq!(day("fr", "2026-12-23"), "23 décembre 2026");
        assert_eq!(day("fr", "2027-01-01 08:05"), "1er janvier 2027 08:05");
        assert_eq!(day("en", "2026-02-01"), "1 February 2026");
        assert_eq!(day("ar", "2026-08-09"), "9 أغسطس 2026");
        for odd in ["", "—", "2026-13-01", "2026-00-01", "hier matin même", "éééééééé"] {
            assert_eq!(day("fr", odd), odd);
        }
        Ok(())
    }

    #[test]
    fn ac_p1_t22_arabic_one_and_two_have_their_own_form() -> Result<(), super::I18nError> {
        let i18n = super::I18n::load()?;
        let mut headers = axum::http::HeaderMap::new();
        headers.extend("ar".parse().ok().map(|lang| (axum::http::header::ACCEPT_LANGUAGE, lang)));
        let tr = i18n.negotiate(&headers);
        for (id, one, two) in [
            ("changes-count", "تغيير واحد", "تغييران"),
            ("settings-hours", "ساعة واحدة", "ساعتان"),
            ("settings-days", "يوم واحد", "يومان"),
            ("reports-weeks", "أسبوع", "أسبوعان"),
        ] {
            assert_eq!(tr.with(id, 1), one, "{id}");
            assert_eq!(tr.with(id, 2), two, "{id}");
        }
        Ok(())
    }

    #[test]
    fn ac_p1_t22_brief_days_fit_the_list() -> Result<(), super::I18nError> {
        let i18n = super::I18n::load()?;
        for (lang, iso, brief) in [
            ("fr", "2026-12-20", "20 déc. 2026"),
            ("fr", "2026-05-01", "1er mai 2026"),
            ("en", "2026-09-02", "2 Sep 2026"),
            ("ar", "2026-08-09", "9 أغسطس 2026"),
            ("fr", "", ""),
        ] {
            let mut headers = axum::http::HeaderMap::new();
            headers.extend(lang.parse().ok().map(|lang| (axum::http::header::ACCEPT_LANGUAGE, lang)));
            assert_eq!(i18n.negotiate(&headers).brief_day(iso), brief);
        }
        Ok(())
    }

    #[test]
    fn ac_p1_t22_twelve_months_in_every_language() {
        for (code, source) in CATALOGS {
            for key in ["months = ", "months-brief = "] {
                let months = source.lines().find_map(|line| line.strip_prefix(key)).unwrap_or_default();
                assert_eq!(months.split(' ').count(), 12, "{code} : {key}");
            }
        }
    }

    fn ids(source: &str) -> Vec<&str> {
        source.lines().filter_map(|l| l.split_once(" = ")).map(|(id, _)| id).collect()
    }

    #[test]
    fn ac_p0_t7_same_messages_in_every_language() {
        let (_, reference) = CATALOGS[0];
        for (code, source) in CATALOGS {
            assert_eq!(ids(source), ids(reference), "messages de « {code} » différents de ceux du français");
        }
    }
}
