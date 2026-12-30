//! Fichier des articles repris d'un ancien outil (P4-T3a). Jeu inventé : `fixtures/articles-import`.

use domain::article::{ArticleBody, ArticleError};
use domain::import_key::ImportKey;
use domain::limits;
use kb::help_import::{Fault, FileError, HelpFile, Local, local_links, read, rewrite};
use proptest::prelude::*;
use serde_json::{Value, json};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SAMPLE: &str = include_str!("fixtures/articles-import/articles.json");

fn file(collections: &Value, articles: &Value) -> R<HelpFile> {
    Ok(read(json!({"format": 1, "collections": collections, "articles": articles}).to_string().as_bytes())?)
}

fn text(lang: &str, body: &str) -> Value {
    json!({"lang": lang, "slug": "a", "title": "T", "body": body})
}

/// Le jeu d'essai entier se lit ; la langue d'origine passe devant, les autres gardent leur ordre.
#[test]
fn ac_p4_t3_sample_file_read() -> R {
    let sample = read(SAMPLE.as_bytes())?;
    assert_eq!((sample.collections.len(), sample.articles.len()), (2, 3));
    assert!(sample.collections.iter().all(Result::is_ok));
    let langs = |at: usize| -> R<Vec<String>> {
        let article = sample.articles.get(at).ok_or("article")?.as_ref().map_err(|_| "refusé")?;
        assert!(article.texts.iter().all(|t| t.content.is_ok()));
        Ok(article.texts.iter().map(|t| t.locale.to_string()).collect())
    };
    assert_eq!((langs(0)?, langs(1)?), (vec!["fr".into(), "ar".into(), "en".into()], vec!["fr".into(), "en".into()]));
    Ok(())
}

/// Un fichier trop gros, mal formé, d'un autre format ou trop long est refusé en entier, sans répéter son contenu.
#[test]
fn ac_p4_t3_whole_file_refused() {
    let envelope = |format: u32, collections: usize, articles: usize| {
        json!({"format": format, "collections": vec![1; collections], "articles": vec![1; articles]}).to_string()
    };
    let (shelves, pages) = (limits::KB_COLLECTIONS_MAX, limits::ARTICLES_MAX);
    for (json, why) in [
        (envelope(2, 0, 0), FileError::Format),
        (envelope(1, shelves + 1, 0), FileError::TooMany),
        (envelope(1, 0, pages + 1), FileError::TooMany),
        ("{\n secret".to_owned(), FileError::Json { line: 2, column: 2 }),
    ] {
        assert_eq!(read(json.as_bytes()).err(), Some(why));
    }
    assert!(read(envelope(1, shelves, pages).as_bytes()).is_ok());
    assert!(matches!(read(br#"{"format":1,"collections":[],"articles":[],"x":1}"#), Err(FileError::Json { .. })));
    let padded = |size: usize| {
        let mut json = envelope(1, 0, 0).into_bytes();
        json.resize(size, b' ');
        json
    };
    assert!(read(&padded(limits::HELP_IMPORT_MAX_BYTES)).is_ok());
    assert_eq!(read(&padded(limits::HELP_IMPORT_MAX_BYTES + 1)).err(), Some(FileError::TooLarge));
}

/// Chaque article abîmé est nommé par sa place et son identifiant ; les autres passent.
#[test]
fn ac_p4_t3_each_article_checked_alone() -> R {
    let ok = |id: &str| json!({"id": id, "collection": "c", "origin": "fr", "texts": [text("fr", "x")]});
    let with = |name: &str, value: Value| {
        let mut article = ok("k");
        article[name] = value;
        article
    };
    let many: Vec<Value> = ["aa", "ab", "ac", "ad", "ae", "af", "ag", "ah", "ai", "aj", "ak", "al", "am", "an", "ao"]
        .iter()
        .chain(&["ap", "aq", "ar", "as", "at", "au", "av", "aw", "ax", "ay", "az", "ba", "bb", "bc", "bd", "be", "bf"])
        .chain(&["fr"])
        .map(|lang| text(lang, "x"))
        .collect();
    assert!(many.len() > limits::ARTICLE_LANGUAGES_MAX);
    for (article, key, fault) in [
        (json!(3), None, Fault::Shape),
        (with("extra", json!(1)), Some("k"), Fault::Shape),
        (with("id", json!("../k")), None, Fault::Key),
        (with("collection", json!("C")), Some("k"), Fault::Collection),
        (with("origin", json!("ar")), Some("k"), Fault::Origin),
        (with("origin", json!("?")), Some("k"), Fault::Language),
        (with("texts", json!([])), Some("k"), Fault::Origin),
        (with("texts", json!([text("fr", "x"), text("fr-CA", "y")])), Some("k"), Fault::Language),
        (with("texts", json!(many)), Some("k"), Fault::Language),
        (ok("first"), Some("first"), Fault::Twice),
    ] {
        let read = file(&json!([]), &json!([ok("first"), article, ok("last")]))?;
        assert!(read.articles[0].is_ok() && read.articles[2].is_ok());
        let refused = read.articles[1].as_ref().err().ok_or("accepté")?;
        assert_eq!((refused.place, refused.fault), (2, fault));
        assert_eq!(refused.key.as_ref().map(ImportKey::as_str), key);
    }
    Ok(())
}

/// Un texte refusé ne refuse que sa langue.
#[test]
fn ac_p4_t3_each_language_checked_alone() -> R {
    let field = |name: &str, value: &str| {
        let mut one = text("ar", "x");
        one[name] = json!(value);
        one
    };
    for (bad, why) in [
        (field("slug", "É"), ArticleError::Slug),
        (field("title", " "), ArticleError::Title),
        (field("body", ""), ArticleError::EmptyBody),
        (field("body", &"x".repeat(limits::ARTICLE_BODY_MAX_BYTES + 1)), ArticleError::TooLong),
    ] {
        let article = json!({"id": "k", "collection": "c", "origin": "fr", "texts": [bad, text("fr", "x")]});
        let read = file(&json!([]), &json!([article]))?;
        let texts = &read.articles[0].as_ref().map_err(|_| "refusé")?.texts;
        assert!(texts[0].locale.as_str() == "fr" && texts[0].content.is_ok());
        assert_eq!(texts[1].content, Err(Fault::Text(why)));
    }
    Ok(())
}

#[test]
fn ac_p4_t3_each_collection_checked_alone() -> R {
    let ok = |slug: &str| json!({"slug": slug, "titles": [{"lang": "fr", "title": "T"}]});
    let titled = |titles: Value| json!({"slug": "x", "titles": titles});
    for (bad, fault) in [
        (json!({"slug": "x"}), Fault::Shape),
        (ok("X"), Fault::Collection),
        (ok("a"), Fault::Twice),
        (titled(json!([])), Fault::Text(ArticleError::Title)),
        (titled(json!([{"lang": "fr", "title": ""}])), Fault::Text(ArticleError::Title)),
        (titled(json!([{"lang": "fr", "title": "T"}, {"lang": "fr", "title": "U"}])), Fault::Language),
    ] {
        let read = file(&json!([ok("a"), bad]), &json!([]))?;
        assert!(read.collections[0].is_ok());
        assert_eq!(read.collections[1].as_ref().err().map(|r| (r.place, r.fault)), Some((2, fault)));
    }
    Ok(())
}

/// Anciennes adresses d'un texte (P4-T3b) : facultatives, lues, une fois chacune et en nombre borné.
#[test]
fn ac_p4_t3_old_addresses_read_with_the_text() -> R {
    let max = limits::ARTICLE_OLD_PATHS_MAX;
    let paths = |n: usize| (0..n).map(|n| format!("/a/{n}")).collect::<Vec<_>>();
    let twice = vec!["/%61".to_owned(), "/a".to_owned()];
    for (old, wanted) in [
        (paths(0), Some(0)),
        (paths(max), Some(max)),
        (paths(max + 1), None),
        (twice, None),
        (vec!["https://example.org/a".to_owned()], None),
    ] {
        let mut text = text("fr", "x");
        text["old_paths"] = json!(old);
        let read = file(&json!([]), &json!([{"id": "k", "collection": "c", "origin": "fr", "texts": [text]}]))?;
        let read = read.articles.first().and_then(|a| a.as_ref().ok()).and_then(|a| a.texts.first()).ok_or("refusé")?;
        match wanted {
            Some(n) => assert!(read.content.is_ok() && read.old_paths.len() == n, "{old:?}"),
            None => assert!(read.content == Err(Fault::OldPath) && read.old_paths.is_empty(), "{old:?}"),
        }
    }
    Ok(())
}

/// Les liens locaux sont trouvés là où Markdown en voit, et réécrits sans toucher au reste.
#[test]
fn ac_p4_t3_local_links_found_and_rewritten() -> R {
    let source = "é [![Écran](images/a.png)](article:12) ![b](images/b_2.PNG \"titre\")\n\n`![c](images/c.png)`\n\n\
                  ```\n[d](article:9)\n```\n\n[e](https://example.org/images/a.png) [f](article:note-3)\n\n\
                  ![g](/media/1) <b>article: g</b> images/";
    let body = ArticleBody::parse(source)?;
    let links = local_links(&body)?;
    let key = |k: &str| ImportKey::parse(k);
    let locals: Vec<Local> = links.iter().map(|(_, local)| local.clone()).collect();
    assert_eq!(
        locals,
        [
            Local::Image(key("a.png")?),
            Local::Article(key("12")?),
            Local::Image(key("b_2.PNG")?),
            Local::Article(key("note-3")?)
        ]
    );
    let changes: Vec<_> = links.into_iter().enumerate().map(|(n, (range, _))| (range, format!("/{n}"))).collect();
    assert_eq!(
        rewrite(&body, &changes)?.as_str(),
        "é [![Écran](/0)](/1) ![b](/2 \"titre\")\n\n`![c](images/c.png)`\n\n```\n[d](article:9)\n```\n\n\
         [e](https://example.org/images/a.png) [f](/3)\n\n![g](/media/1) <b>article: g</b> images/"
    );
    Ok(())
}

/// Un lien local mal écrit refuse le texte : il ne se perd pas en silence. Un texte devenu trop long aussi.
#[test]
fn ac_p4_t3_unreadable_local_link_refused() -> R {
    let deep = format!("{}x", "> ".repeat(limits::ARTICLE_HTML_MAX_DEPTH + 1));
    for source in [
        "![a](images/)",
        "![a](images/../b.png)",
        "![a](<images/a.png>)",
        "![a][r]\n\n[r]: images/a.png",
        "[a](images/a.png)",
        "![a](article:1)",
        "[a](article:1#fin)",
        "[a](article:)",
        "![a](./images/a.png)",
        "![a](a.png)",
        "[a](article:1 \"voir ](article:1\")",
        // Ce que Markdown ne lit pas comme un lien.
        "![a](images/ma capture.png)",
        "[a](images/ma capture.png)",
        "[a](article:mon article)",
        "![a][absent]",
        "```\nx\n```\n![a][absent]",
        "x <img src=\"images/a.png\"> y",
        "<p><a href=\"article:1\">a</a></p>",
        deep.as_str(),
    ] {
        assert_eq!(local_links(&ArticleBody::parse(source)?).err(), Some(Fault::Link), "{source}");
    }
    let body = ArticleBody::parse("x")?;
    let long = "y".repeat(limits::ARTICLE_BODY_MAX_BYTES + 1);
    assert_eq!(rewrite(&body, &[(0..1, long)]).err(), Some(Fault::Text(ArticleError::TooLong)));
    Ok(())
}

proptest! {
    /// Quel que soit le fichier ou le texte, une réponse et jamais une panique ; sans changement, le texte est rendu tel quel.
    #[test]
    fn ac_p4_t3_any_input_answered(bytes in prop::collection::vec(any::<u8>(), 0..200),
                                   text in r"([ -~é]|\n|images/|article:|\]\(|!\[){1,60}") {
        let _ = read(&bytes);
        if let Ok(body) = ArticleBody::parse(&text) {
            if let Ok(links) = local_links(&body) {
                for (range, _) in links {
                    let url = body.as_str().get(range).unwrap_or_default();
                    prop_assert!(url.starts_with("images/") || url.starts_with("article:"));
                }
            }
            prop_assert_eq!(rewrite(&body, &[]), Ok(body));
        }
    }
}
