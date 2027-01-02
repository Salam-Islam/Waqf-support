//! Mesure le second avis (P6-T10d) avec un vrai modèle local, sur des phrases inventées. Lancé à la main, jamais en CI :
//!
//! `cargo run -p ai --example second_avis -- http://127.0.0.1:8081/v1 <modèle> demande crates/ai/tests/reserved/melees.tsv [pas]`
//!
//! `demande`, `reponse` ou `dictee` (réponse dictée, [`DICTATED`]) : les consignes à essayer. Fichier : langue, sorte, texte. `pas` : une ligne sur `pas`. À l'écran, chaque
//! erreur puis le compte par langue. Ne jamais lui donner de vrais messages : il les afficherait.

use std::collections::BTreeMap;
use std::error::Error;

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::guard;
use ai::openai::{Dialect, Endpoint, OpenAiCompatible, Reach};
use ai::opinion::{DICTATED, Held, ON_QUESTION, ON_REPLY, ask};
use ai::profile::Profile;
use ai::redact::redact;
use domain::timestamp::Timestamp;

/// Vus par les mots, par le modèle, par l'un ou l'autre, et le nombre de lignes.
#[derive(Default)]
struct Count([u32; 4]);

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [url, model, what, file, rest @ ..] = args.as_slice() else {
        return Err("adresse, modèle, demande|reponse, fichier [, pas]".into());
    };
    let rules = match what.as_str() {
        "demande" => ON_QUESTION.to_owned(),
        "reponse" => ON_REPLY.to_owned(),
        "dictee" => format!("{ON_REPLY}{DICTATED}"),
        _ => return Err("demande, reponse ou dictee".into()),
    };
    let step = rest.first().map_or(Ok(1), |step| step.parse::<usize>())?.max(1);
    let profile = Profile::local();
    let client =
        OpenAiCompatible::new(&profile, Endpoint::parse(url)?, model, None, Reach::Direct, Dialect::LLAMA_CPP)?;
    let now = Timestamp::from_unix_micros(0)?;
    let ledger = Ledger::new(DailyBudget::for_profile(&profile, 10_000, u32::MAX), now, Usage::default());
    let mut counts: BTreeMap<(String, String), Count> = BTreeMap::new();
    for line in std::fs::read_to_string(file)?.lines().step_by(step) {
        let parts: Vec<&str> = line.split('\t').collect();
        let [language, kind, text] = parts.as_slice() else { return Err(format!("ligne illisible : {line}").into()) };
        let by_words = if what == "demande" { guard::question(text).is_some() } else { guard::religious(text) };
        let said = ask(&client, &ledger, now, &profile, (&rules, &redact(&profile, text, &[])?)).await;
        if let Err(Held::Model(error)) = said {
            return Err(error.into());
        }
        let held = by_words || said.is_err();
        let ordinary = matches!(*kind, "outil" | "produit" | "ordinaire");
        if held == ordinary {
            println!("{language}\t{kind}\t{said:?}\t{text}");
        }
        let count = counts.entry(((*kind).to_owned(), (*language).to_owned())).or_default();
        for (total, seen) in count.0.iter_mut().zip([by_words, said.is_err(), held, true]) {
            *total += u32::from(seen);
        }
    }
    println!("sorte\tlangue\tmots\tmodèle\tl'un ou l'autre\tlignes");
    for ((kind, language), Count([words, model, held, all])) in counts {
        println!("{kind}\t{language}\t{words}\t{model}\t{held}\t{all}");
    }
    println!("dépense : {:?}", ledger.used());
    Ok(())
}
