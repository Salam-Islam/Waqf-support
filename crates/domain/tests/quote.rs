//! P1-T6a : extraction du texte nouveau (EMAIL §5), sur le corpus synthétique `fixtures/mail/quotes/`.

use std::error::Error;
use std::path::Path;

use domain::quote::{NewText, name_images, new_text, shown_text, without_image_marks};
use proptest::prelude::*;

type R<T> = Result<T, Box<dyn Error>>;

/// Texte affiché par défaut : la partie nouvelle si elle existe, sinon le corps complet.
fn shown(body: &str) -> String {
    match new_text(body) {
        NewText::Trimmed(text) => text,
        NewText::Whole => body.trim_end().to_owned(),
    }
}

#[test]
fn ac_p1_t6_new_text_cuts_known_separators() -> R<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail/quotes");
    let mut names: Vec<_> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok()?.strip_suffix(".in.txt").map(str::to_owned))
        .collect();
    names.sort();
    assert!(names.len() >= 28, "corpus complet");
    for name in names {
        let body = std::fs::read_to_string(dir.join(format!("{name}.in.txt")))?;
        let expected = std::fs::read_to_string(dir.join(format!("{name}.out.txt")))?;
        assert_eq!(shown(&body), expected.trim_end(), "{name}");
    }
    Ok(())
}

#[test]
fn ac_p1_t6_new_text_never_empty() {
    for body in
        ["", " ", "x", "On Mon, Dec 4, 2026 at 10:12 AM X <x@example.org> wrote:\n> a", "-- \nNadia", "> a\n> b"]
    {
        assert_eq!(new_text(body), NewText::Whole, "{body:?}");
    }
    // Limite exacte : un seul caractère visible ne fait pas un message, deux suffisent.
    assert_eq!(new_text("x\n> a"), NewText::Whole);
    assert_eq!(new_text("ok\n> a"), NewText::Trimmed("ok".to_owned()));
}

/// Lignes d'un email : texte, citations, signatures et en-têtes de citation, dans un ordre quelconque.
fn quote_lines() -> impl Strategy<Value = Vec<String>> {
    proptest::collection::vec(
        prop_oneof![
            "[a-zé ]{0,12}".prop_map(String::from),
            Just("> cité".to_owned()),
            Just("-- ".to_owned()),
            Just("Sent from my phone".to_owned()),
            Just("Le 4 déc. 2026, X <x@example.org> a écrit :".to_owned()),
            Just("On Mon, Dec 4, 2026 X <x@example.org>".to_owned()),
            Just("wrote:".to_owned()),
            Just("Le mer. 16 déc. 2026, Yasmine — Service <".to_owned()),
            Just("x@example.org> a écrit :".to_owned()),
            Just("-----Original Message-----".to_owned()),
            Just("From: X".to_owned()),
            Just("Sent: 4 Dec 2026".to_owned()),
        ],
        0..12,
    )
}

/// Lignes de la personne, citées ou signées, sans aucun en-tête de citation.
fn own_lines() -> impl Strategy<Value = Vec<String>> {
    let line = prop_oneof![
        "[a-zé ]{0,12}".prop_map(String::from),
        Just("> cité".to_owned()),
        Just("-- ".to_owned()),
        Just("Sent from my phone".to_owned()),
    ];
    proptest::collection::vec(line, 0..12)
}

proptest! {
    /// Le texte nouveau est toujours un début du corps (on ne retire qu'une fin), d'au moins 2 caractères visibles,
    /// et différent du corps complet.
    #[test]
    fn prop_new_text_is_nonempty_prefix(lines in quote_lines()) {
        let body = lines.join("\n");
        if let NewText::Trimmed(text) = new_text(&body) {
            prop_assert!(body.starts_with(&text));
            prop_assert!(text.trim().chars().count() >= 2);
            prop_assert_ne!(text.as_str(), body.trim_end());
        }
    }

    /// Un texte écrit sous une citation marquée `>` se voit, avec tout ce qui est au-dessus, quel que soit l'en-tête de
    /// la citation et quelles que soient les lignes citées qui suivent. Un en-tête sans marque au-dessus n'y est pas : il
    /// ouvre une citation que rien ne ferme (`ac_p1_t6_unmarked_quote_cuts_whatever_it_contains`).
    #[test]
    fn prop_new_text_shows_reply_below_quote(before in own_lines(), header in 0_usize..5, after in 0_usize..3) {
        let header = [
            "",
            "Le 4 déc. 2026, X <x@example.org> a écrit :\n",
            "On Mon, Dec 4, 2026 X <x@example.org>\nwrote:\n\n",
            "-----Original Message-----\n",
            "From: X\nSent: 4 Dec 2026\nSubject: Salam\n\n",
        ][header];
        let body = format!("{}\n{header}> cité\nUn écran de 32 pouces.\n{}", before.join("\n"), "> fin\n".repeat(after));
        let expected = body.replace("> fin\n", "");
        prop_assert_eq!(shown(&body), expected.trim_end(), "{}", body);
    }
}

/// Retest du 16 déc. : Gmail coupe aussi l'en-tête de citation juste avant l'adresse, quand le nom de l'expéditeur est
/// long (« Le …, Nom — Service < » puis « adresse> a écrit : ») ; la ligne restait dans le message affiché.
#[test]
fn ac_p1_t20_gmail_header_wrapped_before_address() {
    for body in [
        "Bien reçu\n\nLe mer. 16 déc. 2026, 13:25, Yasmine — Service d'aide <\nsupport@example.org> a écrit :\n\n> Salam\n",
        "Thanks\n\nOn Wed, Dec 16, 2026 at 1:25 PM Yasmine — Help desk <\nsupport@example.org> wrote:\n\n> Salam\n",
    ] {
        assert_eq!(shown(body), body.split("\n\n").next().unwrap_or_default(), "{body}");
    }
    // Espagnol et arabe, même coupure.
    for (body, kept) in [
        (
            "Gracias\n\nEl mié, 16 dic 2026 a las 13:25, Yasmine — Ayuda <\nsupport@example.org> escribió:\n> Salam",
            "Gracias",
        ),
        ("شكرا\n\nفي الأربعاء 16 ديسمبر 2026 13:25، ياسمين — الدعم <\nsupport@example.org> كتب:\n> سلام", "شكرا"),
    ] {
        assert_eq!(shown(body), kept, "{body}");
    }
    // Une phrase sur deux lignes, sans adresse, n'est pas un en-tête de citation.
    let sentence = "Le 3 mars, l'imam de la mosquée\na écrit :\nmerci pour les horaires";
    assert_eq!(new_text(sentence), NewText::Whole);
    // Relecture : la dernière ligne de l'expéditeur, suivie directement d'un en-tête sur une ligne, reste à lui.
    let fr = "Merci.\nLe Fajr du 12 est faux.\nLe mer. 16 déc. 2026 à 13:25, X <x@example.org> a écrit :\n> Salam";
    assert_eq!(shown(fr), "Merci.\nLe Fajr du 12 est faux.");
    let en =
        "Thanks.\nOn Friday the 12th it was wrong.\nOn Wed, Dec 16, 2026 at 1:25 PM X <x@example.org> wrote:\n> Salam";
    assert_eq!(shown(en), "Thanks.\nOn Friday the 12th it was wrong.");
    // Une vraie phrase dont la 2e ligne commence par une adresse n'est pas coupée.
    let quoted =
        "Bonjour,\nLe 3 mars, le trésorier\ntresorier@example.org a écrit :\n« merci »\nPouvez-vous corriger ?";
    assert_eq!(new_text(quoted), NewText::Whole);
    // Coupure sur « < » mais aucune adresse sur les deux lignes : pas un en-tête.
    assert_eq!(new_text("Merci\nLe 3 mars, l'imam <\na écrit :\nla suite"), NewText::Whole);
}

/// Audit du 22 déc. 2026 (domaine texte, T2) : la réponse écrite sous la citation, ou entre ses lignes, n'est jamais
/// rangée avec « Signature et message cité ».
#[test]
fn ac_p1_t6_reply_below_quote_is_shown() {
    let header = "Le 3 déc. 2026 à 10:00, Support <s@example.org> a écrit :";
    // Ni une signature au-dessus de la citation, ni une citation au bout, ni une signature mobile ne la cachent.
    for (body, kept) in [
        (format!("Bonjour,\n-- \nNadia\n{header}\n> Quel modèle ?\nUn 32 pouces."), None),
        (format!("Ok\n{header}\n> a\nUn 32 pouces.\n> b\n"), Some(format!("Ok\n{header}\n> a\nUn 32 pouces."))),
        (
            format!("Ok\n{header}\n> a\nUn 32 pouces.\n\nEnvoyé de mon iPhone"),
            Some(format!("Ok\n{header}\n> a\nUn 32 pouces.")),
        ),
        // Outlook et « message d'origine » : une réponse sous des lignes `>` se voit aussi.
        ("Ok\n-----Original Message-----\n> a\nUn 32 pouces.".to_owned(), None),
        // Une seconde citation, après la réponse, se retire.
        (format!("{header}\n> a\nUn 32 pouces.\n{header}\n> b"), Some(format!("{header}\n> a\nUn 32 pouces."))),
    ] {
        assert_eq!(new_text(&body), kept.map_or(NewText::Whole, NewText::Trimmed), "{body}");
    }
    // Seule une signature suit la citation : elle reste retirée avec elle.
    for signature in ["-- \nNadia", "Envoyé de mon iPhone", "Von meinem iPhone gesendet"] {
        assert_eq!(shown(&format!("Bien reçu\n{header}\n> a\n\n{signature}")), "Bien reçu", "{signature}");
    }
}

/// Un en-tête suivi d'un texte sans `>` n'est une citation que s'il porte une adresse entre chevrons, comme l'écrivent
/// les messageries qui ne marquent pas les lignes citées ; sinon, c'est une phrase de la personne.
#[test]
fn ac_p1_t6_header_without_marks_needs_an_address() {
    let cut = "Ok merci\nOn Mon, Dec 4, 2026 at 10:12 AM, Support <s@example.org> wrote:\n\nHello";
    assert_eq!(shown(cut), "Ok merci");
    for sentence in [
        "Bonjour,\nLe 12, l'imam nous a écrit :\n\nle Fajr est faux.",
        "Bonjour,\nLe 12, l'imam nous a écrit :",
        "Bonjour,\nLe 12, tresorier@example.org a écrit :\nle Fajr est faux.",
        "Bonjour,\nLe 12, tresorier@example.org\na écrit :\nle Fajr est faux.",
        "Bonjour,\nLe 12 (vu < 5 fois), x@example.org a écrit :\nle Fajr est faux.",
    ] {
        assert_eq!(new_text(sentence), NewText::Whole, "{sentence}");
    }
    // Deux lignes ne font un en-tête que si elles en ont la forme et portent une adresse, même suivies de lignes citées.
    for own in ["Merci\nÉcrivez à x@example.org\nau plus vite", "Merci\nLe 3 mars, l'imam de la mosquée\na écrit :"]
    {
        assert_eq!(shown(&format!("{own}\n> Salam")), own, "{own}");
    }
    // Suivi de lignes citées, même après une ligne vide, le même en-tête sans adresse coupe.
    assert_eq!(shown("Ok merci\nLe 12/12/26, Support a écrit :\n\n> Salam"), "Ok merci");
}

/// Une ligne démesurée n'est pas analysée ; la borne est exacte (300 caractères de 4 octets au plus).
#[test]
fn ac_p1_t6_header_line_length_is_bounded() {
    let max = domain::limits::QUOTE_HEADER_MAX_CHARS * 4;
    let body = |size: usize| {
        let header = "On Mon, Dec 4, 2026 at 10:12 AM, Support <s@example.org> wrote:";
        format!("Ok merci\n{header:<size$}\n\nHello")
    };
    assert_eq!(shown(&body(max)), "Ok merci");
    assert_eq!(new_text(&body(max + 1)), NewText::Whole);
}

/// Relecture du 23 déc. 2026 : une citation sans marque (Outlook, Yahoo) contient souvent elle-même des lignes `>` puis
/// du texte, comme le pied de nos propres réponses ; elle se retire en entier.
#[test]
fn ac_p1_t6_unmarked_quote_cuts_whatever_it_contains() {
    let ours = "Bonjour, c'est corrigé.\nCordialement,\nAïcha\nVotre message :\n> L'écran est noir\n\
                Pour nous répondre, répondez simplement à cet email. Référence de votre demande : WS-1000.\n";
    for header in [
        "De : Aïcha <support@example.org>\nEnvoyé : lundi 4 décembre 2026 10:12\nÀ : Nadia\nObjet : Re: Écran\n\n",
        "De: Aïcha <support@example.org>\nEnviado el: lunes, 4 de diciembre de 2026 10:12\nPara: Nadia\nAsunto: Re\n\n",
        "من: Aïcha <support@example.org>\nتم الإرسال: الاثنين، 4 ديسمبر 2026\nإلى: Nadia\nالموضوع: Re\n\n",
        "-----Message d'origine-----\nDe : Aïcha\nEnvoyé : lundi 4 décembre 2026 10:12\n\n",
        "-----Original Message-----\n",
        "On Mon, Dec 4, 2026 at 10:12 AM, Support <s@example.org> wrote:\n\n",
        "Le lundi 4 décembre 2026 à 10:12, Support <s@example.org>\na écrit :\n\n",
    ] {
        assert_eq!(shown(&format!("Merci, c'est réglé.\n\n{header}{ours}")), "Merci, c'est réglé.", "{header}");
        // Une réponse sous une première citation marquée reste montrée ; la citation sans marque qui suit se retire.
        let below = "Le 3 déc. 2026, X <x@example.org> a écrit :\n> Quel modèle ?\nUn 32 pouces.";
        assert_eq!(shown(&format!("{below}\n{header}{ours}")), below, "{header}");
    }
    // Le bloc d'Outlook suivi de lignes `>` est une citation marquée : la réponse dessous se voit.
    let marked = "Ok\nDe : X\nEnvoyé : 4 déc. 2026\nObjet : Écran\n\n> Quel modèle ?\nUn 32 pouces.";
    assert_eq!(new_text(marked), NewText::Whole);
}

/// Limite exacte d'une signature sous `-- ` : 10 lignes se retirent, 11 sont un texte de la personne.
#[test]
fn ac_p1_t6_dash_signature_line_limit() {
    let signed = |lines: usize| format!("Merci\n-- \n{}", vec!["Nadia"; lines].join("\n"));
    assert_eq!(shown(&signed(domain::limits::SIGNATURE_MAX_LINES)), "Merci");
    assert_eq!(new_text(&signed(domain::limits::SIGNATURE_MAX_LINES + 1)), NewText::Whole);
}

/// Une marque de direction devant le `>` (messageries en arabe) n'empêche pas de reconnaître la ligne citée.
#[test]
fn ac_p1_t6_direction_mark_before_quote_mark() {
    assert_eq!(shown("شكرا\n\u{200F}> سلام\n\u{202B} > سلام"), "شكرا");
}

/// Une phrase de la personne qui commence comme une signature mobile n'en est pas une : la ligne ne doit nommer que
/// l'appareil.
#[test]
fn ac_p1_t6_mobile_signature_names_only_a_device() {
    for signature in [
        "Envoyé de mon iPhone",
        "Envoyé depuis mon téléphone Android.",
        "Envoyé de mon Galaxy S23 Ultra",
        "Sent from my iPad",
        "Sent from my Samsung Galaxy smartphone.",
        "Enviado desde mi iPhone",
        "Von meinem iPhone gesendet",
        "Gesendet von meinem Samsung Galaxy Smartphone",
        "أرسلت من هاتفي",
        "أرسلت من iPhone الخاص بي",
    ] {
        assert_eq!(shown(&format!("Merci\n\n{signature}")), "Merci", "{signature}");
    }
    for sentence in [
        "Sent from my office account yesterday, no answer yet.",
        "Sent from my iPhone yesterday, no answer yet.",
        "Envoyé de mon côté hier, sans réponse.",
        "Envoyé de mon iPhone hier",
        "Von meinem Handy",
        "Envoyé de mon téléphone 0600000000",
        "Envoyé de mon 2",
        "Envoyé de mon",
        "Enviado desde mi cuenta ayer.",
        "Von meinem Konto gesendet",
        "Gesendet von meinem Konto, bitte antworten",
        "أرسلت من بريدي رسالة أمس ولم يصلني رد",
    ] {
        assert_eq!(new_text(&format!("Bonjour,\n{sentence}")), NewText::Whole, "{sentence}");
    }
}

/// P1-T23 : un email reçu avant une correction des règles profite d'elles à l'affichage ; le texte gardé ne s'allonge jamais.
#[test]
fn ac_p1_t23_old_email_loses_its_quote_header() {
    let header = "Le mer. 16 déc. 2026, 13:25, Aïcha — Aide <\nsupport@example.org> a écrit :";
    let body = format!("Bien reçu\n\n{header}\n\n> Salam");
    assert_eq!(shown_text(&body, &format!("Bien reçu\n\n{header}")), "Bien reçu");
    assert_eq!(shown_text(&body, "Bien reçu"), "Bien reçu");
    // Un texte gardé plus court, ou qui n'ouvre pas le corps, reste tel quel.
    assert_eq!(shown_text(&body, "Bien"), "Bien");
    assert_eq!(shown_text("> Question ?\nOui.", "Oui."), "Oui.");
}

/// P1-T23 : une marque « [image: nom] » par fichier montré ; une image sans fichier garde la sienne.
#[test]
fn ac_p1_t23_image_mark_goes_when_its_file_is_shown() {
    let text = "Voici [image: a.png]\n[image: a.png]\n[image: b.png]";
    let marks = |files: &[&'static str]| without_image_marks(text, files.iter().copied());
    assert_eq!(marks(&[]), text);
    assert_eq!(marks(&["a.png"]), "Voici \n[image: a.png]\n[image: b.png]");
    assert_eq!(marks(&["b.png", "a.png", "a.png", "c.png"]), "Voici \n\n");
}

/// P1-T23b : dans un aperçu, une image est nommée sans sa marque, même coupée ; un autre crochet reste.
#[test]
fn ac_p1_t23_preview_names_images() {
    for (text, expected) in [
        ("Voici [image: a.png] et [image: b.jpg].", "Voici a.png et b.jpg."),
        ("[image: photo", "photo"),
        ("Page [1] sans image", "Page [1] sans image"),
        ("[image: a.png] voir [2]", "a.png voir [2]"),
        ("", ""),
    ] {
        assert_eq!(name_images(text), expected);
    }
}
