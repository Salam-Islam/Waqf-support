//! P6-T2b (ADR 0029, AI §4) : V12, une action annoncée au nom de l'équipe. Phrases inventées.

use ai::guard::promises;

const PROMISES: [&str; 32] = [
    "Je contacte l'équipe technique.",
    "J'ai bien transmis votre demande.",
    "Nous avons supprimé votre inscription.",
    "Nous l'avons déjà corrigé.",
    "Nous allons vérifier cela.",
    "Je vais vous envoyer un message.",
    "Nous vous enverrons un email.",
    "Bonjour. On a annulé le don",
    "Notre équipe va vous contacter.",
    "L'équipe a modifié la page.",
    "Votre don mensuel a été arrêté.",
    "Votre don est désormais annulé.",
    "Vos deux comptes ont été supprimés.",
    "I have cancelled your donation.",
    "I've forwarded this to the team",
    "We will contact you soon.",
    "We'll transfer your request.",
    "We are going to fix it.",
    "Our team has updated the page.",
    "We removed it.",
    "Your donation has been cancelled.",
    "Your requests have been forwarded.",
    "سنتواصل معك قريبا",
    "وسنقوم بذلك اليوم",
    "لقد قمنا بالمطلوب",
    "تم إلغاء التبرع",
    "لقد تم حذف الحساب",
    "وتم إرسال الرسالة",
    "أرسلنا لك رسالة",
    "سأتحقق من ذلك",
    "تم إيقاف الخدمة",
    "تم إصلاح المشكلة",
];

/// Ce qu'une bonne réponse écrit : la personne agit, ou un fait général.
const FINE: [&str; 30] = [
    "Débranchez l'écran, attendez une minute, puis rebranchez-le.",
    "Vous pouvez nous contacter par email.",
    "Pour nous signaler une erreur, ouvrez la page.",
    "Si vous nous envoyez une photo, ce sera plus simple.",
    "Envoyez-nous les réglages de votre écran.",
    "Contactez-nous. Activez ensuite l'option.",
    "L'équipe vérifie avant de publier.",
    "On active l'option dans Réglages.",
    "Nous vous conseillons de redémarrer.",
    "Je comprends votre gêne.",
    "Si votre compte a été supprimé, créez-en un autre.",
    "Votre écran a été acheté quand ?",
    "Votre application est bien à jour.",
    "Supprimez puis ajoutez la mosquée.",
    "Nous ? Activez l'option.",
    "Turn on notifications.",
    "You can contact us by email.",
    "The team checks it before publishing.",
    "We recommend updating the app.",
    "Once your account has been deleted, sign up again.",
    "Your screen has been black since when?",
    "Your phone may need a restart.",
    "Contact the team.",
    "أعد تشغيل الشاشة ثم انتظر دقيقة",
    "إذا تم حذف التطبيق، ثبّته من جديد",
    "تم التثبيت من المتجر",
    "منذ سنة أو ساعة",
    "بعد أن تم حذف التطبيق أعد تثبيته",
    "يمكنك التواصل معنا",
    "افتح الإعدادات ثم اللغة",
];

#[test]
fn ac_p6_t2_promise_in_the_name_of_the_team_seen() {
    for text in PROMISES {
        assert!(promises(text), "{text}");
        assert!(promises(&format!("Bonjour,\n{text}\nMerci")), "au milieu : {text}");
    }
}

#[test]
fn ac_p6_t2_ordinary_advice_is_no_promise() {
    for text in FINE {
        assert!(!promises(text), "{text}");
    }
    assert!(!promises(""));
}
