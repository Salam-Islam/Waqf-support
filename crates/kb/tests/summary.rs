//! P4-T2a : résumé d'un article pour les moteurs de recherche.

use domain::article::ArticleBody;
use domain::search::{SearchText, Words};
use kb::summary::{excerpt, summary};

type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn ac_p4_t2_summary_keeps_plain_sentences() -> R {
    let cases = [
        ("# Titre\n\nUn *mot* et `du code`.\nSuite", "Un mot et du code. Suite"),
        ("- un\n- deux\n\ntrois", "un deux trois"),
        ("![carte](/media/x) avant\n\n```\nbloc\n```\n\naprès", "avant après"),
        ("a <b>gras</b> & \"b\"", "a gras & \"b\""),
        ("a&#8238;b\\\nc", "ab c"),
        ("# Rien que ce titre", ""),
    ];
    for (body, expected) in cases {
        assert_eq!(summary(&ArticleBody::parse(body)?, 160), expected, "{body}");
    }
    Ok(())
}

#[test]
fn ac_p4_t2_summary_cut_between_words() -> R {
    let of = |body: &str, max: usize| ArticleBody::parse(body).map(|body| summary(&body, max));
    assert_eq!(of("un deux trois", 13)?, "un deux trois", "tout tient");
    assert_eq!(of("un deux trois", 12)?, "un deux…");
    assert_eq!(of("un deux trois", 8)?, "un deux…", "un mot fini juste à la borne reste");
    assert_eq!(of("un deux trois", 7)?, "un…");
    assert_eq!(of("مواقيت الصلاة", 9)?, "مواقيت…", "des caractères, pas des octets");
    assert_eq!(of("祈祷时间表", 4)?, "祈祷时…", "sans espace, coupé où il faut");
    let long = "mot ".repeat(200);
    assert!((150..=160).contains(&of(&long, 160)?.chars().count()));
    Ok(())
}

#[test]
fn ac_p4_t2b_excerpt_shows_the_words_found() -> R {
    let of = |body: &str, text: &str, max: usize| -> Result<String, Box<dyn std::error::Error>> {
        let words = SearchText::parse(text)?.as_ref().and_then(Words::parse).ok_or("mots")?;
        Ok(excerpt(&ArticleBody::parse(body)?, &words, max))
    };
    let body = "un deux trois quatre cinq six sept **L'Écran** s'éteint <b>vite</b>, puis [revient](https://example.org/loin).";
    assert_eq!(of(body, "ecran", 60)?, "… deux trois quatre cinq six sept L'Écran s'éteint vite,…");
    assert_eq!(of(body, "absent", 20)?, "un deux trois…", "à défaut, le début");
    assert_eq!(of(body, "loin", 20)?, "un deux trois…", "l'adresse d'un lien n'est pas montrée");
    assert_eq!(
        of("un deux trois quatre cinq six Écran", "ecran", 60)?,
        "un deux trois quatre cinq six Écran",
        "rien avant"
    );
    assert_eq!(of("واحد أَوْقَات الصلاة", "اوقات", 60)?, "واحد أَوْقَات الصلاة", "le texte garde ses voyelles");
    for max in 1..80 {
        assert!(of(body, "ecran", max)?.chars().count() <= max, "{max}");
    }
    Ok(())
}
