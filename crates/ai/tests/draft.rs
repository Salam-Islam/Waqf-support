//! P6-T5b (AI §4) : un brouillon, de la question à la réponse vérifiée. Données fictives.

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::context::{ContextError, Nonce, Question};
use ai::draft::{Material, NoDraft, RULES, RULES_VERSION, Written, screen, write};
use ai::guard::Reserved;
use ai::llm::{ChatReply, LlmError, Reasoning};
use ai::personal::Known;
use ai::profile::Profile;
use ai::scripted::ScriptedLlm;
use ai::verify::{Blocked, HandoffReason, Outcome};
use domain::ports::{SecretRng, SecretRngError};
use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
use domain::source::{Source, SourceId};
use domain::timestamp::Timestamp;
use domain::{Locale, ResponseId};
use serde_json::json;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ID: &str = "0190a8f0-0000-7000-8000-000000000001";
const TEXT: &str = "Débranchez l'écran, attendez une minute, puis rebranchez-le.";
const QUESTION: &str = "Bonjour, je m'appelle Yacine, mon écran est noir depuis hier.";

struct Fixed;

impl SecretRng for Fixed {
    fn fill_secret(&mut self, buf: &mut [u8]) -> Result<(), SecretRngError> {
        buf.fill(7);
        Ok(())
    }
}

fn reply(text: &str) -> Result<ChatReply, LlmError> {
    Ok(ChatReply { text: text.to_owned(), input_tokens: 500, output_tokens: 100 })
}

fn answer(text: &str) -> String {
    json!({
        "decision": "answer", "language": "fr", "answer_markdown": text,
        "citations": [{ "source_id": ID, "quote": "attendez une minute, puis" }],
        "clarifying_question": null, "handoff_reason": null, "confidence": 0.8
    })
    .to_string()
}

/// Un essai entier ; rend aussi le nombre d'appels au modèle.
async fn attempt(llm: &ScriptedLlm, question: &str, with_source: bool, calls: u32) -> R<Result<Written, NoDraft>> {
    let profile = Profile::local();
    let allowed = AllowedLinks::parse(&["example.org/aide"])?;
    let mut sources = vec![Source {
        id: SourceId::Response(ResponseId::parse(ID)?),
        lang: Locale::parse("fr")?,
        title: ResponseTitle::parse("Écran noir")?,
        text: ResponseText::parse(TEXT, TextKind::Common, &allowed)?,
    }];
    if !with_source {
        sources.clear();
    }
    let now = Timestamp::from_unix_micros(0)?;
    let ledger = Ledger::new(DailyBudget::for_profile(&profile, calls, 10_000), now, Usage::default());
    let lang = Locale::parse("fr")?;
    let material = Material { profile: &profile, lang, sources: &sources, allowed: &allowed, reasoning: Reasoning::On };
    let question = match screen(&profile, question, &[Known::Name("Mosquée An-Nour")]) {
        Ok(question) => question,
        Err(refused) => return Ok(Err(refused)),
    };
    Ok(write(llm, &ledger, now, &material, question, Nonce::draw(&mut Fixed)?).await)
}

#[tokio::test]
async fn ac_p6_t5_draft_from_question_to_verified_answer() -> R {
    let good = "Bonjour [PERSONNE_1], débranchez votre écran, attendez une minute, puis rebranchez-le.";
    let llm = ScriptedLlm::new(vec![reply(&answer(good))]);
    let written = attempt(&llm, QUESTION, true, 1).await??;
    let Outcome::Answer(draft) = &written.outcome else { return Err("pas de réponse".into()) };
    assert_eq!(draft.text(), good.replace("[PERSONNE_1]", "Yacine"));
    assert_eq!((draft.sources().len(), written.question_cut, llm.requests().len()), (1, false, 1));
    let long = format!("{QUESTION} {}", "mot ".repeat(1_000));
    let llm = ScriptedLlm::new(vec![reply(&answer(good))]);
    assert!(attempt(&llm, &long, true, 1).await??.question_cut);
    Ok(())
}

/// Un sujet réservé dans la partie que le modèle ne lira pas écarte aussi le brouillon.
#[tokio::test]
async fn ac_p6_t5_reserved_topic_seen_after_the_cut() -> R {
    let llm = ScriptedLlm::new(vec![]);
    let long = format!("{QUESTION} {} La musique est-elle haram ?", "mot ".repeat(1_000));
    assert_eq!(attempt(&llm, &long, true, 1).await?, Err(NoDraft::Reserved(Reserved::Religious)));
    assert!(llm.requests().is_empty());
    Ok(())
}

/// Sujet réservé, question vide, aucune source ou budget épuisé : le modèle n'est jamais appelé.
#[tokio::test]
async fn ac_p6_t5_no_call_without_need() -> R {
    let llm = ScriptedLlm::new(vec![]);
    for (question, with_source, calls, expected) in [
        ("La musique est-elle haram ?", true, 1, NoDraft::Reserved(Reserved::Religious)),
        ("À quelle heure est la prière ?", true, 1, NoDraft::Reserved(Reserved::PrayerTime)),
        ("Je veux le compte de ma mosquée", true, 1, NoDraft::Reserved(Reserved::MosqueAccount)),
        ("Je veux récupérer le compte de la Mosquée An-Nour", true, 1, NoDraft::Reserved(Reserved::MosqueAccount)),
        ("?!", true, 1, NoDraft::Context(ContextError::EmptyQuestion)),
        (QUESTION, false, 1, NoDraft::Context(ContextError::NoSource)),
        (QUESTION, true, 0, NoDraft::Model(LlmError::BudgetExhausted)),
    ] {
        assert_eq!(attempt(&llm, question, with_source, calls).await?, Err(expected), "{question}");
    }
    assert!(llm.requests().is_empty());
    Ok(())
}

/// `write` refuse aussi une question que l'appelant n'a pas passée par `screen`.
#[tokio::test]
async fn ac_p6_t5_write_checks_the_subject_itself() -> R {
    let (profile, llm) = (Profile::local(), ScriptedLlm::new(vec![reply(&answer(TEXT))]));
    let (now, allowed) = (Timestamp::from_unix_micros(0)?, AllowedLinks::parse(&["example.org/aide"])?);
    let ledger = Ledger::new(DailyBudget::for_profile(&profile, 1, 10_000), now, Usage::default());
    let lang = Locale::parse("fr")?;
    let material = Material { profile: &profile, lang, sources: &[], allowed: &allowed, reasoning: Reasoning::On };
    let question = Question::prepare(&profile, "La musique est-elle haram ?", &[])?;
    let refused = write(&llm, &ledger, now, &material, question, Nonce::draw(&mut Fixed)?).await;
    assert_eq!(refused, Err(NoDraft::Reserved(Reserved::Religious)));
    Ok(())
}

/// Une réponse refusée ou une panne : pas de brouillon, un seul appel, et l'erreur ne porte rien du message.
#[tokio::test]
async fn ac_p6_t5_refused_reply_gives_no_draft() -> R {
    let bad = answer("Bonjour, la prière est à 17:30, débranchez votre écran.");
    for (scripted, expected) in [
        (reply(&bad), NoDraft::Blocked(Blocked::Time)),
        (reply("Bonjour"), NoDraft::Blocked(Blocked::Contract)),
        (Err(LlmError::Timeout), NoDraft::Model(LlmError::Timeout)),
    ] {
        let llm = ScriptedLlm::new(vec![scripted, reply(&bad)]);
        let refused = attempt(&llm, QUESTION, true, 5).await?;
        assert_eq!((refused.as_ref().err(), llm.requests().len()), (Some(&expected), 1));
        assert!(!expected.to_string().contains("17:30"));
    }
    let handoff = json!({
        "decision": "handoff", "language": "fr", "answer_markdown": null, "citations": [],
        "clarifying_question": null, "handoff_reason": "not_covered", "confidence": 0.1
    });
    let llm = ScriptedLlm::new(vec![reply(&handoff.to_string())]);
    let written = attempt(&llm, QUESTION, true, 1).await??;
    assert_eq!(written.outcome, Outcome::Handoff(HandoffReason::NotCovered));
    Ok(())
}

/// Le gabarit nomme les champs du contrat ; le changer oblige à changer sa version (empreinte FNV-1a figée ici).
#[test]
fn ac_p6_t5_rules_name_the_contract() {
    for field in
        ["decision", "language", "answer_markdown", "citations", "clarifying_question", "handoff_reason", "confidence"]
    {
        assert!(RULES.contains(&format!("\"{field}\"")), "{field}");
    }
    let print = RULES.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    assert_eq!((RULES_VERSION, print), (1, 10_916_187_026_020_051_297));
}
