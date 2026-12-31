//! P6-T10 (ADR 0014 §3, AI §4) : sujets réservés par l'organisation, sur la question et sur la réponse. Phrases inventées.

use ai::context::Question;
use ai::guard::Reserved;
use ai::personal::Known;
use ai::profile::Profile;
use domain::ai_topics::Topics;
use proptest::prelude::*;

const LIST: &str =
    "Dons : don, carte bancaire, aujourd'hui\nالبطاقة : البطاقة، صندوق التبرعات\nTravaux : chantier\nNom : Zubayr";

fn reserved(text: &str, topics: &str) -> Result<Option<Reserved>, Box<dyn std::error::Error>> {
    let question = Question::prepare(&Profile::local(), text, &[Known::Name("Zubayr")])?;
    Ok(question.reserved_by(&Topics::parse(topics)?))
}

/// Pluriels, particules et mots qui commencent par « ال » ; et ce qui ressemble à un sujet sans en être un.
#[test]
fn ac_p6_t10_topic_forms() {
    let cases = [
        ("carte bancaire", "Mes cartes bancaires", true),
        ("cartes bancaires", "Ma carte bancaire", true),
        ("Dons", "Où va mon don ?", true),
        ("don", "L'argent du don", true),
        ("don", "I don't see it", false),
        ("متطوعة", "أنا متطوع عندكم", true),
        ("قانونية", "سؤال قانوني", true),
        ("مغربي", "خدمة مغربية", true),
        ("don", "We don’t know", false),
        ("don", "I don't see my don", true),
        ("foi", "Encore une fois", false),
        ("cadeau", "Les cadeaux", true),
        ("journal", "Le journa", false),
        ("tax", "Two taxes", true),
        ("note", "This is not it", false),
        ("tapis", "Un tapi", true),
        ("lux", "Le lu", false),
        ("إلغاء", "إلغاء", true),
        ("إلغاء", "الإلغاء", true),
        ("إلغاء", "أريد لإلغاء الاشتراك", true),
        ("إلغاء", "للإلغاء", true),
        ("تبرع", "أين التبرعات؟", true),
        ("تبرع", "سؤال عن تبرعي", true),
        ("تبرع", "أين تبرعاتكم؟", true),
        ("تبرع", "تبرعاتنا", true),
        ("تبرع", "بتبرعاتهم", true),
        ("تبرع", "دفعت تبرعًا", true),
        ("متطوع", "المتطوعين", true),
        ("متطوع", "متطوعونا", true),
        ("متطوع", "متطوعينا", true),
        ("بطاقة", "كيف أدفع ببطاقتي؟", true),
        ("البطاقة", "أين بطاقتكم", true),
        ("بطاقة", "وببطاقتنا", true),
        ("بطاقة", "أين بطاقته", true),
        ("إلغاء", "طلبت إلغاءه ثم إلغائي", true),
        ("إلغاء", "تم إلغاؤها", true),
        ("شكوى", "أين شكواي؟", true),
        ("شکوی", "شكوى", true),
        ("صندوق التبرعات", "صندوق تبرعاتنا", true),
        ("دين", "أدين لكم", false),
        ("شهادة", "أشاهد الشاشة", false),
        ("عمرة", "عمري", false),
        ("بنك", "ابنك هنا", false),
        ("بنك", "بنكي", true),
        ("صندوق التبرعات", "بصندوق التبرعات", true),
        ("صندوق التبرعات", "صندوق البريد", false),
        ("بطاقة", "وبالبطاقة", true),
        ("شاشة", "الشاشات", true),
        // « es » ne s'enlève qu'après x, z, ch, sh ou ss : « portes » n'est pas « port ».
        ("port", "Les portes sont fermées", false),
        // Le « x » du pluriel ne suit qu'un « u » : « index » n'est pas « inde ».
        ("inde", "Voir l'index", false),
    ];
    for (topic, text, wanted) in cases {
        assert_eq!(reserved(text, topic).unwrap(), wanted.then_some(Reserved::Topic), "{topic} : {text}");
    }
}

#[test]
fn ac_p6_t10_topic_recognised_in_a_question() {
    for text in [
        "Comment arrêter mon DON ?",
        "Mes dons du mois",
        "J'ai changé de carte  bancaire.",
        "Rien ne marche aujourd’hui",
        "كيف أدفع بالبطاقة؟",
        "سؤال عن بطاقةٍ",
        "أين صندوق التبرعات؟",
        // Masqué pour le modèle, mais entendu.
        "Je suis Zubayr",
        // Dans la partie que le modèle ne lira pas.
        &format!("Mon écran est noir. {} Et mon don ?", "mot ".repeat(10_000)),
    ] {
        assert_eq!(reserved(text, LIST).unwrap(), Some(Reserved::Topic), "{text}");
        assert_eq!(reserved(text, "").unwrap(), None, "{text}");
    }
    for text in
        ["Mon écran est noir", "Donner un nom à l'écran", "La carte est bancaire ?", "صندوق البريد", "Donc rien"]
    {
        assert_eq!(reserved(text, LIST).unwrap(), None, "{text}");
    }
}

proptest! {
    /// Quoi que l'organisation ajoute, un sujet réservé par l'application le reste, avec la même raison : la liste ne peut
    /// qu'interdire davantage.
    #[test]
    fn ac_p6_t10_pack_only_adds_refusals(
        start in "[a-zé ]{0,20}",
        base in prop::sample::select(vec!["", "La musique est-elle haram ?", "À quelle heure est la prière ?", "le compte de ma mosquée"]),
        topics in prop::collection::vec("z[a-zé]{2,7}( [a-zé]{3,8})?", 0..6),
    ) {
        let text = format!("écran {start} {base}");
        let question = Question::prepare(&Profile::local(), &text, &[]).unwrap();
        let with = question.reserved_by(&Topics::parse(&topics.join("\n")).unwrap());
        prop_assert!(base.is_empty() || question.reserved().is_some());
        if let Some(reserved) = question.reserved() {
            prop_assert_eq!(with, Some(reserved));
        } else {
            prop_assert!(matches!(with, None | Some(Reserved::Topic)));
        }
        prop_assert_eq!(question.reserved_by(&Topics::default()), question.reserved());
    }
}
