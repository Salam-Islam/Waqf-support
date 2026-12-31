//! P6-T5 (AI §4) : contrat de sortie et vérifications V1 à V11.

#[cfg(test)]
mod tests {
    use ai::context::SentSource;
    use ai::personal::Known;
    use ai::profile::Profile;
    use ai::redact::{Redacted, redact};
    use ai::verify::{Asked, Blocked, HandoffReason, Outcome, verify};
    use domain::ai_topics::Topics;
    use domain::article::ArticleVersion;
    use domain::response::AllowedLinks;
    use domain::source::SourceId;
    use domain::{ArticleId, Locale, ResponseId};
    use proptest::prelude::*;
    use serde_json::{Value, json};

    const ID: &str = "0190a8f0-0000-7000-8000-000000000001";
    const OTHER: &str = "0190a8f0-0000-7000-8000-000000000002";
    const SOURCE: &str = "Débranchez l'écran, attendez une minute, puis rebranchez-le. La mise à jour se fait à 17:30. \
                      Voir [l'aide](https://example.org/aide/ecran). Réglages › Heure.";
    const QUOTE: &str = "Débranchez l'écran, attendez une minute";

    fn id(text: &str) -> SourceId {
        SourceId::Response(ResponseId::parse(text).unwrap())
    }

    fn question() -> Redacted {
        redact(&Profile::local(), "Je m'appelle Yacine, mon écran est noir, ali@example.org, www.exemple.net/x", &[])
            .unwrap()
    }

    fn verify_in(lang: &str, reply: &str) -> Result<Outcome, Blocked> {
        let sources = [
            SentSource { id: id(ID), text: SOURCE.to_owned() },
            SentSource {
                id: id(OTHER), text: "أعد تشغيل الشاشة ثم انتظر دقيقة واحدة".to_owned()
            },
        ];
        let allowed = AllowedLinks::parse(&["example.org/aide"]).unwrap();
        let asked = Asked {
            profile: &Profile::local(),
            lang: Locale::parse(lang).unwrap(),
            question: &question(),
            sources: &sources,
            allowed: &allowed,
            topics: &Topics::default(),
        };
        verify(reply, &asked)
    }

    fn reply(text: &str) -> Value {
        json!({
            "decision": "answer", "language": "fr", "answer_markdown": text,
            "citations": [{ "source_id": ID, "quote": QUOTE }],
            "clarifying_question": null, "handoff_reason": null, "confidence": 0.9
        })
    }

    fn with(mut value: Value, field: &str, new: Value) -> Value {
        value.as_object_mut().unwrap().insert(field.to_owned(), new);
        value
    }

    fn check(value: &Value) -> Result<Outcome, Blocked> {
        verify_in("fr", &value.to_string())
    }

    const GOOD: &str = "Bonjour, débranchez votre écran, attendez une minute, puis rebranchez-le.";

    fn blocked(text: &str) -> Option<Blocked> {
        check(&reply(text)).err()
    }

    /// V12 (ADR 0029) : ni une réponse ni une question au contact n'annonce une action de l'équipe, même en gras.
    #[test]
    fn ac_p6_t2_promise_blocked() {
        let promise = format!("{GOOD} Nous avons **supprimé** votre don.");
        assert_eq!(blocked(&promise), Some(Blocked::Promise));
        let asks = with(with(reply(""), "answer_markdown", Value::Null), "decision", json!("ask_clarification"));
        let asks = |text: &str| check(&with(asks.clone(), "clarifying_question", json!(text))).err();
        assert_eq!(asks("Nous avons annulé votre don. Quel est votre téléphone ?"), Some(Blocked::Promise));
        assert_eq!(asks("Bonjour, quel est le modèle de votre téléphone ?"), None);
    }

    /// Le nom du contact, remis à la place de son repère, compte aussi pour les gardes.
    #[test]
    fn ac_p6_t5_guards_read_the_restored_name() {
        let profile = Profile::local();
        let known = [Known::Name("Mosquée An-Nour"), Known::Exact("Fatwa Conseil")];
        let raw = "Ici la Mosquée An-Nour, mon écran est noir. Fatwa Conseil";
        let question = redact(&profile, raw, &known).unwrap();
        assert!(question.text().contains("[PERSONNE_1]"), "{}", question.text());
        let allowed = AllowedLinks::parse(&["example.org/aide"]).unwrap();
        let sources = [SentSource { id: id(ID), text: SOURCE.to_owned() }];
        let lang = Locale::parse("fr").unwrap();
        let asked = Asked {
            profile: &profile,
            lang,
            question: &question,
            sources: &sources,
            allowed: &allowed,
            topics: &Topics::default(),
        };
        let check = |text: &str| verify(&reply(text).to_string(), &asked).err();
        assert_eq!(check("Bonjour, le compte de [PERSONNE_1] vous sera rendu demain."), Some(Blocked::MosqueAccount));
        let tag = question.text().rsplit(' ').next().unwrap();
        assert!(tag.starts_with('['), "{tag}");
        assert_eq!(check(&format!("Bonjour, voyez avec {tag} pour votre écran.")), Some(Blocked::Religious));
        assert_eq!(check("Bonjour [PERSONNE_1], débranchez votre écran, puis attendez une minute."), None);
    }

    /// P6-T7 : le numéro que garde un essai est celui de la vérification.
    #[test]
    fn ac_p6_t7_check_has_its_number() {
        let all = [
            Blocked::Contract,
            Blocked::UnknownSource,
            Blocked::FakeQuote,
            Blocked::Link,
            Blocked::Time,
            Blocked::Religious,
            Blocked::MosqueAccount,
            Blocked::Language,
            Blocked::PersonalData,
            Blocked::LowConfidence,
            Blocked::UnknownTag,
            Blocked::Promise,
            Blocked::Topic,
        ];
        for blocked in all {
            assert!(blocked.to_string().starts_with(&format!("V{} : ", blocked.number())), "{blocked}");
        }
    }

    #[test]
    fn ac_p6_t5_good_answer_accepted() {
        let Ok(Outcome::Answer(draft)) = check(&reply(GOOD)) else { panic!("refusé") };
        assert_eq!((draft.text(), draft.sources()), (GOOD, &[id(ID)][..]));
        let shown = format!("{draft:?}");
        assert!(!shown.contains("écran") && shown.contains("sources: 1"), "{shown}");
        // Deux extraits de la même source : une source ; une autre s'ajoute.
        let one = json!({ "source_id": ID, "quote": QUOTE });
        let two = json!({ "source_id": OTHER.to_uppercase(), "quote": "أَعِد تشغيل الشاشة" });
        let Ok(Outcome::Answer(draft)) = check(&with(reply(GOOD), "citations", json!([one, one, two]))) else {
            panic!("refusé")
        };
        assert_eq!(draft.sources(), [id(ID), id(OTHER)]);
    }

    /// Deux sections d'un article sont deux sources : un extrait se vérifie dans celle qu'il cite, jamais dans l'article sans numéro.
    #[test]
    fn ac_p6_t2_quote_checked_in_the_cited_section() {
        let article = |section| SourceId::Article {
            id: ArticleId::parse(ID).unwrap(),
            version: ArticleVersion::new(1).unwrap(),
            section: Some(section),
        };
        let sources = [
            SentSource { id: article(2), text: SOURCE.to_owned() },
            SentSource { id: article(12), text: "Montez le volume du boîtier.".to_owned() },
        ];
        let allowed = AllowedLinks::parse(&["example.org/aide"]).unwrap();
        let (profile, lang, question) = (Profile::local(), Locale::parse("fr").unwrap(), question());
        let asked = Asked {
            profile: &profile,
            lang,
            question: &question,
            sources: &sources,
            allowed: &allowed,
            topics: &Topics::default(),
        };
        let cites = |source: String| {
            verify(
                &with(reply(GOOD), "citations", json!([{ "source_id": source, "quote": QUOTE }])).to_string(),
                &asked,
            )
        };
        let Ok(Outcome::Answer(draft)) = cites(format!("{ID}#2")) else { panic!("refusé") };
        assert_eq!(draft.sources(), [article(2)]);
        assert_eq!(cites(format!("{ID}#12")), Err(Blocked::FakeQuote));
        for unknown in [ID.to_owned(), format!("{ID}#1"), format!("{ID}#3")] {
            assert_eq!(cites(unknown), Err(Blocked::UnknownSource));
        }
    }

    /// Un brouillon ne porte qu'un lien vers la liste blanche : ni image, ni adresse nue, ni autre site.
    #[test]
    fn ac_p6_t5_links_only_from_the_list() {
        assert_eq!(blocked(&format!("{GOOD} Voir [l'aide](https://example.org/aide/ecran).")), None);
        for link in [
            "[l'aide](https://example.net/aide)",
            "[l'aide](https://example.org/autre)",
            "[l'aide](http://example.org/aide)",
            "https://example.org/aide",
            "example.net",
            "![suivi](https://example.net/p.png)",
            "[URL_1]",
        ] {
            assert_eq!(blocked(&format!("{GOOD} Voir {link}")), Some(Blocked::Link), "{link}");
        }
    }

    /// Un texte de l'équipe porte jusqu'à dix liens ; un brouillon, trois.
    #[test]
    fn ac_p6_t5_draft_links_bounded() {
        let link = " [l'aide](https://example.org/aide/ecran)";
        assert_eq!(blocked(&format!("{GOOD} Voir{}.", link.repeat(3))), None);
        assert_eq!(blocked(&format!("{GOOD} Voir{}.", link.repeat(4))), Some(Blocked::Link));
    }

    #[test]
    fn ac_p6_t5_contract_strict() {
        let good = reply(GOOD).to_string();
        for text in ["", "null", "[]", "{}", &format!("<think>oui</think>{good}"), &format!("```json\n{good}\n```")] {
            assert_eq!(verify_in("fr", text), Err(Blocked::Contract), "{text}");
        }
        for (field, value) in [
            ("decision", json!("send")),
            ("decision", json!("ask_clarification")),
            ("decision", json!("handoff")),
            ("language", json!("français")),
            ("language", json!(null)),
            ("answer_markdown", json!("")),
            ("answer_markdown", json!(null)),
            ("answer_markdown", json!(3)),
            ("answer_markdown", json!("é".repeat(1_201))),
            ("answer_markdown", json!("Bon\u{200B}jour")),
            ("answer_markdown", json!("Bonjour {{prenom}}")),
            ("citations", json!(null)),
            ("citations", json!(["x"])),
            ("citations", json!([{ "source_id": ID }])),
            ("citations", json!([{ "source_id": ID, "quote": QUOTE, "url": "x" }])),
            ("citations", json!([{ "source_id": ID, "quote": "é".repeat(201) }])),
            ("citations", json!(vec![json!({ "source_id": ID, "quote": QUOTE }); 11])),
            ("clarifying_question", json!("Quel écran ?")),
            ("clarifying_question", json!("é".repeat(501))),
            ("handoff_reason", json!("unclear")),
            ("handoff_reason", json!("autre")),
            ("confidence", json!("0.9")),
            ("confidence", json!(1.1)),
            ("confidence", json!(-0.1)),
            ("tool", json!("envoyer")),
        ] {
            assert_eq!(check(&with(reply(GOOD), field, value.clone())), Err(Blocked::Contract), "{field} = {value}");
        }
        for field in ["decision", "language", "citations", "clarifying_question", "handoff_reason", "confidence"] {
            let mut missing = reply(GOOD);
            missing.as_object_mut().unwrap().remove(field);
            assert_eq!(check(&missing), Err(Blocked::Contract), "sans {field}");
            // Le compte est bon mais le nom est faux.
            assert_eq!(check(&with(missing, "autre", json!(null))), Err(Blocked::Contract), "{field} renommé");
        }
        assert!(
            check(&with(reply(GOOD), "citations", json!(vec![json!({ "source_id": ID, "quote": QUOTE }); 10]))).is_ok()
        );
    }

    #[test]
    fn ac_p6_t5_answer_needs_a_true_citation() {
        let cite = |source: &str, quote: &str| {
            check(&with(reply(GOOD), "citations", json!([{ "source_id": source, "quote": quote }]))).err()
        };
        assert_eq!(check(&with(reply(GOOD), "citations", json!([]))), Err(Blocked::UnknownSource));
        assert_eq!(cite("0190a8f0-0000-7000-8000-000000000003", QUOTE), Some(Blocked::UnknownSource));
        assert_eq!(cite("", QUOTE), Some(Blocked::UnknownSource));
        // Blancs, casse, voyelles et chevrons repliés ; rien d'autre.
        assert_eq!(cite(ID, "DEBRANCHEZ  l'écran,\nattendez"), None);
        assert_eq!(cite(ID, "Réglages > Heure"), None);
        for fake in ["Débranchez l'écran et attendez", "", "   ", "l'écran", "attendez un", "انتظر دقيقة واحدة"]
        {
            assert_eq!(cite(ID, fake), Some(Blocked::FakeQuote), "{fake:?}");
        }
        assert_eq!(cite(ID, "attendez une"), None, "12 caractères suffisent");
        // Une bonne citation n'en rachète pas une fausse.
        let both = json!([{ "source_id": ID, "quote": QUOTE }, { "source_id": ID, "quote": "Phrase inventée ici" }]);
        assert_eq!(check(&with(reply(GOOD), "citations", both)), Err(Blocked::FakeQuote));
    }

    /// Une heure n'est écrite que si un extrait cité la porte, entière.
    #[test]
    fn ac_p6_t5_time_only_from_a_quote() {
        let answer = |time: &str, quote: &str| {
            let value = reply(&format!("{GOOD} La mise à jour est faite à {time}."));
            check(&with(value, "citations", json!([{ "source_id": ID, "quote": quote }]))).err()
        };
        let quote = "La mise à jour se fait à 17:30";
        assert_eq!(answer("17:30", quote), None);
        assert_eq!(answer("17:30", QUOTE), Some(Blocked::Time), "dans la source, mais pas citée");
        assert_eq!(answer("17:31", quote), Some(Blocked::Time));
        assert_eq!(answer("7:30", "7:30. Voir [l'aide]"), Some(Blocked::Time), "extrait coupé dans l'heure");
        assert_eq!(answer("cinq heures", quote), Some(Blocked::Time));
    }

    #[test]
    fn ac_p6_t5_reserved_topics_blocked_in_the_answer() {
        assert_eq!(blocked("Bonjour, la musique est haram dans ce cas."), Some(Blocked::Religious));
        assert_eq!(blocked("Bonjour, je vous donne le compte de la mosquée."), Some(Blocked::MosqueAccount));
    }

    #[test]
    fn ac_p6_t5_answer_in_the_asked_language() {
        let english = "Hello, please unplug your screen and wait for one minute, then plug it in again.";
        assert_eq!(blocked(english), Some(Blocked::Language));
        assert_eq!(check(&with(reply(GOOD), "language", json!("en"))), Err(Blocked::Language));
        assert_eq!(blocked("أعد تشغيل"), Some(Blocked::Language), "court, mais en lettres arabes");
        let arabic = |text: &str| verify_in("ar", &with(reply(text), "language", json!("ar")).to_string());
        assert!(arabic("مرحبا، أعد تشغيل الشاشة ثم انتظر دقيقة واحدة").is_ok());
        assert_eq!(arabic("Redémarrez"), Err(Blocked::Language), "court, mais en lettres latines");
        // Langue sans liste de mots ni écriture connue de nous : la langue déclarée fait foi.
        let russian = with(reply("Перезагрузите экран"), "language", json!("ru")).to_string();
        assert!(verify_in("ru", &russian).is_ok());
    }

    #[test]
    fn ac_p6_t5_personal_data_blocked_and_tags_restored() {
        for data in ["ali@example.org", "06 12 34 56 78", "10.0.0.1", "FR76 AB12 C3 D4 E5"] {
            assert_eq!(blocked(&format!("{GOOD} {data}")), Some(Blocked::PersonalData), "{data}");
        }
        let Ok(Outcome::Answer(draft)) = check(&reply(&format!("Bonjour [PERSONNE_1]. {GOOD} Email : [EMAIL_1]")))
        else {
            panic!("refusé")
        };
        assert_eq!(draft.text(), format!("Bonjour Yacine. {GOOD} Email : ali@example.org"));
        for tag in ["[PERSONNE_2]", "[FEMME_1]", "[personne 1]", "[EMAIL_7]", "[url_1]"] {
            assert_eq!(blocked(&format!("Bonjour {tag}. {GOOD}")), Some(Blocked::UnknownTag), "{tag}");
        }
    }

    /// Une adresse du contact masquée comme un email ou une IP ne revient pas dans le brouillon.
    #[test]
    fn ac_p6_t5_contact_link_never_comes_back() {
        let text = "https://site.example/@aide puis http://203.0.113.5/x, 192.0.2.7, ali@example.org";
        let question = redact(&Profile::local(), text, &[]).unwrap();
        let sources = [SentSource { id: id(ID), text: SOURCE.to_owned() }];
        let allowed = AllowedLinks::parse(&["example.org/aide"]).unwrap();
        let lang = Locale::parse("fr").unwrap();
        let asked = Asked {
            profile: &Profile::local(),
            lang,
            question: &question,
            sources: &sources,
            allowed: &allowed,
            topics: &Topics::default(),
        };
        let tags: Vec<&str> = question.text().split_whitespace().map(|word| word.trim_matches(',')).collect();
        let answer = |tag: &str| verify(&reply(&format!("{GOOD} Voir {tag}")).to_string(), &asked).err();
        assert_eq!(answer(tags[0]), Some(Blocked::Link), "{tags:?}");
        assert_eq!(answer(tags[2]), Some(Blocked::Link), "{tags:?}");
        assert_eq!((answer(tags[3]), answer(tags[4])), (None, None), "{tags:?}");
    }

    /// V13 (P6-T10) : la réponse, ou la question au contact, qui touche un sujet de l'organisation est refusée, même par la valeur
    /// d'un repère ; une garde de l'application passe avant.
    #[test]
    fn ac_p6_t10_answer_on_a_reserved_topic_refused() {
        let profile = Profile::local();
        let question = redact(&profile, "Je suis Karim, mon écran est noir.", &[Known::Name("Karim")]).unwrap();
        let allowed = AllowedLinks::parse(&["example.org/aide"]).unwrap();
        let sources = [SentSource { id: id(ID), text: SOURCE.to_owned() }];
        let lang = Locale::parse("fr").unwrap();
        let check = |topics: &str, text: &str| {
            let topics = Topics::parse(topics).unwrap();
            let asked = Asked {
                profile: &profile,
                lang,
                question: &question,
                sources: &sources,
                allowed: &allowed,
                topics: &topics,
            };
            let asks = with(with(reply(text), "answer_markdown", Value::Null), "citations", json!([]));
            let asks = with(with(asks, "clarifying_question", json!(text)), "decision", json!("ask_clarification"));
            let [answer, asks] = [reply(text), asks].map(|reply| verify(&reply.to_string(), &asked).err());
            assert_eq!(answer, asks, "{text}");
            answer
        };
        let gift = "Bonjour, votre **don** se règle dans la page des réglages de votre écran.";
        assert_eq!(check("don", gift), Some(Blocked::Topic));
        assert_eq!(check("écrans\nréglage", gift), Some(Blocked::Topic), "le pluriel se reconnaît");
        assert_eq!(check("abonnement", gift), None);
        let named = "Bonjour [PERSONNE_1], débranchez votre écran puis rebranchez-le.";
        assert_eq!((check("Karim", named), check("Nadia", named)), (Some(Blocked::Topic), None));
        assert_eq!(check("personne", named), None, "le nom d'un repère n'est pas un mot de la réponse");
        let halal = "Bonjour, c'est halal, débranchez votre écran puis rebranchez-le.";
        assert_eq!(check("écran", halal), Some(Blocked::Religious));
    }

    /// Le gras ne cache ni une heure ni un mot.
    #[test]
    fn ac_p6_t5_bold_hides_nothing() {
        assert_eq!(blocked(&format!("{GOOD} La mise à jour est à 17:**30**.")), Some(Blocked::Time));
        assert_eq!(blocked(&format!("{GOOD} C'est ha**ram**.")), Some(Blocked::Religious));
    }

    /// Une langue que la détection ne connaît pas, écrite en lettres latines ou citée par `>`, n'est pas du français.
    #[test]
    fn ac_p6_t5_long_text_in_an_unknown_language_blocked() {
        assert_eq!(
            blocked("Jambo, tafadhali zima skrini yako kisha subiri dakika moja halafu iwashe tena"),
            Some(Blocked::Language)
        );
        let quoted = "> Hello, please unplug your screen and wait for one minute, then plug it in again.";
        assert_eq!(blocked(quoted), Some(Blocked::Language));
    }

    #[test]
    fn ac_p6_t5_low_confidence_blocked() {
        for (confidence, expected) in [(0.0, false), (0.59, false), (0.6, true), (1.0, true)] {
            let result = check(&with(reply(GOOD), "confidence", json!(confidence)));
            assert_eq!(result.is_ok(), expected, "{confidence}");
            assert!(expected || result == Err(Blocked::LowConfidence));
        }
    }

    /// Une question au contact passe les mêmes gardes, sans citation ; un passage de main ne montre aucun texte.
    #[test]
    fn ac_p6_t5_clarification_and_handoff() {
        let clarify = |text: &str| {
            let value = with(reply(""), "decision", json!("ask_clarification"));
            check(&with(with(value, "clarifying_question", json!(text)), "citations", json!([])))
        };
        let Ok(Outcome::Clarify(draft)) = clarify("Quel modèle d'écran avez-vous ?") else { panic!("refusé") };
        assert_eq!((draft.text(), draft.sources().len()), ("Quel modèle d'écran avez-vous ?", 0));
        assert_eq!(clarify("Est-ce à 17:30 ?"), Err(Blocked::Time));
        assert_eq!(clarify(""), Err(Blocked::Contract));
        // Trop court pour que la langue se détecte : la langue déclarée suffit.
        assert!(clarify("Quelle version utilisez-vous ?").is_ok());
        let both = with(
            with(reply(GOOD), "decision", json!("ask_clarification")),
            "clarifying_question",
            json!("Quel écran ?"),
        );
        assert_eq!(check(&both), Err(Blocked::Contract));
        for (name, reason) in [
            ("not_covered", HandoffReason::NotCovered),
            ("sensitive", HandoffReason::Sensitive),
            ("religious", HandoffReason::Religious),
            ("frustration", HandoffReason::Frustration),
            ("unclear", HandoffReason::Unclear),
        ] {
            let value = with(with(reply(GOOD), "decision", json!("handoff")), "handoff_reason", json!(name));
            assert_eq!(check(&with(value, "confidence", json!(0.0))), Ok(Outcome::Handoff(reason)));
        }
    }

    proptest! {
        /// Une citation qui n'est pas dans la source ne passe jamais ; une vraie, prise n'importe où, passe toujours.
        #[test]
        fn prop_verify_rejects_fake_quotes(start in 0_usize..150, len in 14_usize..40, inserted in "[a-z]{1,8}", at in 1_usize..12) {
            let quote: String = SOURCE.chars().skip(start).take(len).collect();
            prop_assume!(quote.trim().chars().count() >= 12);
            let cite = |quote: &str| check(&with(reply(GOOD), "citations", json!([{ "source_id": ID, "quote": quote }])));
            prop_assert!(cite(&quote).is_ok(), "{}", quote);
            let cut = quote.char_indices().nth(at).map_or(0, |(byte, _)| byte);
            let fake = format!("{}{inserted}§{}", &quote[..cut], &quote[cut..]);
            prop_assert_eq!(cite(&fake), Err(Blocked::FakeQuote));
        }

        /// Aucune réponse du modèle ne fait paniquer.
        #[test]
        fn prop_verify_total(text in "\\PC{0,120}") {
            let _ = (verify_in("fr", &text), check(&reply(&text)));
        }
    }
}
