//! P6-T2b (ADR 0029, AI §4) : V12, une action annoncée au nom de l'équipe. Phrases inventées.

use ai::guard::promises;

const PROMISES: [&str; 54] = [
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
    "Votre don sera remboursé.",
    "Vos demandes seront traitées demain.",
    "Your donation will be refunded.",
    "Votre don a bien été annulé.",
    "Notre équipe vous contactera bientôt.",
    "Les équipes, donc l'équipe technique, vous enverront tout. L'équipe a corrigé le problème.",
    "L'équipe technique a corrigé le problème.",
    "The support team has fixed it.",
    "Nous avons également supprimé votre compte.",
    "Après vérification, votre don a été annulé.",
    "Si besoin, nous avons aussi annulé le don.",
    "Nous venons de supprimer votre compte.",
    "Nous reviendrons vers vous.",
    "Je reviens vers vous demain.",
    "Nous vous répondrons vite.",
    "On va corriger cela.",
    "On a transmis votre demande.",
    "سيتم التواصل معك",
    "تمت معالجة طلبك",
    "سوف نتواصل معك",
    "ستتم معالجة طلبك",
    "سوف أتحقق من ذلك",
];

/// Ce qu'une bonne réponse écrit : la personne agit, ou un fait général.
const FINE: [&str; 45] = [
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
    "Vérifiez que votre localisation est bien activée.",
    "Assurez-vous que votre téléphone est bien réglé sur le bon fuseau horaire.",
    "Make sure your notifications have been enabled.",
    "Si l'on a désactivé les notifications, il faut les réactiver.",
    "The screen runs on a fixed schedule.",
    "The app is based on a reset key.",
    "The screen works on a changed network.",
    "Votre compte sera supprimé au bout d'un an sans connexion.",
    "Your changes will be saved.",
    "إذا قمت بحذف التطبيق، أعد تثبيته",
    "هل قمت بتحديث التطبيق؟",
    "تأكد من أنه تم تفعيل الإشعارات",
    "المساجد من حولنا",
    "سوف تظهر الشاشة",
    "When we have updated the page, reload it.",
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
