//! P4-T2a : résumé d'un article pour les moteurs de recherche.

use domain::article::ArticleBody;
use kb::summary::summary;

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
