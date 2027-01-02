//! P1-T21d2 : interpréteur de la barre de parole, sans IA (CIBLE §9).

use domain::ConversationNumber;
use domain::inbox::InboxView;
use domain::limits::{PAROLE_MAX_CHARS, PAROLE_MAX_WORDS, PAROLE_NAME_MAX_WORDS};
use domain::parole::{Gesture, NotUnderstood, Order, Page, asks, fold, interpret, names_a_time, table_phrases};

fn go(view: InboxView) -> Order {
    Order::Go(view)
}

fn act(gesture: Gesture) -> Order {
    Order::Do(gesture)
}

#[test]
fn ac_p1_t21_parole_goes_to_views_in_three_languages() {
    assert_eq!(interpret("À moi"), Ok(go(InboxView::Mine)));
    assert_eq!(interpret("va à mes demandes"), Ok(go(InboxView::Mine)));
    assert_eq!(interpret("Libres"), Ok(go(InboxView::Unassigned)));
    assert_eq!(interpret("montre toutes"), Ok(go(InboxView::Open)));
    assert_eq!(interpret("en attente"), Ok(go(InboxView::Pending)));
    assert_eq!(interpret("en pause"), Ok(go(InboxView::Snoozed)));
    assert_eq!(interpret("résolues"), Ok(go(InboxView::Resolved)));
    assert_eq!(interpret("les spams"), Ok(go(InboxView::Spam)));
    assert_eq!(interpret("show unassigned"), Ok(go(InboxView::Unassigned)));
    assert_eq!(interpret("mine"), Ok(go(InboxView::Mine)));
    assert_eq!(interpret("pending"), Ok(go(InboxView::Pending)));
    assert_eq!(interpret("الكل"), Ok(go(InboxView::Open)));
    assert_eq!(interpret("متاحة"), Ok(go(InboxView::Unassigned)));
    assert_eq!(interpret("mes mentions"), Ok(go(InboxView::Mentions)));
    assert_eq!(interpret("الإشارات"), Ok(go(InboxView::Mentions)));
}

#[test]
fn ac_p1_t21_parole_names_each_gesture() {
    let cases = [
        ("répondre", Gesture::Reply),
        ("reply", Gesture::Reply),
        ("اكتب", Gesture::Reply),
        ("assigner", Gesture::Assign),
        ("assigner à moi", Gesture::AssignMe),
        ("je prends", Gesture::AssignMe),
        ("assign to me", Gesture::AssignMe),
        ("reporter", Gesture::Snooze),
        ("plus tard", Gesture::Snooze),
        ("أجِّل", Gesture::Snooze),
        ("Pause", Gesture::Snooze),
        ("réveiller", Gesture::Unsnooze),
        ("reprendre", Gesture::Unsnooze),
        ("resume", Gesture::Unsnooze),
        ("استئناف", Gesture::Unsnooze),
        ("Résoudre !", Gesture::Resolve),
        ("resolve", Gesture::Resolve),
        ("حل", Gesture::Resolve),
        ("rouvrir", Gesture::Reopen),
        ("أعد فتح", Gesture::Reopen),
        ("priorité", Gesture::Priority),
        ("C'est urgent", Gesture::Priority),
        ("langue", Gesture::Language),
        ("étiquette", Gesture::Tag),
        ("classer en spam", Gesture::Spam),
        ("مزعج", Gesture::Spam),
    ];
    for (text, gesture) in cases {
        assert_eq!(interpret(text), Ok(act(gesture)), "{text}");
    }
}

#[test]
fn ac_p1_t21_parole_gesture_ids_match_palette() {
    let ids = [
        (Gesture::Reply, "reply", false),
        (Gesture::Assign, "assign", false),
        (Gesture::AssignMe, "assign-me", true),
        (Gesture::Snooze, "snooze", true),
        (Gesture::Unsnooze, "unsnooze", true),
        (Gesture::Resolve, "resolve", true),
        (Gesture::Reopen, "reopen", true),
        (Gesture::Priority, "priority", false),
        (Gesture::Language, "language", false),
        (Gesture::Tag, "tag", false),
        (Gesture::Spam, "spam", true),
    ];
    for (gesture, id, changes) in ids {
        assert_eq!(gesture.palette_id(), id);
        assert_eq!(gesture.changes_request(), changes, "{id}");
    }
}

#[test]
fn ac_p1_t21_parole_never_triggers_send() {
    for text in [
        "envoyer",
        "expédie-la",
        "أرسلها",
        "envoie la réponse",
        "send it",
        "publish the bot",
        "mettre en ligne",
        "أرسل",
        "résoudre et envoyer",
    ] {
        assert_eq!(interpret(text), Ok(Order::Refused), "{text}");
    }
}

#[test]
fn ac_p1_t21_parole_prepares_response_by_title_words() {
    assert_eq!(interpret("Réponse type Colis perdu"), Ok(Order::Prepare("colis perdu".into())));
    assert_eq!(interpret("insérer remboursement"), Ok(Order::Prepare("remboursement".into())));
    assert_eq!(interpret("response refund"), Ok(Order::Prepare("refund".into())));
    assert_eq!(interpret("رد جاهز الطرد"), Ok(Order::Prepare("الطرد".into())));
    // Les mots que l'écran affiche en arabe se disent aussi.
    assert_eq!(interpret("رد نموذجي الطرد"), Ok(Order::Prepare("الطرد".into())));
    assert_eq!(interpret("إنهاء الطلب"), Ok(act(Gesture::Resolve)));
    // Le titre peut contenir un mot qui déclencherait : il reste un titre.
    assert_eq!(interpret("réponse type envoyer le formulaire"), Ok(Order::Prepare("envoyer formulaire".into())));
    // Sans titre, pas de réponse type ; et le mot n'ouvre une réponse qu'en tête de phrase.
    assert_eq!(interpret("insérer la réponse type colis"), Ok(Order::Prepare("colis".into())));
    assert_eq!(interpret("réponse type pour l'heure de la prière"), Ok(Order::Prepare("heure priere".into())));
    assert_eq!(interpret("insérer la réponse"), Err(NotUnderstood));
    assert_eq!(interpret("réponse type"), Err(NotUnderstood));
    assert_eq!(interpret("réponse"), Err(NotUnderstood));
    assert_eq!(interpret("résoudre réponse"), Ok(act(Gesture::Resolve)));
}

#[test]
fn ac_p1_t21_parole_doubt_does_nothing() {
    assert_eq!(interpret(""), Err(NotUnderstood));
    assert_eq!(interpret("  ,;  "), Err(NotUnderstood));
    assert_eq!(interpret("bonjour"), Err(NotUnderstood));
    assert_eq!(interpret("résoudre et reporter"), Err(NotUnderstood));
    assert_eq!(interpret("libres puis toutes"), Err(NotUnderstood));
    // La seconde « à moi » est hors de « assigner à moi » : deux ordres.
    assert_eq!(interpret("assigner à moi puis à moi"), Err(NotUnderstood));
    // Le même ordre dit deux fois reste un seul ordre.
    assert_eq!(interpret("résoudre, oui résoudre"), Ok(act(Gesture::Resolve)));
    // Un mot n'est reconnu qu'entier : « tagine » n'est pas « tag », « allo » n'est pas « all ».
    assert_eq!(interpret("tagine"), Err(NotUnderstood));
    assert_eq!(interpret("allo"), Err(NotUnderstood));
}

#[test]
fn ac_p1_t21_parole_negation_or_question_does_nothing() {
    for text in [
        "ce n'est pas un spam",
        "not spam",
        "ne pas résoudre",
        "don't resolve",
        "no snooze",
        "ليس مزعج",
        "لا حل",
        "est-ce résolu ?",
        "c'est tout",
    ] {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    // « non assignées » est une vue : sa négation fait partie de la phrase reconnue.
    assert_eq!(interpret("non assignées"), Ok(go(InboxView::Unassigned)));
}

#[test]
fn ac_p1_t21_parole_longest_phrase_wins() {
    // « assigner à moi » recouvre la vue « à moi » et le geste « assigner ».
    assert_eq!(interpret("assigner à moi"), Ok(act(Gesture::AssignMe)));
    // « les spams » est la vue, « spam » le geste ; « mettre en pause » est le geste, pas la vue « en pause ».
    assert_eq!(interpret("les spams"), Ok(go(InboxView::Spam)));
    assert_eq!(interpret("spam"), Ok(act(Gesture::Spam)));
    assert_eq!(interpret("mettre en pause"), Ok(act(Gesture::Snooze)));
    assert_eq!(interpret("mettre en attente"), Ok(act(Gesture::Snooze)));
    assert_eq!(interpret("en pause"), Ok(go(InboxView::Snoozed)));
}

#[test]
fn ac_p1_t21_parole_is_bounded() {
    let long = "a ".repeat(PAROLE_MAX_CHARS);
    assert_eq!(interpret(&format!("résoudre {long}")), Err(NotUnderstood));
    let exact = format!("résoudre{}", " ".repeat(PAROLE_MAX_CHARS - "résoudre".chars().count()));
    assert_eq!(interpret(&exact), Ok(act(Gesture::Resolve)));
    let many = format!("résoudre{}", " x".repeat(PAROLE_MAX_WORDS));
    assert_eq!(interpret(&many), Err(NotUnderstood));
    // « envoie » reste refusé dans une phrase trop longue : aucun modèle ne la lira.
    assert_eq!(interpret(&format!("envoie{}", " x".repeat(PAROLE_MAX_WORDS))), Ok(Order::Refused));
    let enough = format!("résoudre{}", " x".repeat(PAROLE_MAX_WORDS - 1));
    assert_eq!(interpret(&enough), Ok(act(Gesture::Resolve)));
}

#[test]
fn ac_p1_t21_parole_fold_and_tables() {
    assert_eq!(fold("Ça, ÉTÉ — À l'œil"), "ca  ete   a l œil");
    assert_eq!(fold("أَجِّلْ إِلى آخر ٱلـيوم"), "اجل الى اخر اليوم");
    assert_eq!(fold("ÎÏÍ ÔÖÓÕ ÙÛÜÚ ÄÂÁÃÅ ËÈ ÿ Ñ"), "iii oooo uuuu aaaaa ee y n");
    assert_eq!(fold("re\u{301}soudre"), "resoudre");
    assert_eq!(interpret("re\u{301}soudre"), Ok(act(Gesture::Resolve)));
    let phrases: Vec<_> = table_phrases().collect();
    assert!(
        phrases.len() > 80
            && ["envoyer", "reponse type", "a moi", "resoudre", "ارسل"].iter().all(|p| phrases.contains(p))
    );
    for phrase in phrases {
        assert_eq!(fold(phrase), phrase, "table non repliée : {phrase}");
        assert_eq!(phrase.split(' ').filter(|w| w.is_empty()).count(), 0, "espace double : {phrase}");
    }
}

#[test]
fn ac_p1_t25_order_opens_a_page_or_a_setting() {
    let setting = |words: &str| Ok(Order::Setting(words.to_owned()));
    let cases = [
        ("ouvre le bot", Page::Bot),
        ("Bot", Page::Bot),
        ("افتح الروبوت", Page::Bot),
        ("va aux chiffres", Page::Reports),
        ("show me the reports", Page::Reports),
        ("ouvre les réponses types", Page::Responses),
        ("centre d'aide", Page::HelpCenter),
        ("équipe", Page::Team),
        ("mon compte", Page::Account),
        ("my account", Page::Account),
        ("réglages", Page::Settings),
        ("ouvre les réglages", Page::Settings),
        ("mes réglages", Page::Settings),
        ("my settings", Page::Settings),
        ("cherche", Page::Search),
        ("cherche des demandes", Page::Search),
        ("افتح الإعدادات", Page::Settings),
        ("الفريق", Page::Team),
    ];
    for (text, page) in cases {
        assert_eq!(interpret(text), Ok(Order::Open(page)), "{text}");
    }
    assert_eq!(interpret("ouvre les réglages des étiquettes"), setting("etiquettes"));
    assert_eq!(interpret("réglage langue"), setting("langue"));
    assert_eq!(interpret("tag settings"), setting("tag"));
    assert_eq!(interpret("إعدادات الوسوم"), setting("الوسوم"));
    // Le nom d'une page perdu dans une phrase n'ouvre rien.
    for text in ["le bot ne marche plus", "le bot est cassé", "n'ouvre pas le bot", "ouvre", "ouvre la"] {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    // Mettre le bot en ligne n'est pas l'ouvrir.
    assert_eq!(interpret("publie le bot"), Ok(Order::Refused));
}

#[test]
fn ac_p1_t25_order_opens_a_request_by_number() -> Result<(), Box<dyn std::error::Error>> {
    let number = ConversationNumber::new(1010)?;
    let show = |prefix: Option<&str>| Ok(Order::Show { prefix: prefix.map(str::to_owned), number });
    // Le préfixe tapé est rendu tel quel : c'est la page qui sait lequel est le bon.
    assert_eq!(interpret("WS-1010"), show(Some("WS")));
    assert_eq!(interpret("ws-1010"), show(Some("ws")));
    assert_eq!(interpret("ouvre AB-1010"), show(Some("AB")));
    for text in [
        "ouvre la demande 1010",
        "demande n°1010",
        "open request 1010",
        "افتح الطلب 1010",
        "افتح الطلب ١٠١٠",
        "افتح الطلب ۱۰۱۰",
    ] {
        assert_eq!(interpret(text), show(None), "{text}");
    }
    for text in ["1010", "WS-0", "WS-99999999999999999999999", "WS-1010 WS-1011", "WS-1010 urgent demain", "ws--1010"] {
        assert!(!matches!(interpret(text), Ok(Order::Show { .. })), "{text}");
    }
    // Un geste sur un numéro irait à la demande ouverte, peut-être une autre : rien.
    for text in ["résous la demande 1010", "spam WS-1010", "assigne la demande ١٠١٠", "assigne à moi la demande 1010"]
    {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    Ok(())
}

#[test]
fn ac_p1_t25_order_searches_with_the_words_as_typed() {
    let find = |words: &str| Ok(Order::Find(words.to_owned()));
    assert_eq!(interpret("cherche horaires de Lyon"), find("horaires de Lyon"));
    assert_eq!(interpret("Cherche les demandes de nadia@example.net"), find("nadia@example.net"));
    assert_eq!(interpret("search tag:horaires"), find("tag:horaires"));
    assert_eq!(interpret("ابحث عن المواقيت"), find("المواقيت"));
    assert_eq!(interpret(" cherche:horaires"), find("horaires"));
    assert_eq!(interpret("cherche : tag:horaires"), find("tag:horaires"));
    // Chercher un mot qui déclencherait reste chercher.
    assert_eq!(interpret("cherche envoyer"), find("envoyer"));
}

#[test]
fn ac_p1_t25_order_passes_to_a_colleague_by_name() {
    assert_eq!(PAROLE_NAME_MAX_WORDS, 3);
    let to = |name: &str| Ok(Order::Pass(name.to_owned()));
    assert_eq!(interpret("passe à Sarah"), to("sarah"));
    assert_eq!(interpret("Assigne cette demande à Aïcha Ben Ali"), to("aicha ben ali"));
    assert_eq!(interpret("pass it to Yanis"), to("yanis"));
    assert_eq!(interpret("أسند الطلب إلى سارة"), to("سارة"));
    assert_eq!(interpret("إحالة إلى سارة"), to("سارة"));
    assert_eq!(interpret("passe à l'équipe"), Ok(Order::PassToTeam));
    assert_eq!(interpret("assign to the team"), Ok(Order::PassToTeam));
    // Soi-même garde son geste, le verbe seul ouvre le menu.
    assert_eq!(interpret("assigne à moi"), Ok(act(Gesture::AssignMe)));
    assert_eq!(interpret("assigner"), Ok(act(Gesture::Assign)));
    for text in
        ["passe à", "passe à Sarah et résous", "passe à Sarah deux trois quatre", "ne passe pas à Sarah", "passe Sarah"]
    {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    assert_eq!(interpret("passe à Sarah puis envoie"), Ok(Order::Refused));
}

#[test]
fn ac_p1_t25_each_page_has_its_address() {
    let pages = [
        (Page::Search, "/search"),
        (Page::Responses, "/responses"),
        (Page::Bot, "/bot"),
        (Page::HelpCenter, "/kb"),
        (Page::Team, "/admin/team"),
        (Page::Reports, "/reports"),
        (Page::Settings, "/admin"),
        (Page::Account, "/passkeys"),
    ];
    for (page, path) in pages {
        assert_eq!(page.path(), path);
    }
}

/// Audit du 31 déc. 2026 : ces phrases proposaient le geste inverse.
#[test]
fn ac_p1_t25_order_negated_in_other_words_does_nothing() {
    for text in [
        "this isn't spam",
        "this isn’t spam",
        "this isnt spam",
        "can't resolve",
        "cant resolve",
        "won't resolve",
        "wont resolve",
        "cannot resolve",
        "never resolve",
        "without resolve",
        "jamais résoudre",
        "sans résoudre",
        "inutile de résoudre",
        "هذا غير مزعج",
        "لن حل",
        "بدون حل",
        "ليست مزعج",
    ] {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    assert_eq!(interpret("can you resolve"), Ok(act(Gesture::Resolve)));
}

#[test]
fn ac_p1_t25_order_puts_the_request_aside() {
    for text in [
        "mets en pause",
        "mets la demande en pause",
        "mets-la en attente",
        "mettre cette demande en pause",
        "put it on hold",
        "put this request on pause",
        "ضع الطلب قيد الانتظار",
    ] {
        assert_eq!(interpret(text), Ok(act(Gesture::Snooze)), "{text}");
    }
    // Autre chose que la demande, un numéro, un second ordre : un doute, et jamais la liste des demandes en pause.
    for text in [
        "mets le bot en pause",
        "mets la demande 1010 en pause",
        "ne mets pas en pause",
        "mets en pause et résous",
        "mets les libres",
    ] {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    assert_eq!(interpret("demandes en pause"), Ok(go(InboxView::Snoozed)));
}

/// P1-T25c : les mots dictés pour le contact, tels que tapés ; rien n'est envoyé, même s'ils parlent d'envoyer.
#[test]
fn ac_p1_t25_order_tells_the_contact_in_the_words_as_typed() {
    let tell = |words: &str| Ok(Order::Tell(words.to_owned()));
    for (text, words) in [
        ("dis-lui que c'est réparé", "c'est réparé"),
        ("Dis lui que C'est réparé !", "C'est réparé !"),
        ("dites-lui qu'il peut réessayer", "il peut réessayer"),
        ("dites-lui qu’il peut réessayer", "il peut réessayer"),
        ("réponds-lui de relancer l'application", "de relancer l'application"),
        ("tell him that it is fixed", "it is fixed"),
        ("let them know it's not fixed yet", "it's not fixed yet"),
        ("قل له تم الإصلاح", "تم الإصلاح"),
        (" dis-lui que j'envoie le colis", "j'envoie le colis"),
        ("dis-lui que le WS-1010 est réglé", "le WS-1010 est réglé"),
    ] {
        assert_eq!(interpret(text), tell(words), "{text}");
    }
    let long = format!("dis-lui que{}", " x".repeat(PAROLE_MAX_WORDS + 5));
    assert!(matches!(interpret(&long), Ok(Order::Tell(_))));
    for text in ["dis-lui", "dis-lui que", "dis-lui que !", "dis-lui:que c'est réparé"] {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    assert_eq!(interpret("réponds-lui"), Ok(act(Gesture::Reply)));
    assert_eq!(interpret("اكتب له"), Ok(act(Gesture::Reply)));
    // Pas en tête : une autre phrase.
    assert!(!matches!(interpret("ne dis-lui rien"), Ok(Order::Tell(_))));
}

/// P6-T13 : une question à lui poser se dicte aussi ; la phrase reste entière, « demande-lui » dit que c'en est une. Elle n'envoie rien.
#[test]
fn ac_p6_t13_order_asks_the_contact_in_the_words_as_typed() {
    for text in [
        "demande-lui le modèle de son téléphone",
        "Demandez-lui d'envoyer une capture",
        "ask him to send a screenshot",
        "ask her which phone",
        "ask them for a photo",
        "اسأله عن نوع الهاتف",
        "اسألها عن نوع الهاتف",
    ] {
        assert_eq!(interpret(&format!(" {text} ")), Ok(Order::Tell(text.to_owned())), "{text}");
        assert!(asks(text), "{text}");
    }
    assert!(!asks("c'est réparé"));
    for text in ["demande-lui", "demande-lui !", "ne demande-lui rien", "demande à Sarah"] {
        assert!(!asks(text), "{text}");
        assert!(!matches!(interpret(text), Ok(Order::Tell(_))), "{text}");
    }
}

/// P6-T13 : « résume la conversation » n'est pas l'anglais « resume », qui sort une demande de pause.
#[test]
fn ac_p6_t13_french_resume_is_not_the_english_one() {
    for text in ["résume-moi la conversation", "Résume", "resume moi ça", "resume la demande", "resume cette demande"]
    {
        assert_eq!(interpret(text), Err(NotUnderstood), "{text}");
    }
    for text in ["resume", "resume it", "resume this request", "réveille"] {
        assert_eq!(interpret(text), Ok(act(Gesture::Unsnooze)), "{text}");
    }
    assert_eq!(interpret("where did they tag me"), Ok(go(InboxView::Mentions)));
    assert_eq!(interpret("tag"), Ok(act(Gesture::Tag)));
}

/// P1-T25c : une formule de politesse ne compte pas pour la négation dictée.
#[test]
fn ac_p1_t25_courtesy_is_not_a_negation() {
    for polite in [
        "C'est réparé. N'hésitez pas à nous écrire.",
        "C'est réparé, n'hésite pas",
        "Ne vous inquiétez pas, c'est réparé.",
        "It is fixed. Do not hesitate to write, don't worry.",
        "Fixed. Don’t hesitate! Do not worry.",
        "تم الإصلاح. لا تتردد، لا تقلق.",
        "تم الإصلاح. لا تترددوا في مراسلتنا، لا تقلقوا.",
        "تم الإصلاح. لا تترددي.",
    ] {
        assert!(!domain::parole::denies(polite), "{polite}");
    }
    for denied in [
        "Ce n'est pas encore réparé. N'hésitez pas à nous écrire.",
        "It is not fixed. Don't worry.",
        "لم يتم الإصلاح. لا تتردد في مراسلتنا.",
    ] {
        assert!(domain::parole::denies(denied), "{denied}");
    }
}

/// P1-T22za : « mets en pause demain » n'obtient que la durée habituelle ; la barre doit pouvoir dire que le moment est laissé de côté.
#[test]
fn ac_p1_t22_pause_with_a_time_is_known() {
    for timed in [
        "mets en pause demain",
        "Pause jusqu'à LUNDI",
        "reporte à la semaine prochaine",
        "pause deux heures",
        "snooze until tomorrow",
        "reporte au week-end",
        "reporte au weekend",
        "reporte à février",
        "snooze until today",
        "أجّل غدًا",
        "أجّل إلى الغد",
        "أجل إلى الأسبوع القادم",
    ] {
        assert_eq!(interpret(timed), Ok(act(Gesture::Snooze)), "{timed}");
        assert!(names_a_time(timed), "{timed}");
    }
    for plain in ["mets la demande en pause", "plus tard", "snooze", "أجل", ""] {
        assert!(!names_a_time(plain), "{plain}");
    }
}
