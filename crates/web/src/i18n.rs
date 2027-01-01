//! Langue de l'interface (Fluent, NFR-5) : FR, AR, EN. Le choix de l'agent (menu du profil, cookie `__Host-waqf-lang`,
//! P1-T20d) passe avant `Accept-Language`. Seules les langues proposées par l'organisation (P2-T41) se choisissent.

use axum::http::HeaderMap;
use axum::http::header::{ACCEPT_LANGUAGE, COOKIE};
use domain::Locale;
use domain::languages::Language;
use domain::service_settings::ServiceSettings;
use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};
use store::service_settings::Live;
use unic_langid::LanguageIdentifier;

use crate::assets::AccentSheet;

/// Langues livrées, celles de `domain::languages::SHIPPED`.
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
            // Les seules valeurs insérées sont un nombre, un nom de langue déjà traduit, ou un nom isolé par l'appelant (`AiPlace::say`).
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

    fn find(&self, code: &str) -> Option<&Catalog> {
        self.catalogs.iter().find(|catalog| catalog.locale.as_str() == code)
    }

    /// Langue choisie par l'agent si elle est proposée, sinon la première langue proposée citée par le navigateur (ordre de
    /// l'en-tête), sinon celle par défaut de l'organisation.
    pub(crate) fn negotiate(&self, headers: &HeaderMap) -> Tr<'_> {
        chosen_language(headers).and_then(|code| self.offered(code)).unwrap_or_else(|| self.negotiate_browser(headers))
    }

    /// Cette langue, si l'organisation la propose.
    pub(crate) fn offered(&self, code: &str) -> Option<Tr<'_>> {
        let code = self.live.languages().find(code)?;
        self.find(code).map(|catalog| self.tr(Some(catalog)))
    }

    /// Comme `negotiate`, sans lire aucun cookie : pour les adresses publiques.
    pub(crate) fn negotiate_browser(&self, headers: &HeaderMap) -> Tr<'_> {
        let wanted = headers.get(ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        let tags = wanted.split(',').filter_map(|item| Locale::parse(item.split(';').next()?.trim()).ok());
        let languages = self.live.languages();
        let chosen = tags.filter_map(|locale| languages.find(locale.as_str())).next();
        self.tr(self.find(chosen.unwrap_or(languages.default_code())))
    }

    /// La langue d'un contenu à son adresse (article P4-T2a, bot, politique), sans rien lire du navigateur : le contenu a ses
    /// propres langues, proposées ou non par l'organisation. Non livrée : l'anglais s'il est proposé, sinon la langue par défaut.
    pub(crate) fn of_address(&self, code: &str) -> Tr<'_> {
        let other = || {
            let languages = self.live.languages();
            self.find(languages.find("en").unwrap_or(languages.default_code()))
        };
        self.tr(self.find(code).or_else(other))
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

    /// Deux-points entre un nom et sa valeur : précédés d'une espace en français seulement.
    pub(crate) fn colon(&self) -> &'static str {
        if self.lang() == "fr" { " : " } else { ": " }
    }

    /// Les langues proposées, dans l'ordre de l'outil.
    pub(crate) fn languages(&self) -> Vec<&'static Language> {
        self.1.languages().offered().to_vec()
    }

    /// Les langues à montrer pour en changer ; aucune si la seule proposée est celle de la page.
    pub(crate) fn choices(&self) -> Vec<&'static Language> {
        let all = self.languages();
        if all.iter().any(|language| language.code != self.lang()) { all } else { Vec::new() }
    }

    /// Le nom donné à l'outil par l'organisation (P2-T35a), sinon celui d'origine dans la langue de la page.
    pub(crate) fn app_name(&self) -> String {
        self.1.tool().chosen().map_or_else(|| self.msg("app-name"), str::to_owned)
    }

    /// L'objet d'une demande, ou « Sans objet » (P1-T22q) : le formulaire du site n'en demande pas, un email peut n'en
    /// avoir aucun, et un lien sans texte ne se lit ni ne se clique.
    pub(crate) fn subject(&self, kept: &str) -> String {
        if kept.trim().is_empty() { self.msg("no-subject") } else { kept.to_owned() }
    }

    /// Le nom d'une personne, ou « Sans nom » : une fiche effacée n'a plus ni nom ni adresse (P1-T22q).
    pub(crate) fn person(&self, name: &str) -> String {
        if name.trim().is_empty() { self.msg("merge-no-name") } else { name.to_owned() }
    }

    /// Le nom d'une passkey : celui donné à sa création, « Passkey 2 », est montré dans la langue de la page (P1-T22x).
    pub(crate) fn passkey(&self, label: &str) -> String {
        match label.strip_prefix("Passkey ").and_then(|n| n.parse::<i64>().ok()) {
            Some(n) => self.with("passkeys-default-name", n),
            None => label.to_owned(),
        }
    }

    /// L'adresse du logo de l'organisation (P2-T35b) ; `None` : aucun.
    pub(crate) fn logo(&self) -> Option<String> {
        self.1.logo().map(|version| format!("/logo/{version}"))
    }

    /// La feuille de la couleur choisie par l'organisation (P2-T35b), à charger après celle de la page ; `None` : couleur d'origine.
    pub(crate) fn accent(&self) -> Option<AccentSheet> {
        self.1.accent().map(AccentSheet::new)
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
    fn ac_p1_t29_colon_follows_the_language() -> Result<(), super::I18nError> {
        let i18n = super::I18n::load()?;
        for (lang, colon, others) in [("fr", " : ", "3 de plus"), ("en", ": ", "3 more"), ("ar", ": ", "3 طلبات أخرى")]
        {
            let mut headers = axum::http::HeaderMap::new();
            headers.extend(lang.parse().ok().map(|lang| (axum::http::header::ACCEPT_LANGUAGE, lang)));
            let tr = i18n.negotiate(&headers);
            assert_eq!(tr.colon(), colon, "{lang}");
            assert_eq!(tr.with("search-others", 3_u32), others, "{lang}");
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

    #[test]
    fn ac_p2_t41_every_shipped_language_has_its_file() {
        assert_eq!(CATALOGS.map(|(code, _)| code), domain::languages::SHIPPED.map(|language| language.code));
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
