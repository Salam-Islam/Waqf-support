//! P1-T13c : langue d'une demande, détectée dans l'email (fonction pure), sur le corpus synthétique
//! `fixtures/language/corpus.txt`.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::time::Instant;

use domain::language::{detect, resolve};
use domain::{Locale, limits};
use proptest::prelude::*;

type R<T> = Result<T, Box<dyn Error>>;

fn code(found: Option<Locale>) -> String {
    found.map_or_else(|| "und".to_owned(), |l| l.as_str().to_owned())
}

/// Langue annoncée pour un corps seul, sans objet ni en-tête.
fn of(body: &str) -> String {
    code(detect("", body, None))
}

fn corpus() -> R<Vec<(String, String)>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/language/corpus.txt");
    let text = std::fs::read_to_string(path)?;
    let lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    Ok(lines.filter_map(|l| l.split_once('\t')).map(|(c, t)| (c.to_owned(), t.to_owned())).collect())
}

#[test]
fn ac_p1_t13c_detects_ar_fr_en_it_on_corpus() -> R<()> {
    let mut totals: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut wrong = Vec::new();
    for (expected, text) in corpus()? {
        let found = of(&text);
        let entry = totals.entry(expected.clone()).or_default();
        entry.0 += 1;
        if found == expected {
            entry.1 += 1;
        } else if found != "und" {
            // « Inconnue » est une réponse prudente ; une autre langue est une faute.
            wrong.push(format!("{expected} lu {found} : {text}"));
        }
    }
    assert!(wrong.is_empty(), "langue fausse annoncée :\n{}", wrong.join("\n"));
    for main in ["ar", "fr", "en", "it"] {
        let (all, right) = totals.get(main).copied().unwrap_or_default();
        assert!(all >= 24, "{main} : corpus trop petit ({all})");
        assert!(right * 100 >= all * 95, "{main} : {right} sur {all}");
    }
    for other in ["es", "de", "nl", "pt", "tr", "und"] {
        let (all, right) = totals.get(other).copied().unwrap_or_default();
        assert!(all >= 8, "{other} : corpus trop petit ({all})");
        assert!(right * 100 >= all * 75, "{other} : {right} sur {all}");
    }
    assert_eq!(totals.get("und").map(|t| t.0), totals.get("und").map(|t| t.1), "inconnue : aucune langue annoncée");
    Ok(())
}

#[test]
fn ac_p1_t13c_subject_counts_with_the_body() {
    let subject = "Les horaires de la mosquée ne sont pas à jour";
    assert_eq!(code(detect(subject, "", None)), "fr");
    assert_eq!(code(detect(subject, "Merci.", None)), "fr");
    assert_eq!(code(detect("", "Merci.", None)), "und");
}

#[test]
fn ac_p1_t13c_quoted_text_ignored() {
    let quoted = "On Mon, Dec 4, 2026 at 10:12 AM Support <support@example.org> wrote:\n\
                  > Hello, could you please tell us the name of the mosque and the city where it is located?\n\
                  > Thank you for your patience, we will answer as soon as we can.\n";
    let answer = "Bonjour, la mosquée se trouve dans le centre de la ville, je vous envoie le nom dans un instant.";
    assert_eq!(of(&format!("{answer}\n\n{quoted}")), "fr");
    assert_eq!(of(quoted), "und", "une citation seule ne dit pas la langue de celui qui écrit");
    let interleaved = "> Hello, could you please tell us the name of the mosque and the city where it is?\n\
                       شكرا لكم، اسم المسجد مكتوب في الرسالة السابقة وهو في وسط المدينة.\n\
                       > Thank you for your patience, we will answer as soon as we can.";
    assert_eq!(of(interleaved), "ar");
}

#[test]
fn ac_p1_t13c_short_text_is_unknown() {
    // Moins de 20 lettres : jamais de langue devinée, même en arabe.
    assert_eq!(limits::LANGUAGE_MIN_LETTERS, 20);
    assert_eq!(of("شكرا جزيلا لكم على الرد"), "und", "19 lettres");
    assert_eq!(of("شكرا جزيلا لكم على الردّ"), "ar", "20 lettres");
    assert_eq!(of("the app is not on my tv"), "und", "17 lettres");
    assert_eq!(of("and the app is not on my tv"), "en", "20 lettres");
    for body in ["", " ", "ok", "Merci !", "?????????????????????????", "1234567890 1234567890 1234567890"] {
        assert_eq!(of(body), "und", "{body:?}");
    }
}

#[test]
fn ac_p1_t13c_content_language_header_used() {
    // Le texte ne permet pas de conclure : l'en-tête décide.
    assert_eq!(code(detect("", "Merci.", Some("it-IT"))), "it");
    assert_eq!(code(detect("", "", Some("ar"))), "ar");
    assert_eq!(code(detect("", "Здравствуйте, время молитвы неправильно", Some("ru"))), "ru");
    // Le texte suffit : il l'emporte (un logiciel de messagerie écrit souvent sa propre langue dans l'en-tête).
    let french = "Bonjour, les horaires de la mosquée ne sont pas à jour depuis hier.";
    assert_eq!(code(detect("", french, Some("en-US"))), "fr");
    // Un en-tête qui contredit l'écriture du texte est ignoré.
    assert_eq!(code(detect("", "شكرا لكم", Some("en-US"))), "und");
    assert_eq!(code(detect("", "Merci beaucoup", Some("ar"))), "und");
    assert_eq!(code(detect("", "شكرا لكم", Some("fa"))), "fa");
    assert_eq!(code(detect("", "Merci beaucoup", Some("fr-FR"))), "fr");
    // Plusieurs langues ou une valeur illisible : rien.
    for header in ["fr, en", "", "x", "français", "fr;q=1"] {
        assert_eq!(code(detect("", "Merci.", Some(header))), "und", "{header:?}");
    }
}

#[test]
fn ac_p1_t13c_persian_and_urdu_are_not_called_arabic() {
    let persian = "سلام، زمان نماز روی صفحه مسجد ما از دیروز درست نیست. آیا می‌توانید به ما کمک کنید؟";
    let urdu = "السلام علیکم، ہماری مسجد کی اسکرین پر نماز کے اوقات کل سے غلط ہیں۔ کیا آپ مدد کر سکتے ہیں؟";
    assert_eq!(of(persian), "und");
    assert_eq!(of(urdu), "und");
    assert_eq!(code(detect("", persian, Some("fa-IR"))), "fa");
    assert_eq!(code(detect("", urdu, Some("ur"))), "ur");
    // L'en-tête ne ramène ni l'arabe ni une langue à écriture latine.
    for header in ["ar", "en-US", "fr"] {
        assert_eq!(code(detect("", persian, Some(header))), "und", "{header}");
    }
    // Un mot étranger isolé (un nom propre) ne retire pas l'arabe.
    let arabic = "السلام عليكم، أوقات الصلاة المعروضة على شاشة مسجدنا في مدينة گلميم غير صحيحة منذ أمس.";
    assert_eq!(of(arabic), "ar");
}

#[test]
fn ac_p1_t13c_addresses_and_links_do_not_count() {
    let arabic = "شكرا لكم على الرد السريع وبارك الله فيكم";
    let noise = "https://example.org/aide/les-horaires-de-la-mosquee-ne-sont-pas-a-jour contact@example.org \
                 www.example.org/the-prayer-times-are-not-up-to-date";
    assert_eq!(of(&format!("{arabic}\n{noise}")), "ar");
    assert_eq!(of(noise), "und");
}

#[test]
fn ac_p1_t13c_mixed_scripts_need_a_majority() {
    // Autant de lettres arabes que latines : aucune écriture n'a plus de la moitié.
    assert_eq!(of("شكرا لكم على الرد abcdefghijklmn"), "und");
    assert_eq!(of("شكرا لكم على الردّ abcdefghijklmn"), "ar");
    // Les lettres d'une autre écriture comptent dans le total : ici les lettres latines n'ont pas la majorité.
    assert_eq!(of("the app is not on my tv and it is"), "en");
    assert_eq!(of("the app is not on my tv and it is Здравствуйте время молитвы неправильно"), "und");
    // Une phrase arabe qui cite quelques mots latins reste arabe.
    assert_eq!(of("لا أستطيع فتح التطبيق على جهاز Android TV منذ التحديث الأخير"), "ar");
}

#[test]
fn ac_p1_t13c_close_languages_are_not_guessed() {
    // Mots communs au français, à l'espagnol et à l'italien : pas de vainqueur net.
    assert_eq!(of("la table de la casa de la familia en la villa"), "und");
    // Avance exigée : moitié plus de mots courants que la langue suivante (3 contre 2 : oui ; 4 contre 3 : non).
    assert_eq!(limits::LANGUAGE_LEAD_PERCENT, 150);
    assert_eq!(of("the and with les des qwertz qwertz"), "en");
    assert_eq!(of("the and with you les des dans qwertz"), "und");
    // Au moins 3 mots courants, et au moins 20 % des mots du texte (3 sur 15 : oui ; 3 sur 16 : non).
    assert_eq!((limits::LANGUAGE_MIN_COMMON_WORDS, limits::LANGUAGE_MIN_COMMON_PERCENT), (3, 20));
    assert_eq!(of(&format!("the and with{}", " qwertz".repeat(12))), "en");
    assert_eq!(of(&format!("the and with{}", " qwertz".repeat(13))), "und");
    assert_eq!(of("the and malfunctioning terribly"), "und", "2 mots courants sur 4");
    // Des lettres latines sans mot courant d'aucune langue.
    assert_eq!(of("Lorem ipsum dolor sit amet consectetur adipiscing elit"), "und");
}

#[test]
fn ac_p1_t13c_explicit_choice_beats_detection() -> R<()> {
    let (ar, fr, en) = (Locale::parse("ar")?, Locale::parse("fr")?, Locale::parse("en")?);
    let detected = detect("", "Bonjour, les horaires de la mosquée ne sont pas à jour depuis hier.", None);
    assert_eq!(detected, Some(fr.clone()));
    // Ordre : langue choisie, puis langue détectée, puis langue du contact, sinon inconnue.
    assert_eq!(resolve(Some(ar.clone()), detected.clone(), Some(en.clone())), Some(ar));
    assert_eq!(resolve(None, detected, Some(en.clone())), Some(fr));
    assert_eq!(resolve(None, None, Some(en.clone())), Some(en));
    assert_eq!(resolve(None, None, None), None);
    Ok(())
}

#[test]
fn ac_p1_t13c_only_the_start_of_a_long_text_is_read() {
    let french = "Bonjour, les horaires de la mosquée ne sont pas à jour depuis hier. ";
    let english = "the prayer times of the mosque are not up to date and we need your help with this ";
    let head = french.repeat(limits::LANGUAGE_DETECT_MAX_CHARS / french.chars().count() + 1);
    assert_eq!(of(&format!("{head}{}", english.repeat(2_000))), "fr");
    // Un très long texte sans espace ni mot connu reste rapide.
    let started = Instant::now();
    assert_eq!(of(&"x".repeat(2_000_000)), "und");
    assert_eq!(of(&"ش ".repeat(1_000_000)), "ar");
    assert!(started.elapsed().as_secs() < 5, "détection trop lente");
}

proptest! {
    #[test]
    fn prop_detect_is_total_and_deterministic(
        subject in any::<String>(),
        body in prop_oneof![
            any::<String>(),
            "[a-zéèàç' \n>]{0,300}",
            "[ء-ي ]{0,200}",
            "(le |the |il |de |and |est |è |شكرا |> |\n|https://a.example/ ){0,80}",
        ],
        header in proptest::option::of(prop_oneof![any::<String>(), "[a-z]{2,3}(-[A-Z]{2})?"]),
    ) {
        let first = detect(&subject, &body, header.as_deref());
        prop_assert_eq!(&first, &detect(&subject, &body, header.as_deref()));
        // Une langue annoncée est toujours un code relisible.
        if let Some(locale) = first {
            prop_assert_eq!(Locale::parse(locale.as_str()).ok(), Some(locale));
        }
    }

    #[test]
    fn prop_text_without_letters_follows_only_the_header(body in "[0-9 .,;:!?()\n-]{0,200}", lang in "[a-z]{2}") {
        prop_assert_eq!(detect("", &body, None), None);
        prop_assert_eq!(detect("", &body, Some(&lang)), Locale::parse(&lang).ok());
    }
}
