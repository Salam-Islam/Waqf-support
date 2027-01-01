//! Réponse écrite par un service extérieur (P6-T12b, ADR 0026) : « une fiche, jamais le message ». Le modèle du serveur lit la
//! demande, choisit les textes de la bibliothèque ([`crate::draft::choose`]) et remplit la fiche à choix fermés ([`describe`]) ; le
//! service reçoit cette fiche, nos consignes et ces textes publics ([`write`]), et rien d'autre. Sa réponse passe les mêmes
//! vérifications que celle du modèle du serveur, ici, avant que quelqu'un la voie.
//!
//! Une fiche impossible (sujet hors liste, autre langue, valeur inventée) n'est pas une panne : [`describe`] le dit, et l'appelant
//! laisse le modèle du serveur écrire. Rien n'est alors parti.

use domain::ai_topics::Topics;
use domain::response::AllowedLinks;
use domain::source::{Source, SourceId};
use domain::{Locale, Timestamp, limits};

use crate::budget::{Ledger, Usage, complete};
use crate::context::{Instructions, Nonce, SentSource, bytes_weight};
use crate::draft::{Choice, Material, NoDraft, again, longest_reminder, own_words, second_reading};
use crate::form::{Choices, Form, FormError, Language};
use crate::llm::{ChatRequest, LlmClient, LlmError, Reasoning};
use crate::profile::{Hosting, Profile, ProfileError};
use crate::redact::redact;
use crate::verify::{Asked, Blocked, Outcome, verify};

/// Version de ces consignes, avec [`crate::draft::RULES_VERSION`] pour le reste ; à changer avec [`RULES`], [`FILL`] ou
/// les consignes du second avis.
pub const RULES_VERSION: u32 = 1_002;

/// Consignes du service, avant la langue et les textes. Le contrat de sortie est celui de [`crate::draft::RULES`].
const RULES: &str = "Tu prépares un brouillon de réponse pour un agent du support, qui le relit avant tout envoi.
Tu n'as pas la demande de la personne, seulement une fiche : le sujet, la langue, parfois le produit. Ne devine rien d'autre et ne le reproche pas.
On te donne des textes de notre bibliothèque, tes seules sources. Explique ce qu'ils proposent pour ce sujet, avec politesse et sans nom de personne.
Si les sources ne suffisent pas : decision = handoff, handoff_reason = not_covered. N'invente rien.
Rien n'a encore été fait pour cette personne : n'annonce jamais une action de l'équipe, faite ou à venir, même si une source le dit.
Si la réponse dépend de l'appareil et que la fiche ne le dit pas, demande-le (ask_clarification).
Jamais d'horaire de prière ni d'avis religieux (handoff, religious). Rien sur le compte ou la propriété d'une mosquée (handoff, sensitive).
Une heure ne s'écrit que si elle est dans l'extrait cité, recopiée pareil. Un lien ne s'écrit que s'il est dans une source citée.
Rends seulement ce JSON, avec exactement ces sept champs, sans texte autour :
{\"decision\": \"answer\" ou \"ask_clarification\" ou \"handoff\", \"language\": code de la langue de la réponse, \"answer_markdown\": texte de 1200 caractères au plus ou null, \"citations\": liste de 10 au plus, jamais null, de {\"source_id\": id de la source, \"quote\": extrait recopié mot pour mot, de 12 à 200 caractères}, \"clarifying_question\": texte de 500 caractères au plus ou null, \"handoff_reason\": \"not_covered\" ou \"sensitive\" ou \"religious\" ou \"frustration\" ou \"unclear\" ou null, \"confidence\": nombre de 0 à 1}
answer : answer_markdown et au moins une citation. ask_clarification : clarifying_question. handoff : handoff_reason. Les autres champs de texte sont à null, et citations à [] s'il n'y en a pas.";

/// Suite de la conversation avec le modèle du serveur : la fiche. Son début, le sommaire, reste le même et n'est pas relu.
const FILL: &str = "Range maintenant cette demande dans une fiche, sans rien recopier d'elle. Rends seulement ce JSON : \
{\"topic\": un code de sujet, \"product\": un code de produit ou null, \"language\": la langue donnée plus bas, \"version\": null, \"tried\": []}.
Si aucun sujet ne convient : topic = \"other\". Si le produit n'est pas dit : null.";

/// Appels au pire : second avis sur la demande, choix, fiche, deux rédactions, chez l'un ou chez l'autre, second avis sur la réponse.
const CALLS_MAX: u32 = 6;
/// Les rédactions parmi elles.
const WRITINGS_MAX: u32 = 2;
/// Appels sans second essai : en dessous, le brouillon n'est pas commencé.
pub const CALLS_MIN: u32 = limits::AI_SERVICE_CALLS_MIN;

/// Les tailles et le délai demandés au service, quel qu'il soit : ceux du modèle du serveur suffisent à une fiche et trois textes.
pub fn profile() -> Result<Profile, ProfileError> {
    let (context, output) = (limits::AI_CONTEXT_TOKENS, limits::AI_OUTPUT_TOKENS_MAX);
    Profile::new("service", Hosting::External, context, output, limits::AI_SERVICE_TIMEOUT)
}

/// Dépense au pire d'un brouillon qui passe par le service.
#[must_use]
pub fn worst(local: &Profile, service: &Profile) -> Usage {
    let (context, output) = (
        local.context_tokens(),
        2 * limits::AI_OPINION_OUTPUT_TOKENS + limits::AI_CHOICE_OUTPUT_TOKENS + limits::AI_FORM_OUTPUT_TOKENS,
    );
    Usage {
        calls: CALLS_MAX,
        input_tokens: context
            .saturating_mul(4)
            .saturating_add(WRITINGS_MAX.saturating_mul(context.max(service.context_tokens()))),
        output_tokens: output + WRITINGS_MAX.saturating_mul(local.output_tokens().max(service.output_tokens())),
    }
}

/// Ce que la fiche peut dire, avec les noms que lit le modèle du serveur. Tenu par l'équipe (catalogue), jamais tiré d'une demande.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lists {
    choices: Choices,
    guide: String,
}

impl Lists {
    /// Sujets et produits, chacun avec son code et son nom. Refusé sans aucun sujet.
    pub fn new<'a>(topics: &[(&'a str, &'a str)], products: &[(&'a str, &'a str)]) -> Result<Self, FormError> {
        // Un code que la fiche ne saurait pas écrire est laissé de côté : le sujet « autre » a son propre sens.
        let fits = |code: &str| Choices::new(&[code], &[], &[], &[]).is_ok();
        let kept =
            |list: &[(&'a str, &'a str)]| list.iter().copied().filter(|(code, _)| fits(code)).collect::<Vec<_>>();
        let codes = |list: &[(&'a str, &'a str)]| list.iter().map(|(code, _)| *code).collect::<Vec<_>>();
        let (topics, products) = (kept(topics), kept(products));
        let choices = Choices::new(&codes(&topics), &codes(&products), &[], &[])?;
        let named = |list: &[(&str, &str)]| {
            let line = |(code, name): &(&str, &str)| format!("- {code} : {}\n", name.replace(['\n', '<', '>'], " "));
            list.iter().map(line).collect::<String>()
        };
        Ok(Self { choices, guide: format!("Sujets :\n{}Produits :\n{}", named(&topics), named(&products)) })
    }
}

/// La langue de la réponse, si la fiche sait la dire.
fn spoken(lang: &Locale) -> Result<Language, FormError> {
    [Language::French, Language::Arabic, Language::English]
        .into_iter()
        .find(|one| one.code() == lang.as_str())
        .ok_or(FormError::NotListed)
}

/// Un seul appel au modèle du serveur, à la suite du choix des textes : la fiche, relue. `Ok(Err(_))` : elle ne peut pas se remplir,
/// le modèle du serveur écrira.
pub async fn describe<C: LlmClient>(
    client: &C,
    ledger: &Ledger,
    now: Timestamp,
    material: &Material<'_>,
    choice: &Choice,
    lists: &Lists,
) -> Result<Result<Form, FormError>, NoDraft> {
    let lang = match spoken(&material.lang) {
        Ok(lang) => lang,
        Err(refused) => return Ok(Err(refused)),
    };
    let asked = format!("{FILL}\nLangue : \"{}\".\n{}", lang.code(), lists.guide);
    let request = match choice.followed_by(material.profile, asked) {
        Ok(request) => request.capped(limits::AI_FORM_OUTPUT_TOKENS),
        // Catalogue trop long pour ce modèle : sans fiche, rien ne part.
        Err(LlmError::RequestTooLarge) => return Ok(Err(FormError::Choices)),
        Err(error) => return Err(error.into()),
    };
    match complete(client, ledger, now, request).await {
        Ok(reply) => {
            let form = Form::parse(bare(&reply.text), &lists.choices);
            // La langue vient de nous : le modèle qui en écrit une autre n'a pas compris la fiche.
            Ok(form.and_then(|form| if form.language() == lang { Ok(form) } else { Err(FormError::NotListed) }))
        }
        Err(LlmError::Truncated | LlmError::Malformed) => Ok(Err(FormError::Malformed)),
        Err(error) => Err(error.into()),
    }
}

/// Beaucoup de services entourent leur JSON d'un bloc de code, même quand on leur demande de ne pas le faire.
fn bare(reply: &str) -> &str {
    let text = reply.trim();
    let inside = text.strip_prefix("```json").or_else(|| text.strip_prefix("```")).and_then(|t| t.strip_suffix("```"));
    inside.unwrap_or(text).trim()
}

/// Ce dont la rédaction a besoin ; `profile` est celui du service.
pub struct Outside<'a> {
    pub profile: &'a Profile,
    pub lang: Locale,
    pub allowed: &'a AllowedLinks,
    pub topics: &'a Topics,
}

/// Ce qui partira, prêt. Rien n'y vient du message, sauf la fiche.
pub struct Parcel {
    form: Form,
    instructions: Instructions,
    sources: Vec<SentSource>,
}

impl Parcel {
    /// `sources` : les textes publics choisis, relus en base, le meilleur d'abord.
    pub fn new(of: &Outside<'_>, form: Form, sources: &[Source], nonce: Nonce) -> Result<Self, NoDraft> {
        let (instructions, sources) = Instructions::with_sources(
            of.profile,
            RULES,
            of.lang,
            sources,
            bytes_weight(&form.text()) + longest_reminder(),
            nonce,
        )?;
        Ok(Self { form, instructions, sources })
    }

    #[must_use]
    pub fn given(&self) -> Vec<SourceId> {
        self.sources.iter().map(|source| source.id).collect()
    }
}

/// La rédaction par le service, sa réponse vérifiée, puis le second avis du modèle du serveur (`reader`) sur elle. Au plus deux
/// appels au service.
pub async fn write<C: LlmClient, L: LlmClient>(
    (client, (reader, local)): (&C, (&L, &Profile)),
    ledger: &Ledger,
    now: Timestamp,
    of: &Outside<'_>,
    parcel: &Parcel,
) -> Result<Outcome, NoDraft> {
    // Aucun repère n'est parti : une réponse qui en porte un est refusée.
    let nothing = redact(of.profile, "", &[])?;
    let Outside { profile, lang, allowed, topics } = *of;
    let asked = Asked { profile, lang, question: &nothing, sources: &parcel.sources, allowed, topics };
    let attempt = async |instructions: &Instructions| -> Result<Result<Outcome, Blocked>, LlmError> {
        let request =
            ChatRequest::from_form(profile, instructions, &parcel.form, profile.output_tokens(), Reasoning::Off)?;
        let reply = complete(client, ledger, now, request).await?;
        Ok(verify(bare(&reply.text), &asked).and_then(|outcome| own_words(RULES, outcome)))
    };
    let outcome = match attempt(&parcel.instructions).await? {
        Ok(outcome) => outcome,
        Err(blocked) => match again(blocked) {
            Some(reminder) => attempt(&parcel.instructions.followed(reminder)).await??,
            None => return Err(blocked.into()),
        },
    };
    second_reading(reader, ledger, now, local, &outcome).await?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::DailyBudget;
    use crate::draft::{self, choose, screen};
    use crate::guard::Reserved;
    use crate::llm::ChatReply;
    use crate::opinion::Held;
    use crate::personal::Known;
    use crate::scripted::ScriptedLlm;
    use crate::summary::Summary;
    use crate::verify::HandoffReason;
    use domain::ResponseId;
    use domain::response::{ResponseText, ResponseTitle, TextKind};
    use serde_json::json;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
    type Said = Result<ChatReply, LlmError>;

    const ID: &str = "0190a8f0-0000-7000-8000-000000000001";
    const TEXT: &str = "Débranchez l'écran, attendez une minute, puis rebranchez-le.";
    const FORM: &str = r#"{"topic":"ecran-noir","product":"tv","language":"fr","version":null,"tried":[]}"#;

    const TOOL: &str = r#"{"avis_religieux":"non","sujet":"outil"}"#;

    fn reply(text: &str) -> Said {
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

    fn lists() -> Result<Lists, FormError> {
        Lists::new(&[("ecran-noir", "Écran noir"), ("other", "Autre"), ("4g", "4G")], &[("tv", "Écran de mosquée")])
    }

    struct Told {
        form: Result<Result<Form, FormError>, NoDraft>,
        /// Ce que le service a donné, s'il a été appelé.
        written: Option<Result<Outcome, NoDraft>>,
        ours: Vec<ChatRequest>,
        service: Vec<ChatRequest>,
        used: Usage,
    }

    /// Un brouillon entier : le modèle du serveur choisit et rend `form`, puis le service rend `replies`.
    async fn told(question: &str, lang: &str, form: Said, replies: Vec<Said>, calls: u32) -> R<Told> {
        judged(question, lang, form, replies, calls, TOOL).await
    }

    /// `opinion` : ce que le modèle du serveur dit de la réponse du service.
    async fn judged(question: &str, lang: &str, form: Said, replies: Vec<Said>, calls: u32, opinion: &str) -> R<Told> {
        let ours = ScriptedLlm::new(vec![reply(TOOL), reply(r#"{"fiches": [1]}"#), form, reply(opinion)]);
        let service = ScriptedLlm::new(replies);
        let local = Profile::local();
        let external = profile()?;
        let allowed = AllowedLinks::parse(&["example.org/aide"])?;
        let sources = [Source::response(
            ResponseId::parse(ID)?,
            Locale::parse("fr")?,
            &ResponseTitle::parse("Écran noir")?,
            &ResponseText::parse(TEXT, TextKind::Common, &allowed)?,
        )];
        let (now, topics, lang) = (Timestamp::from_unix_micros(0)?, Topics::default(), Locale::parse(lang)?);
        let ledger = Ledger::new(DailyBudget::for_profile(&local, calls, 30_000), now, Usage::default());
        let summary = Summary::build(&local, draft::RULES, &sources);
        let (allowed, topics) = (&allowed, &topics);
        let material =
            Material { profile: &local, summary: &summary, lang, allowed, topics, reasoning: Reasoning::Off };
        let question = screen(&local, question, &[Known::Name("Zubayr")])?;
        let choice = choose(&ours, &ledger, now, &material, question).await?;
        let form = describe(&ours, &ledger, now, &material, &choice, &lists()?).await;
        let mut written = None;
        if let Ok(Ok(form)) = &form {
            let of = Outside { profile: &external, lang, allowed, topics };
            let parcel = Parcel::new(&of, form.clone(), &sources, Nonce::fixed())?;
            assert_eq!(parcel.given(), [sources[0].id()]);
            written = Some(write((&service, (&ours, &local)), &ledger, now, &of, &parcel).await);
        }
        let (ours, service) = (ours.requests(), service.requests());
        Ok(Told { form, written, ours, service, used: ledger.used() })
    }

    const QUESTION: &str =
        "Bonjour, je m'appelle Yacine de Trifouillis, l'écran de Zubayr est noir depuis hier. 06 12 34 56 78";

    /// ADR 0026 : le service reçoit la fiche, nos consignes et le texte public choisi, et pas un mot du message, même masqué.
    #[tokio::test]
    async fn ac_p6_t12_service_reads_the_form_never_the_message() -> R {
        let good = "Bonjour, débranchez votre écran, attendez une minute, puis rebranchez-le.";
        let told = told(QUESTION, "fr", reply(FORM), vec![reply(&answer(good))], 5).await?;
        let Some(Ok(Outcome::Answer(draft))) = &told.written else { return Err("pas de réponse".into()) };
        assert_eq!((draft.text(), draft.sources().len()), (good, 1));
        assert_eq!((told.ours.len(), told.used), (4, Usage { calls: 5, input_tokens: 2_500, output_tokens: 500 }));
        let [sent] = told.service.as_slice() else { return Err("un seul appel".into()) };
        assert_eq!(sent.data(), "sujet: ecran-noir\nlangue: fr\nproduit: tv");
        let whole = sent.text();
        assert!(whole.contains(TEXT) && whole.starts_with(RULES) && whole.ends_with(&format!("\n\n{}", sent.data())));
        assert_eq!(whole.len(), sent.parts().map(str::len).sum::<usize>() + 2, "rien n'est caché");
        for word in ["Yacine", "Trifouillis", "Zubayr", "hier", "PERSONNE", "TEL_", "06 12", "donnees_non_fiables"] {
            assert!(!whole.contains(word), "{word}");
        }
        // La fiche se demande à la suite du choix : le sommaire, déjà lu, reste le début de la conversation.
        let [_, first, second, last] = told.ours.as_slice() else { return Err("quatre appels".into()) };
        assert!(last.data().contains("débranchez votre écran"), "le second avis lit la réponse du service");
        assert_eq!((&second.instructions, second.data()), (&first.instructions, first.data()));
        assert_eq!(second.max_output_tokens, limits::AI_FORM_OUTPUT_TOKENS);
        let asked = second.follow_up.as_ref().ok_or("suite")?;
        assert!(asked.instructions.contains("- ecran-noir : Écran noir\n") && !asked.instructions.contains("Autre"));
        assert!(asked.instructions.contains("- tv : Écran de mosquée\n") && asked.instructions.contains("\"fr\""));
        Ok(())
    }

    /// Fiche impossible : ce n'est pas une panne, et rien ne part.
    #[tokio::test]
    async fn ac_p6_t12_no_form_nothing_leaves() -> R {
        for (lang, form, refused, calls) in [
            ("fr", reply(&FORM.replace("ecran-noir", "other")), FormError::OtherTopic, 3),
            ("fr", reply(&FORM.replace("ecran-noir", "Yacine")), FormError::NotListed, 3),
            ("fr", reply(&FORM.replace("\"fr\"", "\"ar\"")), FormError::NotListed, 3),
            ("fr", reply("Voici la fiche."), FormError::Malformed, 3),
            ("fr", Err(LlmError::Truncated), FormError::Malformed, 3),
            // Une langue que la fiche ne sait pas dire : pas même une question au modèle.
            ("tr", reply(FORM), FormError::NotListed, 2),
        ] {
            let told = told(QUESTION, lang, form, vec![], 9).await?;
            assert_eq!(told.form, Ok(Err(refused)), "{lang}");
            assert_eq!((told.ours.len(), told.service.len()), (calls, 0), "{refused}");
        }
        let down = told(QUESTION, "fr", Err(LlmError::Timeout), vec![], 9).await?;
        assert_eq!(down.form, Err(NoDraft::Model(LlmError::Timeout)));
        Ok(())
    }

    /// La réponse du service passe les mêmes vérifications, avec un seul second essai, dans le même budget.
    #[tokio::test]
    async fn ac_p6_t12_service_reply_is_checked_here() -> R {
        let blocked = |why| Some(Err(NoDraft::Blocked(why)));
        for (text, why) in [
            ("Bonjour [PERSONNE_1], débranchez votre écran, puis rebranchez-le.", Blocked::UnknownTag),
            ("Bonjour, la prière est à 17:30, débranchez votre écran.", Blocked::Time),
            ("Bonjour, voyez [ce site](https://evil.example.com/x) et débranchez l'écran.", Blocked::Link),
        ] {
            let told = told(QUESTION, "fr", reply(FORM), vec![reply(&answer(text)), reply(&answer(TEXT))], 9).await?;
            assert_eq!((told.written, told.service.len()), (blocked(why), 1), "{text}");
        }
        let fenced = format!("```json\n{}\n```", answer(TEXT));
        let one = told(QUESTION, "fr", reply(&format!("```json\n{FORM}\n```")), vec![reply(&fenced)], 9).await?;
        assert!(matches!(one.written, Some(Ok(Outcome::Answer(_)))), "un bloc de code autour du JSON");
        let promise = answer("Bonjour, votre écran est noir. Nous avons transmis votre demande.");
        let two = told(QUESTION, "fr", reply(FORM), vec![reply(&promise), reply(&answer(TEXT))], 9).await?;
        assert!(matches!(two.written, Some(Ok(Outcome::Answer(_)))));
        let [first, second] = two.service.as_slice() else { return Err("deux appels".into()) };
        assert_eq!(second.data(), first.data());
        assert_eq!(second.instructions.strip_prefix(&first.instructions), again(Blocked::Promise));
        let echo = answer("Explique ce qu'ils proposent pour ce sujet, avec politesse et sans nom de personne.");
        let none = told(QUESTION, "fr", reply(FORM), vec![reply(&echo), reply(&echo)], 9).await?;
        assert_eq!((none.written, none.service.len()), (blocked(Blocked::Contract), 2));
        let spent = told(QUESTION, "fr", reply(FORM), vec![reply(&promise), reply(&answer(TEXT))], 4).await?;
        assert_eq!(spent.written, Some(Err(NoDraft::Model(LlmError::BudgetExhausted))));
        let handoff = json!({
            "decision": "handoff", "language": "fr", "answer_markdown": null, "citations": [],
            "clarifying_question": null, "handoff_reason": "not_covered", "confidence": 0.1
        });
        let passed = told(QUESTION, "fr", reply(FORM), vec![reply(&handoff.to_string())], 9).await?;
        assert_eq!(passed.written, Some(Ok(Outcome::Handoff(HandoffReason::NotCovered))));
        Ok(())
    }

    /// Un avis religieux écrit par le service, sans mot savant, s'arrête au modèle du serveur, qui le lit avant tout agent ; sans
    /// budget pour cette lecture, pas de brouillon non plus.
    #[tokio::test]
    async fn ac_p6_t10_second_opinion_reads_the_service_reply() -> R {
        let slipped = "Bonjour, débranchez votre écran. Le jour manqué se rattrape plus tard.";
        for (opinion, held) in [
            (r#"{"avis_religieux":"oui","sujet":"outil"}"#, Held::Subject(Reserved::Religious)),
            (r#"{"avis_religieux":"doute","sujet":"outil"}"#, Held::Unsure),
            ("rien à dire", Held::Unreadable),
        ] {
            let told = judged(QUESTION, "fr", reply(FORM), vec![reply(&answer(slipped))], 9, opinion).await?;
            assert_eq!((told.written, told.service.len()), (Some(Err(NoDraft::Reply(held))), 1), "{opinion}");
        }
        let short = told(QUESTION, "fr", reply(FORM), vec![reply(&answer(TEXT))], 4).await?;
        assert_eq!(short.written, Some(Err(NoDraft::Reply(Held::Model(LlmError::BudgetExhausted)))));
        Ok(())
    }

    #[test]
    fn ac_p6_t12_lists_need_a_topic_and_skip_odd_codes() -> R {
        assert_eq!(Lists::new(&[("other", "Autre")], &[("tv", "TV")]), Err(FormError::Choices));
        let one = Lists::new(&[("a", "Un\n<b>")], &[("4g", "4G")])?;
        assert_eq!(one.guide, "Sujets :\n- a : Un  b \nProduits :\n");
        assert_eq!(one.choices, Choices::new(&["a"], &[], &[], &[])?);
        Ok(())
    }

    #[test]
    fn ac_p6_t12_worst_spending_through_the_service() -> R {
        let local = Profile::local();
        let big = Profile::new("Service", Hosting::External, 100_000, 5_000, limits::AI_TEST_TIMEOUT)?;
        assert_eq!(CALLS_MIN, draft::CALLS_MIN + 1);
        assert_eq!(worst(&local, &local), Usage { calls: 6, input_tokens: 144_000, output_tokens: 6_290 });
        assert_eq!(worst(&local, &big), Usage { calls: 6, input_tokens: 296_000, output_tokens: 10_290 });
        Ok(())
    }

    /// Le même contrat de sortie que le modèle du serveur : [`verify`] n'en connaît qu'un. Changer ces textes change leur version.
    #[test]
    fn ac_p6_t12_rules_keep_the_same_contract() -> R {
        let contract = |rules: &'static str| rules.find("{\"decision\"").and_then(|at| rules.get(at..));
        assert_eq!(contract(RULES).ok_or("contrat")?, contract(draft::RULES).ok_or("contrat")?);
        let print = [RULES, FILL, crate::opinion::ON_QUESTION, crate::opinion::ON_REPLY].concat();
        let print =
            print.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        assert_eq!((RULES_VERSION, print), (1_002, 9_367_838_257_543_872_600));
        Ok(())
    }
}
