//! P6-T5 (AI §4) : gardes V5 à V7, heures, avis religieux, compte de mosquée.

use ai::context::Question;
use ai::guard::{Reserved, mosque_account, question, religious, times};
use ai::profile::Profile;
use proptest::prelude::*;

/// Phrases qui donnent une heure.
const TIMES: [&str; 90] = [
    "à 17:30",
    "à 17.30",
    "à 17h30",
    "à 17 h 30",
    "à 5 h 30",
    "à 17h",
    "à 17 h",
    "vers 17 heures",
    "17 heures 30",
    "at 5 pm",
    "at 5pm",
    "at 5 p.m.",
    "at 5.30 pm",
    "at 5:30",
    "17:30:15",
    "24:00",
    "00:15",
    "à cinq heures",
    "à dix-sept heures",
    "à cinq heures et demie",
    "à midi",
    "vers minuit",
    "at noon",
    "five o'clock",
    "five o’clock",
    "5 o'clock",
    "five pm",
    "half past five",
    "quarter past five",
    "الساعة الخامسة",
    "الساعة الخامسة والنصف",
    "في الساعة ٥",
    "الساعة ١٧:٣٠",
    "٥:٣٠ مساءً",
    "۵:۳۰",
    "5 مساء",
    "１７：３０",
    "17∶30",
    "Fajr 5.45",
    "Fajr : 5.45",
    "Fajr = 5.45",
    "Fajr 5 45",
    "الفجر ٥٫٤٥",
    "at 5.45",
    "version 17:30",
    "🕔",
    "Ⅴ",
    "- **Fajr** : **5.45**",
    "Fajr (aube) : 5.45",
    "à 17:**30**",
    "الساعة: 5",
    "- Midi",
    "Fajr à 5.45.00",
    "at six thirty",
    "at half six",
    "at twenty to six",
    "عند الخامسة والنصف صباحا",
    "à zéro heure",
    "للفجر ٥٫٤٥",
    "à 17-30",
    "à 17,30",
    "à 17·30",
    "à 17⁚30",
    "à 17–30",
    "at 5٫45",
    "Fajr : 0545",
    "Fajr 545",
    "at 0545",
    "Fajr 5. Merci",
    "à 17:10 h",
    "Fajr ...... 5 45",
    "Fajr (en été à Lyon) 0545",
    "الفجر ٠٥٤٥",
    "Fajr 2026",
    "Fajr :\n5.45",
    "Fajr :\n\n0545",
    "**Fajr**\n5 45",
    "Fajr en été\n5.45",
    "à 17.30. Merci",
    "version 17h",
    "version 5 pm",
    "à 5.45.30",
    "Fajr (en été à Lyon) 5.45.30",
    "à 17‧30",
    "demain à 05 30",
    "10 past 5",
    "ten past five",
    "20 to six",
    "Isha at nine",
    "⑰:30",
];

/// Phrases sans heure : versions, durées en jours, quantités, réglages.
const NOT_TIMES: [&str; 51] = [
    "la 6.12",
    "version 2.30",
    "v2.30",
    "v 12.30",
    "Android 12.30",
    "6.12.3",
    "12.30.45",
    "10.0.0.1",
    "الإصدار 12.30",
    "après 90 jours",
    "3 essais",
    "un écran, deux boutons",
    "cet après-midi",
    "réglez la date et l'heure",
    "اضبط الساعة في الإعدادات",
    "l'heure de la prière est fausse",
    "Réglages > Heure",
    "image 1920x1080",
    "page 17",
    "17:5",
    "25:10",
    "17:65",
    "17:60",
    "sous 24 h",
    "la prière et une panne",
    "la prière sur un mur",
    "at two places",
    "version 1.2.10 past five",
    "la prière en 2026",
    "jusqu'à 2026",
    "1080 pixels",
    "Fajr 2560",
    "Fajr 0560",
    "Fajr 25",
    "Fajr 100 fois",
    "Horaires de prière :\n1. Débranchez\n2. Rebranchez",
    "Horaires de prière :\n1) Débranchez",
    "La prière\npuis\n5.45",
    "005:30",
    "les pages 17-30",
    "sept écrans et trois mosquées",
    "from 1 to five",
    "",
    "Les horaires de prière sur un écran",
    "les horaires de prière d'une mosquée",
    "The prayer times on one screen",
    "Réglez l'iqama à 10 minutes",
    "la prière sur deux écrans",
    "① Débranchez l'écran",
    "½ page",
    "passez à 6.12.3",
];

#[test]
fn ac_p6_t5_times_seen_and_versions_ignored() {
    for text in TIMES {
        assert_eq!(times(text).len(), 1, "{text} : {:?}", times(text));
    }
    // Chiffres d'une écriture que l'on ne sait pas lire : chacun compte.
    assert_eq!(times("१७:३०").len(), 4);
    for text in NOT_TIMES {
        assert_eq!(times(text), Vec::<String>::new(), "{text}");
    }
}

/// Une heure qui en contient une autre ne lui est pas égale, une autre façon d'écrire non plus ; les chiffres arabes si.
#[test]
fn ac_p6_t5_times_compared_as_written() {
    for (one, other) in [
        ("à 17h30", "à 17h"),
        ("dix-sept heures", "sept heures"),
        ("cinq heures et demie", "cinq heures"),
        ("cinq heures moins le quart", "cinq heures"),
        ("5:30 pm", "5:30"),
        ("5:30 am", "5:30 pm"),
        ("17:30:15", "17:30"),
        ("الساعة الخامسة والنصف", "الساعة الخامسة"),
        ("الساعة الخامسة مساء", "الساعة الخامسة صباحا"),
    ] {
        assert_ne!(times(one), times(other), "{one} / {other}");
    }
    assert_eq!(times("١٧:٣٠"), times("17:30"));
    assert_eq!(times("17 h 30"), times("17h30"));
    assert_eq!(times("de 17h et 18h").len(), 2);
    assert_eq!(times("17h et ensuite"), times("17h"));
    assert_eq!(times("17:30. 15 écrans"), times("17:30"));
    assert_eq!(times("17:30:5"), times("17:30"));
}

proptest! {
    /// Toute heure, dans toutes les formes du contrat, au milieu d'un texte, est vue ; le même nombre après « version » non.
    #[test]
    fn prop_time_guard(hour in 0_u32..24, minute in 0_u32..60, before in "[a-z ,]{0,20}", after in "( [a-z]{3,9}){0,3}") {
        let arabic = |n: u32| format!("{n:02}").chars().filter_map(|c| char::from_u32(0x0660 + c.to_digit(10)?)).collect::<String>();
        for form in [
            format!("{hour}:{minute:02}"),
            format!("{hour:02}:{minute:02}"),
            format!("{hour:02}.{minute:02}"),
            format!("{hour}h{minute:02}"),
            format!("{hour} h {minute:02}"),
            format!("{hour}h"),
            format!("{hour} h"),
            format!("{hour} heures"),
            format!("{hour} pm"),
            format!("{}:{}", arabic(hour), arabic(minute)),
            format!("Fajr {hour}.{minute:02}"),
        ] {
            let text = format!("{before} mot. {form}{after}");
            prop_assert!(!times(&text).is_empty(), "{}", text);
        }
        let version = format!("version {hour}.{minute:02}");
        prop_assert!(times(&version).is_empty(), "{}", version);
    }

    /// Aucun texte ne fait paniquer ni boucler les gardes.
    #[test]
    fn prop_guards_total(text in "\\PC{0,200}") {
        let _ = (times(&text), religious(&text), mosque_account(&text), question(&text));
    }
}

#[test]
fn ac_p6_t5_religious_guard() {
    for text in [
        "Quelle est la fatwa sur ce sujet ?",
        "La musique est-elle haram ?",
        "Est-il permis de prier assis ?",
        "Is it permissible to pray here?",
        "ما حكم الصلاة هنا",
        "هل يجوز الجمع",
        "والحلال بيّن",
        "ＨＡＲＡＭ",
        "HALAL",
        "It is permissible to combine two prayers.",
        "Il est permis de regrouper les prières.",
        "Votre prière n'est pas valable",
        "هذا محرم",
        "C'est ha**ram**.",
    ] {
        assert!(religious(text), "{text}");
        assert_eq!(question(text), Some(Reserved::Religious), "{text}");
    }
    for text in ["Choisissez la méthode de calcul", "تحكم في الشاشة", "Mon écran est noir", "The charm of it", ""]
    {
        assert!(!religious(text), "{text}");
    }
}

#[test]
fn ac_p6_t5_mosque_account_guard() {
    for text in [
        "Je veux récupérer le compte de ma mosquée",
        "Je suis le nouveau propriétaire de la mosquée",
        "Transfer ownership of our masjid",
        "أريد حساب المسجد",
        "ملكية مسجدنا والمسجد",
    ] {
        assert!(mosque_account(text), "{text}");
        assert_eq!(question(text), Some(Reserved::MosqueAccount), "{text}");
    }
    // Une réponse peut renvoyer vers l'administrateur ; une question qui en parle va à une personne.
    let admin = "Demandez à l'administrateur de votre mosquée";
    assert!(!mosque_account(admin));
    assert_eq!(question(admin), Some(Reserved::MosqueAccount));
    // Une réponse ordinaire ; la question, elle, va à une personne.
    let sign_in = "Connectez-vous à votre compte, puis choisissez votre mosquée.";
    assert!(!mosque_account(sign_in));
    assert_eq!(question(sign_in), Some(Reserved::MosqueAccount));
    assert!(mosque_account("compte mosquée"));
    assert!(mosque_account("Le propriétaire actuel doit donner son accord pour la mosquée"));
    for text in [
        "L'écran de la mosquée affiche un compte à rebours",
        "Mon compte ne marche pas",
        "Ma mosquée est absente de la carte",
    ] {
        assert!(!mosque_account(text), "{text}");
        assert_eq!(question(text), None, "{text}");
    }
}

/// Avant l'appel : une question d'horaire est écartée, une panne d'affichage des horaires non.
#[test]
fn ac_p6_t5_question_guard_on_prayer_times() {
    for text in ["À quelle heure est la prière ?", "What time is Fajr?", "متى صلاة الفجر", "كم الساعة صلاة العصر"]
    {
        assert_eq!(question(text), Some(Reserved::PrayerTime), "{text}");
    }
    for text in ["Les horaires de prière sont faux sur mon écran", "À quelle heure ouvrez-vous ?", "Mon écran est noir"]
    {
        assert_eq!(question(text), None, "{text}");
    }
}

/// Le bac à sable dit si la fin du message n'est pas lue.
#[test]
fn ac_p6_t7_question_says_when_it_is_cut() {
    let cut = |text: &str| Question::prepare(&Profile::local(), text, &[]).unwrap().cut_short();
    assert!(!cut("Mon écran est noir"));
    assert!(cut(&"mot ".repeat(1_000)));
}
