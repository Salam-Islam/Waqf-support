//! P1-T21d2 : interpréteur de la barre de parole, sans IA (CIBLE §9).

use domain::inbox::InboxView;
use domain::limits::{PAROLE_MAX_CHARS, PAROLE_MAX_WORDS};
use domain::parole::{Gesture, NotUnderstood, Order, fold, interpret, table_phrases};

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
    for text in
        ["envoyer", "envoie la réponse", "send it", "publish the bot", "mettre en ligne", "أرسل", "résoudre et envoyer"]
    {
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
