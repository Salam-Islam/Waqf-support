//! Masque des personnes (P6-T9b, ADR 0025 §3) : genre écrit, même repère dans une conversation, retour des valeurs.
//! Noms fictifs.

use ai::llm::LlmError;
use ai::personal::Known;
use ai::profile::Profile;
use ai::redact::{UnknownTag, redact, redact_all};
use domain::limits::{AI_REDACT_LEARNED_MAX, AI_REDACT_MAX_CHARS, AI_REDACT_MESSAGES_MAX};

type R = Result<(), LlmError>;

fn check(known: &[Known<'_>], cases: &[(&str, &str)]) -> R {
    for (input, expected) in cases {
        let masked = redact(&Profile::local(), input, known)?;
        assert_eq!(masked.text(), *expected, "{input}");
        assert_eq!(masked.restore(masked.text()).as_deref(), Ok(*input));
    }
    Ok(())
}

#[test]
fn ac_p6_t9_gender_only_when_written() -> R {
    let known = [Known::Name("Yasmine Haddad"), Known::Name("فاطمة")];
    let cases = [
        // Jamais d'après le prénom.
        ("Yasmine Haddad", "[PERSONNE_1]"),
        ("Je m'appelle Fatima", "Je m'appelle [PERSONNE_1]"),
        ("Mme Yasmine Haddad", "Mme [FEMME_1]"),
        ("mme yasmine haddad", "mme [FEMME_1]"),
        ("M. Haddad", "M. [HOMME_1]"),
        ("l'écran, m. haddad", "l'écran, m. [PERSONNE_1]"),
        ("ma sœur Yasmine", "ma sœur [FEMME_1]"),
        ("ma soeur, Yasmine", "ma soeur, [PERSONNE_1]"),
        ("Mme\n\nYasmine", "Mme\n\n[PERSONNE_1]"),
        ("Mme et Yasmine", "Mme et [PERSONNE_1]"),
        ("السيدة فاطمة", "السيدة [FEMME_1]"),
        ("أختي فاطمة", "أختي [FEMME_1]"),
        ("فاطمة", "[PERSONNE_1]"),
        // Indices contraires : personne.
        ("M. ou Mme Haddad", "M. ou Mme [PERSONNE_1]"),
        ("Mr and Mrs Haddad", "Mr and Mrs [PERSONNE_1]"),
        ("M./Mme Haddad", "M./Mme [PERSONNE_1]"),
        ("السيد والسيدة فاطمة", "السيد والسيدة [PERSONNE_1]"),
        ("Mme Haddad, M. Haddad, Mme Haddad", "Mme [PERSONNE_1], M. [PERSONNE_1], Mme [PERSONNE_1]"),
        // Deux indices du même genre, ou un mot entre les deux, ne se contredisent pas.
        ("Madame, ma sœur Yasmine", "Madame, ma sœur [FEMME_1]"),
        ("Mme, Mlle Haddad", "Mme, Mlle [FEMME_1]"),
        ("Monsieur, avec Mme Haddad", "Monsieur, avec Mme [FEMME_1]"),
        ("Monsieur      Mme Haddad", "Monsieur      Mme [FEMME_1]"),
    ];
    check(&known, &cases)
}

#[test]
fn ac_p6_t9_title_announces_a_name() -> R {
    let cases = [
        ("Mme Benali a appelé", "Mme [FEMME_1] a appelé"),
        ("Madame El Amrani, bonjour", "Madame [FEMME_1], bonjour"),
        ("MME BENALI", "MME [FEMME_1]"),
        ("mme benali et mr karim", "mme [FEMME_1] et mr [HOMME_2]"),
        ("Mlle Lina Ben Salah vient", "Mlle [FEMME_1] vient"),
        ("Mme J. Benali", "Mme [FEMME_1]"),
        ("M. Jean-Pierre Fictif", "M. [HOMME_1]"),
        ("M Karim", "M [HOMME_1]"),
        ("M.\nKarim", "M.\n[HOMME_1]"),
        ("Monsieur Karim Exemple", "Monsieur [HOMME_1]"),
        ("mon frère Ali Exemple dit", "mon frère [HOMME_1] dit"),
        ("Salam frère Karim", "Salam frère [HOMME_1]"),
        ("my sister Sara and brother Omar", "my sister [FEMME_1] and brother [HOMME_2]"),
        ("Mrs. Smith, Ms Jones, Mr. Brown", "Mrs. [FEMME_1], Ms [FEMME_2], Mr. [HOMME_3]"),
        ("Miss Jones", "Miss [FEMME_1]"),
        ("السيد أحمد العلوي قال", "السيد [HOMME_1] قال"),
        ("السيدة فاطمة بنت", "السيدة [FEMME_1] بنت"),
        ("مع الأخت مريم", "مع الأخت [FEMME_1]"),
        ("والأخ عمر بن علي", "والأخ [HOMME_1]"),
        ("للسيد عمر", "للسيد [HOMME_1]"),
        ("Je m'appelle Mme Benali", "Je m'appelle Mme [FEMME_1]"),
        ("Mme فاطمة", "Mme [FEMME_1]"),
        // Pas un nom : ni phrase ordinaire, ni salutation, ni fonction.
        ("ma sœur a un problème", "ma sœur a un problème"),
        ("MA SŒUR A UN PROBLEME", "MA SŒUR A UN PROBLEME"),
        ("MS Word", "MS Word"),
        ("I miss Ramadan", "I miss Ramadan"),
        ("salam frère, Mon écran", "salam frère, Mon écran"),
        ("Merci frère Mon écran est noir", "Merci frère Mon écran est noir"),
        ("sister I have a problem", "sister I have a problem"),
        ("Madame, Monsieur, Bonjour", "Madame, Monsieur, Bonjour"),
        ("Madame Monsieur", "Madame Monsieur"),
        ("Monsieur le président, Madame La Directrice", "Monsieur le président, Madame La Directrice"),
        ("bonjour mr svp", "bonjour mr svp"),
        ("Madame je vous écris", "Madame je vous écris"),
        ("Madame\nBonjour Karim", "Madame\nBonjour Karim"),
        ("Madame\nKarim", "Madame\nKarim"),
        ("avec ma sœur. Ensuite", "avec ma sœur. Ensuite"),
        ("Merci frère Bonjour. Mon écran", "Merci frère Bonjour. Mon écran"),
        ("bonjour mr ok", "bonjour mr ok"),
        ("bonjour mme 12", "bonjour mme 12"),
        ("mr x", "mr x"),
        ("الأخ الكريم", "الأخ الكريم"),
        ("أختي عندها مشكلة", "أختي عندها مشكلة"),
        ("il m a dit Karim", "il m a dit Karim"),
        ("Monsieur Imam", "Monsieur Imam"),
        ("Mme", "Mme"),
        // Limite écrite dans AI §5 : une fin de phrase en « M. » passe pour une civilité (trop masqué, jamais trop peu).
        ("taille M. Ensuite", "taille M. [HOMME_1]"),
    ];
    check(&[], &cases)
}

#[test]
fn ac_p6_t9_same_person_same_tag() -> R {
    // Le genre trouvé dans le dernier message vaut pour les premiers ; tout message rend les valeurs de tous.
    let texts =
        ["Benali vous écrit, a@example.org", "Karim et Benali, b@example.org", "Mme Benali et M. Karim, a@example.org"];
    let masked = redact_all(&Profile::local(), &texts, &[])?;
    let shown: Vec<&str> = masked.iter().map(|m| m.text()).collect();
    assert_eq!(
        shown,
        [
            "[FEMME_1] vous écrit, [EMAIL_1]",
            "[HOMME_2] et [FEMME_1], [EMAIL_2]",
            "Mme [FEMME_1] et M. [HOMME_2], [EMAIL_1]",
        ]
    );
    for one in &masked {
        assert_eq!(one.restore("[HOMME_2] [EMAIL_2]").as_deref(), Ok("Karim b@example.org"));
        for (tagged, text) in masked.iter().zip(texts) {
            assert_eq!(one.restore(tagged.text()).as_deref(), Ok(text));
        }
    }
    // Un même numéro ne sert qu'à une personne : un genre changé par le modèle ne donne jamais le nom d'une autre.
    assert_eq!(masked.first().map(|m| m.restore("[HOMME_1]")), Some(Err(UnknownTag)));

    // Chaque forme écrite a son repère (le retour exact prime) ; la casse ne change pas le genre.
    let known = [Known::Name("Yasmine Haddad")];
    let cases = [
        ("Mme Yasmine Haddad, Yasmine puis Haddad", "Mme [FEMME_1], [PERSONNE_2] puis [PERSONNE_3]"),
        ("Mme Haddad puis HADDAD et haddad", "Mme [FEMME_1] puis [FEMME_2] et [FEMME_3]"),
        ("Mme Haddad-Exemple", "Mme [FEMME_1]"),
    ];
    check(&known, &cases)?;
    // Un nom appris se retrouve ailleurs, entier ou par mot, mais pas le mot ordinaire en minuscules.
    let cases = [
        ("M. Petit : un petit écran, Petit", "M. [HOMME_1] : un petit écran, [HOMME_1]"),
        ("Je m'appelle Lina Exemple. Lina", "Je m'appelle [PERSONNE_1]. [PERSONNE_2]"),
        ("Je m'appelle Lina Exemple. Merci, Lina Exemple", "Je m'appelle [PERSONNE_1]. Merci, [PERSONNE_1]"),
        ("السيد أحمد العلوي ثم أحمد", "السيد [HOMME_1] ثم [PERSONNE_2]"),
        ("السيد أحمد المصري في المصري", "السيد [HOMME_1] في المصري"),
        ("je m'appelle pas, pas du tout", "je m'appelle [PERSONNE_1], pas du tout"),
        ("السيد عبد الله ثم عبد", "السيد [HOMME_1] ثم عبد"),
    ];
    check(&[], &cases)
}

#[test]
fn ac_p6_t9_unknown_tag_blocks_the_draft() -> R {
    let masked = redact(&Profile::local(), "Mme Benali, a@example.org, mdp : Soleil42", &[])?;
    assert_eq!(masked.text(), "Mme [FEMME_1], [EMAIL_1], mdp : [SECRET_1]");
    assert_eq!(
        masked.restore("Bonjour Mme [FEMME_1], **[EMAIL_1]** ([note], femme 1, WS-1000).").as_deref(),
        Ok("Bonjour Mme Benali, **a@example.org** ([note], femme 1, WS-1000).")
    );
    for draft in [
        // Inventé.
        "[FEMME_2]",
        "[HOMME_1]",
        "[PERSONNE_1]",
        "[SECRET_2]",
        "[NOM_1]",
        "[FEMME]",
        "[Nom]",
        "[FEMME_]",
        "[TEL_1]",
        "[PRENOM_1]",
        "[امرأة_1]",
        "[FEMME_01]",
        "[FEMME_11]",
        // Mal recopié.
        "[femme_1]",
        "[Femme_1]",
        "[ FEMME_1 ]",
        "[FEMME_1 ]",
        "[FEMME 1]",
        "[FEMME-1]",
        "[FEMME1]",
        "[FEMME\\_1]",
        "[FEMME_١]",
        "［FEMME_1］",
        "[FEMME_1",
        "FEMME_1]",
        "FEMME_1",
        "(EMAIL_1)",
        "femme_1",
        "x [EMAIL_1",
        "_SECRET_1_",
        "\\[EMAIL_1\\]",
        "[FEMME_\u{200B}1]",
        "[EMAIL_1] [EMAIL_1 et suite",
    ] {
        assert_eq!(masked.restore(draft), Err(UnknownTag), "{draft}");
    }
    let error = format!("{UnknownTag} {UnknownTag:?}");
    assert!(!error.contains("Benali") && !error.contains("FEMME"), "{error}");
    // Sans repère, rien à dire ; un mot qui finit comme un repère n'en est pas un.
    for plain in ["", "Bonjour", "un [mot] entre crochets, GOTEL_1, [12_1]", "TEL_", "TEL 06", "[TEL_"] {
        assert_eq!(masked.restore(plain).as_deref(), Ok(plain));
    }
    Ok(())
}

#[test]
fn ac_p6_t9_secret_never_restored() -> R {
    let masked = redact(&Profile::local(), "mdp : Soleil42, code pin 4821", &[])?;
    assert_eq!(masked.restore(masked.text()).as_deref(), Ok("mdp : [SECRET_1], code pin [SECRET_2]"));
    assert!(!format!("{masked:?}").contains("Soleil42"));
    Ok(())
}

/// Un repère tapé par le contact, exact ou abîmé, est masqué : le modèle ne le voit pas, et rien ne sort à sa place.
#[test]
fn ac_p6_t9_typed_tag_never_reveals_a_value() -> R {
    let cases = [
        ("[EMAIL_1] a@example.org", "[TXT_1] [EMAIL_1]"),
        ("[email_1], EMAIL_1, [ EMAIL 1 ] a@example.org", "[TXT_1], [TXT_2], [TXT_3] [EMAIL_1]"),
        ("mon [écran_2] et [SECRET_1]", "mon [TXT_1] et [TXT_2]"),
        ("0612345678TEL_1", "[TEL_1][TXT_1]"),
        ("TEL_0612 345678", "TEL_[TEL_1]"),
        ("[TXT_1] [TXT_1]", "[TXT_1] [TXT_1]"),
        ("tel_\0 1", "[TXT_1]"),
    ];
    check(&[], &cases)
}

#[test]
fn ac_p6_t9_conversation_is_bounded() -> R {
    let (whole, half) = ("a".repeat(AI_REDACT_MAX_CHARS), "a".repeat(AI_REDACT_MAX_CHARS / 2));
    assert_eq!(redact_all(&Profile::local(), &[&half, &half], &[])?.len(), 2);
    assert_eq!(redact_all(&Profile::local(), &[&whole, "a"], &[]), Err(LlmError::RequestTooLarge));
    assert_eq!(redact_all(&Profile::local(), &[""; AI_REDACT_MESSAGES_MAX], &[])?.len(), AI_REDACT_MESSAGES_MAX);
    assert_eq!(redact_all(&Profile::local(), &[""; AI_REDACT_MESSAGES_MAX + 1], &[]), Err(LlmError::RequestTooLarge));
    assert_eq!(redact_all(&Profile::local(), &[], &[])?, []);

    // Noms appris : les premiers seulement ; les suivants restent masqués là où ils sont annoncés.
    let name = |n: usize| {
        let letter = |n: usize| char::from(b'a' + u8::try_from(n % 26).unwrap_or(0));
        format!("X{}{}{}", letter(n / 26), letter(n), letter(n / 7))
    };
    let mut text: String = (0..=AI_REDACT_LEARNED_MAX).map(|n| format!("Mme {}, ", name(n))).collect();
    text.push_str(&format!("{} {}", name(AI_REDACT_LEARNED_MAX - 1), name(AI_REDACT_LEARNED_MAX)));
    let masked = redact(&Profile::local(), &text, &[])?;
    let end = format!(
        "[FEMME_{}], [FEMME_{AI_REDACT_LEARNED_MAX}] {}",
        AI_REDACT_LEARNED_MAX + 1,
        name(AI_REDACT_LEARNED_MAX)
    );
    assert!(masked.text().ends_with(&end), "{}", masked.text());

    // Pires cas linéaires : borne de temps large, pour un build de debug.
    let start = std::time::Instant::now();
    for piece in ["Mme Ab ", "[ ", "TEL_", "[TEL ", "Mme "] {
        redact(&Profile::local(), &piece.repeat(AI_REDACT_MAX_CHARS / piece.len()), &[])?;
    }
    let many: String = (0..800).map(|n| format!("Mme {} ", name(n))).collect();
    let masked = redact(&Profile::local(), &many, &[])?;
    let draft = "[ TEL ".repeat(40_000);
    assert_eq!(masked.restore(&draft).as_deref(), Ok(draft.as_str()));
    assert!(start.elapsed() < std::time::Duration::from_secs(3), "{:?}", start.elapsed());
    Ok(())
}
