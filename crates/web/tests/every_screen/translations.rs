//! Traductions de l'interface (NFR-5) : ce que la seule liste des messages ne prouve pas. Chaque message demandé par un gabarit
//! ou par le code existe et reçoit sa valeur ; chaque langue montre la même valeur ; l'arabe est en arabe, avec ses pluriels,
//! et un morceau latin qui finit par un signe garde son sens. Lu dans les fichiers, sans base.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::PathBuf;

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource};

type R<T = ()> = Result<T, Box<dyn Error>>;

const LANGUAGES: [&str; 3] = ["fr", "ar", "en"];

/// Messages faits d'un signe, d'un nombre ou du nom d'une touche : pas un mot à traduire.
const NOT_WORDS: [&str; 15] = [
    "format-bold-letter",
    "key-enter",
    "key-escape",
    "keys-enter",
    "keys-add",
    "keys-delete",
    "keys-undo",
    "keys-copy",
    "kb-in-field",
    "reports-share",
    "reports-short-none",
    "routing-colon",
    "bot-rules-colon",
    "roles-comma",
    "roles-colon",
];

/// Déjà réécrits par P1-T22x, dans une branche à part : à retirer d'ici quand elle est fusionnée.
const REWRITTEN_BY_T22X: [&str; 5] =
    ["responses-body-help", "kb-body-help", "gesture-address", "bot-import-help", "mailbox-h-secret"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Les messages d'une langue : identifiant, texte source (variantes du pluriel comprises).
fn messages(lang: &str) -> R<BTreeMap<String, String>> {
    let source = std::fs::read_to_string(root().join(format!("locales/{lang}.ftl")))?;
    let mut all: BTreeMap<String, String> = BTreeMap::new();
    let mut last = String::new();
    for line in source.lines().filter(|line| !line.starts_with('#') && !line.trim().is_empty()) {
        match line.split_once(" =").filter(|_| line.starts_with(|c: char| c.is_ascii_alphabetic())) {
            Some((id, text)) => {
                last = id.to_owned();
                assert!(
                    all.insert(last.clone(), text.trim().to_owned()).is_none(),
                    "{lang} : « {id} » écrit deux fois"
                );
            }
            None => {
                let text = all.get_mut(&last).ok_or("suite sans message")?;
                text.push('\n');
                text.push_str(line);
            }
        }
    }
    assert!(all.len() > 3_000, "{lang} : {} messages lus", all.len());
    Ok(all)
}

/// Les variables `$nom` d'un texte.
fn variables(text: &str) -> BTreeSet<&str> {
    text.split('$').skip(1).filter_map(|rest| rest.split(|c: char| !c.is_ascii_alphanumeric()).next()).collect()
}

/// Les variantes d'un pluriel : `(nom, texte)`. Vide pour un message simple.
fn variants(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter_map(|line| line.trim_start().trim_start_matches('*').strip_prefix('[')?.split_once(']'))
        .collect()
}

/// Chaque texte d'un message : ses variantes, ou lui-même.
fn texts(text: &str) -> Vec<&str> {
    let all = variants(text);
    if all.is_empty() { vec![text] } else { all.into_iter().map(|(_, text)| text).collect() }
}

/// Ce qui se lit : sans les variables, les noms de variantes ni les morceaux isolés (U+2066 à U+2069).
fn readable(text: &str) -> String {
    let (mut out, mut skipped) = (String::new(), 0_u8);
    for c in text.chars() {
        match c {
            '{' | '[' | '\u{2066}' => skipped = skipped.saturating_add(1),
            '}' | ']' | '\u{2069}' => {
                skipped = skipped.saturating_sub(1);
                out.push(' ');
            }
            _ if skipped == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

fn sources() -> R<Vec<(String, String)>> {
    let mut all = Vec::new();
    for folder in ["templates", "src"] {
        for entry in std::fs::read_dir(root().join(folder))? {
            let path = entry?.path();
            all.push((path.display().to_string(), std::fs::read_to_string(&path)?));
        }
    }
    Ok(all)
}

/// Un identifiant mal tapé s'affiche tel quel, une variable d'un autre nom que `$v` s'affiche `{$n}` : ni l'un ni l'autre
/// n'est une erreur à l'exécution.
#[test]
fn ac_p0_t7_every_message_asked_for_exists_with_its_value() -> R {
    let french = messages("fr")?;
    let mut seen = 0;
    for (file, source) in sources()? {
        for (call, valued) in [(".msg(", false), (".with(", true)] {
            for rest in source.split(call).skip(1) {
                let Some((id, _)) = rest.trim_start().strip_prefix('"').and_then(|rest| rest.split_once('"')) else {
                    continue;
                };
                let text = french.get(id).ok_or_else(|| format!("{file} demande « {id} », qui n'existe pas"))?;
                let wanted = if valued { BTreeSet::from(["v"]) } else { BTreeSet::new() };
                assert_eq!(variables(text), wanted, "{file} : valeur attendue par « {id} »");
                seen += 1;
            }
        }
    }
    assert!(seen > 2_000, "{seen} messages demandés");
    Ok(())
}

/// Une valeur oubliée dans une langue (« Au plus jours ») ne se voit pas dans la liste des messages. Une variante « peu »,
/// « beaucoup » ou « autre » vaut pour plusieurs nombres : elle doit dire lequel.
#[test]
fn ac_p0_t7_every_language_shows_the_same_value() -> R {
    let french = messages("fr")?;
    for lang in LANGUAGES {
        for (id, text) in messages(lang)? {
            let reference = french.get(&id).ok_or_else(|| format!("{lang} : « {id} » absent du français"))?;
            assert!(text.chars().any(|c| !c.is_whitespace()), "{lang} : « {id} » vide");
            assert_eq!(variables(&text), variables(reference), "{lang} : variables de « {id} »");
            for (name, variant) in variants(&text) {
                let several = matches!(name, "few" | "many" | "other");
                assert!(!several || variant.contains("$v"), "{lang} : « {id} », variante « {name} » sans sa valeur");
            }
        }
    }
    Ok(())
}

/// Un message resté en français ou en anglais dans le fichier arabe : aucune lettre arabe, ou plus de trois mots latins de
/// suite hors guillemets (un titre du guide, en français, y est cité).
#[test]
fn ac_p0_t7_arabic_is_written_in_arabic() -> R {
    let arabic = messages("ar")?;
    for id in NOT_WORDS {
        assert!(arabic.contains_key(id), "exception « {id} » qui ne sert plus");
    }
    let is_arabic = |c: char| ('\u{621}'..='\u{64a}').contains(&c);
    for (id, text) in &arabic {
        for text in texts(text) {
            let said = readable(text);
            assert!(
                said.contains(is_arabic) || NOT_WORDS.contains(&id.as_str()),
                "« {id} » n'est pas en arabe : {text}"
            );
            let quoted = said.split(['«', '»']).step_by(2).collect::<Vec<_>>().join("،");
            let longest = quoted
                .split(|c: char| is_arabic(c) || "،.:؛".contains(c))
                .map(|run| run.split_whitespace().filter(|word| word.chars().any(|c| c.is_ascii_alphabetic())).count())
                .max();
            assert!(longest <= Some(3), "« {id} » garde une phrase étrangère : {text}");
        }
    }
    for lang in ["fr", "en"] {
        for (id, text) in messages(lang)? {
            assert!(!text.contains(is_arabic), "{lang} : « {id} » contient de l'arabe : {text}");
        }
    }
    Ok(())
}

/// L'arabe a un singulier, un duel et un petit pluriel. Un compte qui suit deux-points (« العدد: 3 ») n'accorde rien.
#[test]
fn ac_p0_t7_arabic_plurals_have_their_forms() -> R {
    let source = std::fs::read_to_string(root().join("locales/ar.ftl"))?;
    let mut bundle = FluentBundle::new(vec!["ar".parse()?]);
    bundle.set_use_isolating(false);
    bundle.add_resource(FluentResource::try_new(source).map_err(|_| "illisible")?).map_err(|_| "doublon")?;
    let mut seen = 0;
    for (id, text) in messages("ar")? {
        let forms = variants(&text);
        let counted = forms.iter().any(|(name, text)| *name == "other" && text.contains(": { $v }"));
        if forms.is_empty() || counted {
            continue;
        }
        let said = |n: i64| -> R<String> {
            let mut args = FluentArgs::new();
            args.set("v", n);
            let pattern = bundle.get_message(&id).and_then(|m| m.value()).ok_or("message sans texte")?;
            let mut errors = Vec::new();
            let text = bundle.format_pattern(pattern, Some(&args), &mut errors).replace(&n.to_string(), "#");
            assert!(errors.is_empty(), "« {id} » : {errors:?}");
            Ok(text)
        };
        // 3 et 4 se disent pareil ; 11 change le nom qui suit, sauf si le message n'a que des langues livrées à compter.
        assert_eq!(said(3)?, said(4)?, "« {id} »");
        if id != "hub-languages" {
            assert_ne!(said(3)?, said(11)?, "« {id} » : pas de petit pluriel (3 à 10)");
        }
        // Les durées de la politique ne descendent jamais à un ou deux jours.
        if !id.starts_with("privacy-kept-") {
            assert_ne!(said(2)?, said(3)?, "« {id} » : pas de duel");
        }
        seen += 1;
    }
    assert!(seen > 25, "{seen} pluriels arabes");
    Ok(())
}

/// Dans une phrase arabe, un signe au bord d'un morceau latin passe de l'autre côté : « mailbox- » se lit « -mailbox » et
/// « tag: » se lit « :tag », que la personne recopie. Un morceau à recopier écrit ainsi dans le message français est isolé.
#[test]
fn ac_p1_t21_latin_pieces_to_copy_keep_their_order_in_arabic() -> R {
    let (french, arabic) = (messages("fr")?, messages("ar")?);
    let signs = |c: char| "-/:+_#@".contains(c);
    let mut wrong = Vec::new();
    for (id, text) in &arabic {
        let reference = french.get(id).ok_or("message absent du français")?;
        let said = texts(text).into_iter().map(readable).collect::<Vec<_>>().join(" ");
        for piece in said.split(|c: char| !c.is_ascii_graphic() || "()\"[],;".contains(c)) {
            let latin = piece.contains(|c: char| c.is_ascii_alphabetic());
            let edge =
                piece.ends_with(signs) || piece.starts_with(signs) || (piece.starts_with('.') && piece.len() > 1);
            let copied = reference.split(|c: char| c.is_whitespace() || "()\"[],;«»".contains(c)).any(|p| p == piece);
            if latin && edge && copied && !REWRITTEN_BY_T22X.contains(&id.as_str()) {
                wrong.push(format!("{id} : {piece}"));
            }
        }
    }
    assert!(wrong.is_empty(), "morceaux latins à isoler (U+2066 … U+2069) : {wrong:?}");
    Ok(())
}
