//! P6-T2b2 (ADR 0025 §2) : un article en fiches pour l'IA. Textes inventés.

use domain::article::ArticleBody;
use domain::limits;
use kb::article_sections::{Outline, Parts};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn outline(body: &str) -> R<Outline> {
    Ok(Outline::read(&ArticleBody::parse(body)?).ok_or("article illisible")?)
}

fn long(letter: &str, chars: usize) -> String {
    letter.repeat(chars)
}

fn numbers(parts: &Parts) -> Vec<Option<u16>> {
    parts.iter().map(|(number, _)| *number).collect()
}

/// Jusqu'à 3 000 caractères, l'article entier ; un de plus, ses sections. Sans titre, il reste entier jusqu'à 6 000.
#[test]
fn ac_p6_t2_short_article_is_one_card() -> R {
    let titled = |chars: usize| format!("## A\n\n{}", long("é", chars - 6));
    let (parts, too_long) = outline(&titled(limits::AI_ARTICLE_WHOLE_MAX_CHARS))?.parts();
    assert_eq!((numbers(&parts), too_long), (vec![None], 0));
    assert_eq!((parts[0].1.heading.as_str(), parts[0].1.text.starts_with("## A\n\né")), ("", true));
    assert_eq!(parts[0].1.own, parts[0].1.text);
    let (parts, too_long) = outline(&titled(limits::AI_ARTICLE_WHOLE_MAX_CHARS + 1))?.parts();
    assert_eq!((numbers(&parts), too_long), (vec![Some(1)], 0));
    let plain = outline(&long("é", limits::AI_SECTION_MAX_CHARS))?.parts();
    assert_eq!((numbers(&plain.0), plain.1), (vec![None], 0));
    let plain = outline(&long("é", limits::AI_SECTION_MAX_CHARS + 1))?.parts();
    assert_eq!((plain.0.len(), plain.1), (0, 1));
    Ok(())
}

/// Une section porte les introductions au-dessus d'elle et les encadrés d'ailleurs, dans l'ordre ; rien d'autre.
#[test]
fn ac_p6_t2_section_keeps_introductions_and_warnings() -> R {
    let body = format!(
        "Intro.\n\n## Boîtier\n\nPour tous.\n\n### Allumer *vite*\n\nBranchez.\n\n> Attention au câble.\n\n### Éteindre\n\n\
         Débranchez.\n\n#### Détail\n\nDix secondes.\n\n## Vide\n\n## Son\n\n{}\n\n> Pas trop fort.\n",
        long("s", 3_000)
    );
    let outline = outline(&body)?;
    let (parts, too_long) = outline.parts();
    assert_eq!((numbers(&parts), too_long), (vec![Some(2), Some(3), Some(5)], 0));
    let [(_, on), (_, off), (_, sound)] = &parts[..] else { return Err("trois sections".into()) };
    assert_eq!(on.heading, "Boîtier › Allumer vite");
    assert_eq!(on.text, "Intro.\n\nPour tous.\n\nBranchez.\n\n> Attention au câble.\n\n> Pas trop fort.");
    assert_eq!(on.own, "Branchez.\n\n> Attention au câble.");
    assert_eq!(off.heading, "Boîtier › Éteindre");
    assert_eq!(
        off.text,
        "Intro.\n\nPour tous.\n\n> Attention au câble.\n\nDébranchez.\n\n#### Détail\n\nDix secondes.\n\n> Pas trop fort."
    );
    assert_eq!(sound.heading, "Son");
    assert_eq!(sound.text, format!("Intro.\n\n> Attention au câble.\n\n{}\n\n> Pas trop fort.", long("s", 3_000)));
    // Relue par son numéro ; un titre à sous-titres, un titre vide et un numéro inconnu ne sont pas des sections.
    assert!(outline.part(Some(3)).as_ref() == Some(off));
    for absent in [0, 1, 4, 6] {
        assert!(outline.part(Some(absent)).is_none(), "{absent}");
    }
    Ok(())
}

/// Un titre dans une citation, une liste ou du code ne coupe rien.
#[test]
fn ac_p6_t2_only_real_headings_cut() -> R {
    let body =
        format!("## A\n\n> ## Cité\n\n- ## Liste\n\n```\n## Code\n```\n\n{}\n\nB\n---\n\nFin.", long("a", 3_000));
    let (parts, _) = outline(&body)?.parts();
    assert_eq!(numbers(&parts), [Some(1), Some(2)]);
    assert_eq!((parts[1].1.heading.as_str(), parts[1].1.own.as_str()), ("B", "Fin."));
    Ok(())
}

/// Une section trop longue est comptée, jamais coupée ; les autres restent.
#[test]
fn ac_p6_t2_long_section_left_out_and_counted() -> R {
    let fits = long("ش", limits::AI_SECTION_MAX_CHARS);
    let (parts, too_long) = outline(&format!("## A\n\n{fits}\n\n## B\n\n{fits}ش\n\n## C\n\nCourt."))?.parts();
    assert_eq!((numbers(&parts), too_long), (vec![Some(1), Some(3)], 1));
    // Un encadré qui ne tient pas écarte la section qu'il accompagne, pas la sienne.
    let (parts, too_long) = outline(&format!("## A\n\n{fits}\n\n## C\n\n> Court."))?.parts();
    assert_eq!((numbers(&parts), too_long), (vec![Some(2)], 1));
    let many = |count: usize| format!("{}{}", "# T\n\nx\n\n".repeat(count), long("a", 3_000));
    // L'introduction compte pour un.
    assert_eq!(
        outline(&many(limits::AI_ARTICLE_SECTIONS_MAX - 1))?.parts().0.len(),
        limits::AI_ARTICLE_SECTIONS_MAX - 1
    );
    let (parts, too_long) = outline(&many(limits::AI_ARTICLE_SECTIONS_MAX))?.parts();
    assert_eq!((parts.len(), too_long), (0, 1));
    assert!(Outline::read(&ArticleBody::parse(&format!("{}a", "> ".repeat(40)))?).is_none());
    Ok(())
}

/// Images et liens internes : leurs mots seulement. Un lien https écrit en entier reste.
#[test]
fn ac_p6_t2_images_and_inner_links_become_words() -> R {
    let body = "Voir ![Le bouton\nrouge](/media/0190a8f0-0000-7000-8000-000000000001), [la **page**](/fr/aide), \
                [le site](https://example.org/aide), [ici][r], [![logo](/media/x)](https://example.org/a), <https://example.org/b>.\n\n\
                ## [Titre](/fr/x) `code`\n\n[r]: https://example.org/r\n";
    let outline = outline(body)?;
    let whole = outline.part(None).ok_or("entier")?;
    assert!(
        whole.text.starts_with(
            "Voir (image : Le bouton rouge), la page, [le site](https://example.org/aide), ici, \
             [(image : logo)](https://example.org/a), <https://example.org/b>.\n\n## Titre `code`"
        ),
        "{}",
        whole.text
    );
    let titled = self::outline("## [Titre](/fr/x) `code`&#8238;\n\nTexte.")?.part(Some(1)).ok_or("section")?;
    assert_eq!(titled.heading, "Titre code");
    Ok(())
}

#[test]
fn ac_p6_t2_translation_has_the_same_shape() -> R {
    let french = outline("Intro\n\n## A\n\na\n\n### B\n\nb")?;
    assert!(french.same_shape(&outline("## أ\n\nنص\n\n### ب\n\nنص")?));
    assert!(!french.same_shape(&outline("## A\n\na\n\n## B\n\nb")?));
    assert!(!french.same_shape(&outline("## A\n\na")?));
    Ok(())
}
