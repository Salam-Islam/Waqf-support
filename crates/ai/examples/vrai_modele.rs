//! Essaie « Demander », la réponse dictée, la traduction et le résumé avec un vrai modèle local, sur des textes inventés
//! (P6-T13). Lancé à la main, jamais en CI, comme `second_avis` :
//!
//! `cargo run -p ai --example vrai_modele -- http://127.0.0.1:8081/v1 <modèle> ordres crates/ai/tests/reel/ordres.tsv`
//!
//! `ordres`, `dictees`, `traductions`, `echanges`, ou `etiquettes` suivi du catalogue (fichiers de `tests/reel`). À l'écran : chaque résultat, sa durée, et le texte brut du
//! modèle s'il est refusé. Le brouillon s'essaie dans l'application, par `/admin/ai/sandbox`. Ne jamais lui donner de vrais messages : il les afficherait.

use std::error::Error;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::llm::{ChatReply, ChatRequest, LlmClient, LlmError};
use ai::openai::{Dialect, Endpoint, OpenAiCompatible, Reach};
use ai::profile::Profile;
use ai::recap::recap;
use ai::translate::{Extent, translate};
use ai::{order, tagging, tell};
use domain::Locale;
use domain::ai_run::{Turn, Voice};
use domain::ai_topics::Topics;
use domain::parole::{Order, interpret};
use domain::parole_menu::menu;
use domain::timestamp::Timestamp;

type R<T = ()> = Result<T, Box<dyn Error>>;

/// Le modèle, et ses dernières réponses brutes.
struct Heard(OpenAiCompatible, Mutex<Vec<String>>);

impl LlmClient for Heard {
    async fn complete(&self, request: &ChatRequest) -> Result<ChatReply, LlmError> {
        let reply = self.0.complete(request).await;
        let text = reply.as_ref().map_or_else(ToString::to_string, |reply| reply.text.clone());
        self.1.lock().map_err(|_| LlmError::Malformed)?.push(text);
        reply
    }
}

impl Heard {
    fn said(&self) -> String {
        self.1.lock().map(|mut all| std::mem::take(&mut *all).join(" ⏐ ")).unwrap_or_default().replace('\n', " ⏎ ")
    }
}

struct Trial {
    client: Heard,
    ledger: Ledger,
    now: Timestamp,
    profile: Profile,
    good: u32,
    all: u32,
    /// Étiquettes proposées, et celles qui étaient bonnes.
    shown: u32,
    shown_good: u32,
    spent: Duration,
    slowest: Duration,
}

impl Trial {
    fn note(&mut self, good: bool, began: Instant, line: &str) {
        let took = began.elapsed();
        self.good += u32::from(good);
        self.all += 1;
        self.spent += took;
        self.slowest = self.slowest.max(took);
        let raw = self.client.said();
        let raw = if good { String::new() } else { format!("\n      brut : {raw}") };
        println!("{} {:>5.1} s\t{line}{raw}", if good { "ok " } else { "NON" }, took.as_secs_f32());
    }

    async fn order(&mut self, line: &str) -> R {
        let (expected, phrase) = line.split_once('\t').ok_or("attendu, phrase")?;
        if let Ok(order) = interpret(phrase) {
            println!("sans IA\t{expected}\t{order:?}\t{phrase}");
            return Ok(());
        }
        let menu = menu(phrase);
        let lines: Vec<&str> = menu.iter().map(|(_, line)| *line).collect();
        let began = Instant::now();
        let read = order::read(&self.client, &self.ledger, self.now, &self.profile, &lines, phrase).await;
        let read =
            read.map(|at| at.and_then(|at| menu.get(at)).map_or("-".to_owned(), |(order, _)| format!("{order:?}")));
        self.note(read.as_deref() == Ok(expected), began, &format!("{expected}\t{read:?}\t{phrase}"));
        Ok(())
    }

    async fn tagged(&mut self, catalogue: &[String], line: &str) -> R {
        let (expected, text) = line.split_once('\t').ok_or("attendu, message")?;
        let began = Instant::now();
        let read = tagging::propose(&self.client, &self.ledger, self.now, &self.profile, catalogue, (text, &[])).await;
        let name = |at: Option<usize>| at.and_then(|at| catalogue.get(at)).map_or("-", |line| name(line));
        let read = read.map(name);
        let good = matches!(&read, Ok(read) if expected.split('|').any(|one| one == *read));
        if matches!(&read, Ok(read) if *read != "-") {
            self.shown += 1;
            self.shown_good += u32::from(good);
        }
        self.note(good, began, &format!("{expected}\t{read:?}\t{text}"));
        Ok(())
    }

    async fn told(&mut self, line: &str) -> R {
        let [lang, wanted, phrase] = fields(line)?;
        let Ok(Order::Tell(said)) = interpret(phrase) else {
            println!("pas une dictée\t{phrase}");
            return Ok(());
        };
        let (lang, began) = (Locale::parse(lang)?, Instant::now());
        let (client, ledger) = (&self.client, &self.ledger);
        let written = tell::write(client, ledger, self.now, &self.profile, &Topics::default(), &lang, &said).await;
        let good = matches!(&written, Ok(text) if text.is_ok() == (wanted == "oui"));
        self.note(good, began, &format!("{lang}\t{wanted}\t{said}\t{written:?}"));
        Ok(())
    }

    async fn translated(&mut self, line: &str) -> R {
        let [from, to, text] = fields(line)?;
        let text = text.replace("\\n", "\n");
        // Comme la tâche de fond : un message reçu pour le début, une réponse de l'équipe en entier.
        let extent = if from == "fr" { Extent::Whole } else { Extent::Start };
        let (to, began) = (Locale::parse(to)?, Instant::now());
        let done = translate(&self.client, &self.ledger, self.now, &self.profile, (extent, &text, to), &[]).await;
        let good = matches!(&done, Ok(done) if !done.numbers_differ);
        let told = done.map_or_else(
            |no| no.to_string(),
            |done| format!("{} (nombres changés : {})", done.body, done.numbers_differ),
        );
        self.note(good, began, &format!("{from} → {to}\t{text}\n      → {told}"));
        Ok(())
    }

    async fn summed_up(&mut self, exchange: &str) -> R {
        let (head, lines) = exchange.split_once('\n').ok_or("titre, messages")?;
        let (name, lang) = head.trim().split_once(' ').ok_or("nom, langue")?;
        let turns = lines.lines().map(|line| {
            let (who, text) = line.split_once(' ').ok_or("qui, texte")?;
            let voice = match who {
                "C" => Voice::Contact,
                "E" => Voice::Team,
                _ => Voice::Other,
            };
            Ok(Turn { voice, text: text.to_owned(), cut: false })
        });
        let turns = turns.collect::<Result<Vec<_>, Box<dyn Error>>>()?;
        let (lang, began) = (Locale::parse(lang)?, Instant::now());
        let exchange = (turns.as_slice(), false, lang);
        let done = recap(&self.client, &self.ledger, self.now, &self.profile, exchange, &[]).await;
        let good = matches!(&done, Ok(done) if !done.numbers_differ);
        let told = done.map_or_else(
            |no| no.to_string(),
            |done| format!("{}\n(nombres nouveaux : {})", done.body, done.numbers_differ),
        );
        self.note(good, began, &format!("{name} ({lang})\n{told}"));
        Ok(())
    }
}

/// Le nom d'une ligne du catalogue, sans sa description.
fn name(line: &str) -> &str {
    line.split_once(" : ").map_or(line, |(name, _)| name)
}

/// Trois colonnes séparées par des tabulations.
fn fields(line: &str) -> R<[&str; 3]> {
    line.split('\t').collect::<Vec<_>>().try_into().map_err(|_| format!("ligne illisible : {line}").into())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> R {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (url, model, what, file, catalogue) = match args.as_slice() {
        [url, model, what, file] => (url, model, what, file, None),
        [url, model, what, file, catalogue] => (url, model, what, file, Some(catalogue)),
        _ => return Err("adresse, modèle, sorte, fichier, et le catalogue pour `etiquettes`".into()),
    };
    let catalogue = catalogue.map(std::fs::read_to_string).transpose()?.unwrap_or_default();
    let catalogue: Vec<String> = catalogue.lines().map(|line| line.replace('\t', " : ")).collect();
    let profile = Profile::local();
    let client =
        OpenAiCompatible::new(&profile, Endpoint::parse(url)?, model, None, Reach::Direct, Dialect::LLAMA_CPP)?;
    let now = Timestamp::from_unix_micros(0)?;
    let ledger = Ledger::new(DailyBudget::for_profile(&profile, 10_000, u32::MAX), now, Usage::default());
    let (good, all, spent, slowest) = (0, 0, Duration::ZERO, Duration::ZERO);
    let mut trial = Trial {
        client: Heard(client, Mutex::default()),
        ledger,
        now,
        profile,
        good,
        all,
        shown: 0,
        shown_good: 0,
        spent,
        slowest,
    };
    let text = std::fs::read_to_string(file)?;
    match what.as_str() {
        "echanges" => {
            for exchange in text.split("# ").skip(1) {
                trial.summed_up(exchange).await?;
            }
        }
        what => {
            for line in text.lines() {
                match what {
                    "ordres" => trial.order(line).await?,
                    "etiquettes" => trial.tagged(&catalogue, line).await?,
                    "dictees" => trial.told(line).await?,
                    "traductions" => trial.translated(line).await?,
                    _ => return Err("ordres, etiquettes, dictees, traductions ou echanges".into()),
                }
            }
        }
    }
    let Trial { good, all, shown, shown_good, spent, slowest, ledger, .. } = trial;
    if shown > 0 {
        println!("\nétiquettes proposées : {shown_good} bonnes sur {shown}");
    }
    println!(
        "\n{good} sur {all} ; {:.1} s en moyenne, {:.1} s au plus ; {:?}",
        spent.as_secs_f32() / all.max(1) as f32,
        slowest.as_secs_f32(),
        ledger.used()
    );
    Ok(())
}
