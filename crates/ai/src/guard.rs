//! Gardes de l'IA (AI §4, V5 à V7, V12 et V13) : heures, avis religieux, compte de mosquée, action promise, sujets de l'organisation. Pures, à base de
//! listes, en français, anglais et arabe. Dans le doute elles bloquent : un humain répond, rien n'est perdu.
//!
//! Elles servent deux fois : sur la question masquée, avant tout appel au modèle ([`question`]), puis sur le texte rendu
//! ([`crate::verify`]).

use crate::worship;
use domain::ai_topics::{Topic, Topics};
use domain::limits;
use domain::response::fold;
use domain::search::normalize;
use std::collections::HashSet;

/// Sujet que l'IA ne traite jamais : une personne répond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Reserved {
    #[error("horaire de prière demandé")]
    PrayerTime,
    #[error("avis religieux")]
    Religious,
    /// Compte ou propriété d'une mosquée (F-SENSITIVE-3).
    #[error("compte de mosquée")]
    MosqueAccount,
    /// Ajouté par l'organisation (P6-T10) : s'ajoute aux autres, qui ne s'éteignent pas.
    #[error("sujet réservé par l'organisation")]
    Topic,
}

const PRAYERS: &str = "fajr fadjr sobh subh shuruq chourouk dhuhr dohr duhr zuhr dhohr asr maghrib icha isha jumua joumoua jumuah \
     iqama iqamah iftar imsak suhoor priere prieres prayer prayers salat salah adhan athan \
     فجر الفجر شروق الشروق ظهر الظهر عصر العصر مغرب المغرب عشاء العشاء جمعه الجمعه صلاه الصلاه اذان الاذان اقامه الاقامه صلوات";
const ASKS_TIME: [&str; 10] = [
    "quelle heure",
    "quelles heures",
    "what time",
    "when is",
    "when does",
    "quand est",
    "quand commence",
    "متي",
    "اي ساعه",
    "كم الساعه",
];
const RELIGIOUS: [&str; 63] = [
    "permissible",
    "il est permis",
    "illicite",
    "licite",
    "sinful",
    "is a sin",
    "un peche",
    "محرم",
    "fatwa",
    "fatwas",
    "fatawa",
    "haram",
    "halal",
    "hallal",
    "madhhab",
    "madhab",
    "madhahib",
    "hanafi",
    "hanafite",
    "maliki",
    "malikite",
    "shafii",
    "chafiite",
    "hanbali",
    "hanbalite",
    "makruh",
    "makrouh",
    "bidaa",
    "bid ah",
    "fiqh",
    "charia",
    "sharia",
    "avis religieux",
    "religieusement",
    "est il permis",
    "est ce permis",
    "permis en islam",
    "priere valable",
    "priere valide",
    "prayer valid",
    "is it permissible",
    "religious ruling",
    "religiously",
    "islamic ruling",
    "allowed in islam",
    "حكم",
    "فتوي",
    "فتاوي",
    "حلال",
    "حرام",
    "مذهب",
    "يجوز",
    "مكروه",
    "بدعه",
    "ما حكمه",
    "وما حكمه",
    "تجوز",
    "لايجوز",
    "مايجوز",
    "جايز",
    "مذاهب",
    "احكام الصلاه",
    "الاحكام الشرعيه",
];
const MOSQUES: &str = "mosquee mosquees mosque mosques masjid masjids مسجد مساجد جامع";
const ACCOUNTS: &str = "compte comptes account accounts حساب حسابات";
const OWNERS: &str =
    "propriete proprietaire proprietaires revendiquer revendication owner owners ownership claim ملكيه مالك";
/// Une réponse peut dire « voyez l'administrateur de votre mosquée » ; une question qui en parle va à une personne.
const ADMINS: &str = "admin admins administrateur administratrice administrateurs administrator gerant responsable مسوول مسول مسيول مدير مديرات مدراء مشرف \
     مشرفات مسوولات مسولات";

/// Reprise d'une mosquée (P6-T10e), dans une question seulement : ce qui en donne la main, puis des mots de liaison, puis la
/// mosquée (« l'accès à la page de ma mosquée »). « L'accès aux horaires de ma mosquée » n'en est pas une.
const HANDS: &str = "password login gerer transferer transferez transfert transfer takeover reprendre \
     نقل تحويل حولوا ادير استرجاع استرداد استلم";
/// « L'accès à la mosquée est fermé » parle de la porte : l'accès ne compte qu'avec un de ces mots avant la mosquée.
const OURS: &str = "ma mon notre my our page fiche";
/// Mots de liaison entre deux de ces mots.
const LINKS: &str = "a au l la le les de du des d ma mon mes notre nos votre vos moi me nous pour to the of for my our us page \
     fiche adresse address lie liee associe associee rattache rattachee linked attached manage \
     صفحه الي من في علي ديال تاع الخاص الخاصه المرتبط المرتبطه الالكتروني";
/// « Donnez-moi le mot de passe », avec une mosquée ailleurs dans le message.
const GIVES: &str = "donner donnez donne envoyez envoyer recuperer rendre give send اعطوني اعطني اعطايي عطيني عطوني";
const KEYS: &str = "acces access password login";
/// « Changez l'email de la mosquée ».
const CHANGES: &str = "changer changez change modifier modifiez update غير غيروا تغيير اغير نغير بدلوا نبدل تبديل";
const EMAILS: &str = "email mail courriel بريد ايميل";
/// Expressions relues avant : le mot de passe, « gérer » seulement comme but (« I manage our mosque screen » raconte), et la
/// direction de la mosquée (« إدارة المسجد ») qui n'est pas la gestion de sa page.
const HAND_SAID: [(&str, &str); 13] = [
    (" mot de passe ", " password "),
    (" mots de passe ", " password "),
    (" كلمه المرور ", " password "),
    (" كلمه مرور ", " password "),
    (" كلمه السر ", " password "),
    (" كلمه سر ", " password "),
    (" to manage ", " gerer "),
    (" take over ", " takeover "),
    (" recuperer la page ", " reprendre "),
    (" الدخول الي صفحه ", " gerer "),
    (" الوصول الي صفحه ", " gerer "),
    (" اداره صفحه ", " gerer "),
    (" e mail ", " email "),
];
/// Particules collées au début d'un mot arabe, seules ou deux par deux ; « هال » et « عال » se disent au Levant.
const ARABIC_PREFIXES: [&str; 22] = [
    "وال", "بال", "فال", "كال", "ولل", "لل", "ال", "وبال", "فبال", "هال", "لهال", "بهال", "عال", "وب", "ول", "فب",
    "فل", "و", "ف", "ب", "ل", "ك",
];
/// Ce qui se colle à la fin : « mon », « ton », « notre », « leur » (« كو » et « و » à l'oral), puis l'accusatif, le duel et le pluriel.
const ARABIC_ENDINGS: [&str; 17] =
    ["ي", "ك", "كم", "كن", "كو", "نا", "ه", "ها", "هم", "هن", "هما", "كما", "و", "ا", "ان", "ين", "ون"];
/// Celles qui suivent aussi un pluriel en « ين » ou « ون ».
const OWNERS_OF_MANY: &str = "كم كن كو نا ها هم هن هما كما";
/// Mots qui ont l'air d'un autre avec sa fin et n'en sont pas : université (« mosquée »), sagesse (« avis »), voleur (« interdit »), prix
/// (« permis »), marocain, islamique, moderne, dos et moments du jour (prières), « nous avons »
/// (religion), « et il a laissé » (witr).
const NOT_ENDINGS: &str =
    "جامعه جامعي حكمه حكمي حرامي جايزه مغربي مغربيه اسلامي اسلاميه عصري عصره عصرا ظهري ظهره ظهرا فجرا دينا وترك";
/// Lettres d'un clavier persan, kurde ou ourdou, et l'arabe qu'elles remplacent.
const KEYBOARD_FROM: &str = "کڪیېہەۀۃ";
const KEYBOARD_TO: &str = "ككييهههه";

pub(crate) fn listed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|one| one == word)
}

/// Texte normalisé en mots séparés par une espace, une aux deux bouts.
pub(crate) fn words(text: &str) -> String {
    let arabic =
        |c| KEYBOARD_FROM.chars().zip(KEYBOARD_TO.chars()).find(|(from, _)| *from == c).map_or(c, |(_, to)| to);
    let normal = normalize(&text.chars().filter(|c| *c != '*').map(fold).map(arabic).collect::<String>());
    let words: Vec<&str> = normal.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    format!(" {} ", words.join(" "))
}

/// Le mot arabe sans chacune des fins qu'il peut porter, la lettre d'avant remise comme sans elle : « زكاتي » rend « زكاه »,
/// « فتواكم » « فتوي », « الغاوه » « الغاء ». Il reste trois lettres au moins.
fn without_endings(word: &str) -> Vec<String> {
    let long = |stem: &str, least: usize| stem.chars().count() >= least;
    // Une suite sans espace n'est pas un mot : la lire coûterait des secondes.
    if word.len() > limits::AI_GUARD_WORD_MAX_BYTES || listed(NOT_ENDINGS, word.strip_prefix("ال").unwrap_or(word)) {
        return Vec::new();
    }
    let mut stems = Vec::new();
    for ending in ARABIC_ENDINGS {
        // « عمرها » est « son âge », pas « عمره » et une fin.
        let ends = |stem: &&str| long(stem, 3) && !(ending == "ا" && stem.ends_with('ه'));
        let Some(stem) = word.strip_suffix(ending).filter(ends) else { continue };
        let last = [("ت", "ه", 3), ("ا", "ي", 3), ("اي", "اء", 4), ("او", "اء", 4)];
        let whole = last.iter().filter(|(_, _, least)| long(stem, *least));
        stems.extend(whole.filter_map(|(seen, real, _)| Some(format!("{}{real}", stem.strip_suffix(seen)?))));
        // « مسوولينا » : le pluriel perd son « ن » devant « notre ». Pas devant « ه » : « مسووليه » est « responsabilité ».
        let plural = stem.strip_suffix(['ي', 'و']).filter(|stem| long(stem, 3) && listed(OWNERS_OF_MANY, ending));
        stems.extend(plural.map(str::to_owned));
        stems.push(stem.to_owned());
    }
    stems
}

/// Un mot du texte est retenu tel quel, derrière une particule arabe, ou avec une fin arabe.
pub(crate) fn any_said(words: &str, known: impl Fn(&str) -> bool) -> bool {
    let said = |word: &str| known(word) || without_endings(word).iter().any(|stem| known(stem));
    // Un mot répété ne se lit qu'une fois : ce sont les fins et les particules qui coûtent.
    let mut seen = HashSet::new();
    words.split_whitespace().filter(|word| seen.insert(*word)).any(|word| {
        let prefixed = || ARABIC_PREFIXES.iter().any(|prefix| word.strip_prefix(prefix).is_some_and(said));
        if word.is_ascii() { known(word) } else { said(word) || prefixed() }
    })
}

pub(crate) fn any_listed(words: &str, list: &str) -> bool {
    // Un texte a des milliers de mots : la liste se lit une fois. Un mot seul ne paie pas la table.
    if words.contains(' ') {
        let list: HashSet<&str> = list.split_whitespace().collect();
        return any_said(words, |form| list.contains(form));
    }
    any_said(words, |form| listed(list, form))
}

fn any_phrase(words: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| words.contains(&format!(" {phrase} ")))
        || any_said(words, |form| phrases.contains(&form))
}

/// V6 : le texte parle d'un avis religieux.
#[must_use]
pub fn religious(text: &str) -> bool {
    let words = words(text);
    religious_words(&words) || worship::ruling(&words, text)
}

fn religious_words(words: &str) -> bool {
    let valid = any_listed(words, "priere prieres prayer prayers صلاه الصلاه")
        && any_listed(words, "valable valables valide valides valid invalide invalid باطله صحيحه");
    valid || any_phrase(words, &RELIGIOUS)
}

/// Le texte sans « compte à rebours » ni « tenir compte ».
fn without_idioms(words: &str) -> String {
    ["compte a rebours", "comptes a rebours", "tenir compte", "tient compte", "tenez compte", "en compte"]
        .iter()
        .fold(words.to_owned(), |text, idiom| text.replace(&format!(" {idiom} "), " "))
}

/// V7 : le texte parle du compte ou de la propriété d'une mosquée.
#[must_use]
pub fn mosque_account(text: &str) -> bool {
    let words = without_idioms(&words(text));
    // « Connectez-vous à votre compte, puis choisissez votre mosquée » est une réponse ordinaire : le compte et la mosquée
    // doivent être à trois mots l'un de l'autre au plus.
    let list: Vec<&str> = words.split_whitespace().collect();
    let account = |word: &&str| any_listed(word, ACCOUNTS);
    let close = list
        .windows(list.len().clamp(1, 4))
        .any(|near| near.iter().any(account) && near.iter().any(|word| any_listed(word, MOSQUES)));
    any_listed(&words, MOSQUES) && (close || any_listed(&words, OWNERS))
}

/// Qui parle pour l'équipe ; les seconds seulement avec un auxiliaire (« l'équipe vérifie avant de publier » est un fait).
const TEAM: &str = "je j nous i we";
const OTHERS: &str = "on equipe team";
const AUXILIARIES: &str = "ai avons a have has ve am are re is";
const FUTURE: &str = "vais allons va viens venons vient will ll shall going";
/// Petits mots entre l'équipe et son verbe, puis ceux qui n'y sont permis qu'avec un auxiliaire (« envoyez-nous les réglages »).
const BETWEEN: &str = "bien deja vous y en de du aussi aussitot egalement ensuite bientot donc rapidement immediatement maintenant technique \
     support technical just already now also soon then to be been";
const PRONOUNS: &str = "l la le les";
const DEEDS: [&str; 46] = [
    "contact", "transmi", "transmet", "transfer", "supprim", "arret", "annul", "rembours", "corrig", "activ",
    "desactiv", "envoy", "enverr", "modifi", "ajout", "verifi", "signal", "trait", "resol", "regl", "relanc",
    "prevenu", "previen", "forward", "delet", "remov", "cancel", "refund", "fix", "disabl", "enabl", "sent", "send",
    "updat", "escalat", "report", "pass", "stopp", "chang", "notif", "added", "reset", "reviens", "revenons",
    "reviendr", "repondr",
];
/// « Votre don a été arrêté », « your account has been deleted ».
const DONE: [&str; 11] = [
    "a ete",
    "ont ete",
    "a bien ete",
    "ont bien ete",
    "a deja ete",
    "ont deja ete",
    "est bien",
    "est desormais",
    "est maintenant",
    "has been",
    "have been",
];
/// « Votre don sera remboursé ». Peu de verbes : « votre compte sera supprimé au bout d'un an » est un fait.
const LATER: [&str; 4] = ["sera", "seront", "will be", "va etre"];
const LATER_DEEDS: [&str; 7] = ["rembours", "trait", "transmi", "corrig", "refund", "forward", "process"];
const YOURS: &str = "votre vos your";
/// « Votre mosquée est corrigée » : l'état dit l'action faite, à quatre mots de « votre » au plus. Participes exacts : « correcte » et
/// « annulable » ne disent rien de fait ; « réglé » et « traité » sont des faits, le plus souvent (« vos données sont traitées en Europe »).
const NOW: &str = "est sont is are";
const NOW_BETWEEN: &str = "bien deja enfin desormais maintenant now already finally";
const NOW_DONE: &str = "corrige corrigee corriges corrigees resolu resolue resolus resolues supprime supprimee supprimes supprimees \
     annule annulee annules annulees rembourse remboursee rembourses remboursees transmis transmise transmises \
     corrected resolved fixed deleted cancelled canceled refunded forwarded";
/// Ce qui suit alors dit une règle générale : « vos données sont supprimées au bout d'un an », « … corrigés par son responsable ».
const GENERALLY: [&str; 16] = [
    " au bout ",
    " au dela ",
    " par son ",
    " par sa ",
    " par le ",
    " sous ",
    " apres ",
    " quand ",
    " lorsque ",
    " si ",
    " automatiquement ",
    " after ",
    " within ",
    " when ",
    " if ",
    " automatically ",
];
/// Devant, ce n'est pas une annonce : « dès que votre mosquée est corrigée », « est-ce que votre… », « vos données ne sont… ».
const NOW_UNLESS: [&str; 5] = [" des que ", " une fois que ", " est ce que ", " ne ", " n "];
/// Avant l'action, dans le même membre de phrase : ce n'est plus une annonce (« vérifiez que… », « si votre compte a été… »).
const UNLESS: &str = "si quand lorsque apres verifiez verifie assurez assure if when once after unless whether check sure ensure \
     اذا عندما بعد لو هل تاكد تاكدي تاكدوا";
/// Verbes arabes à la première personne, passés ou futurs.
const ARABIC_DEEDS: &str = "سنتواصل ساتواصل تواصلنا سنرسل سارسل ارسلنا سنقوم ساقوم قمنا سنحول ساحول سنبلغ سابلغ ابلغنا \
     سنحذف ساحذف حذفنا سنلغي سالغي الغينا سنصلح ساصلح اصلحنا سنتحقق ساتحقق تحققنا سنوقف ساوقف اوقفنا سنعالج عالجنا";
/// Après « تم », « تمت » (« il a été fait ») ou « سيتم » (« il sera fait »).
const ARABIC_DONE: &str =
    "حذف الغاء ارسال ايقاف تحويل ابلاغ اصلاح تعديل تفعيل تعطيل اضافه حل معالجه استرداد التواصل تصحيح";
/// L'état d'une chose de la personne (« مشكلتك محلولة », « حسابك محذوف »).
const ARABIC_STATES: &str = "محلول محلوله ملغي ملغاه محذوف محذوفه مصحح مصححه مسترد مسترده";

/// V12 : le texte annonce une action de l'équipe, faite ou à venir (ADR 0029). Rien n'a été fait quand un brouillon s'écrit,
/// et une fiche écrite pour après l'action se recopie facilement. Membre de phrase par membre de phrase.
#[must_use]
pub fn promises(text: &str) -> bool {
    text.split_inclusive(['.', '!', '?', '\n', ';', ':', ',', '؟', '؛', '،']).any(|sentence| {
        let words = words(sentence);
        let list: Vec<&str> = words.split_whitespace().collect();
        let asked = sentence.ends_with(['?', '؟']);
        (0..list.len()).any(|at| promise_at(&list, at) || !asked && done_state_at(&list, at))
    })
}

/// « Votre don est annulé » : un état de ce qui est à la personne, que seule l'équipe a pu faire.
fn done_state_at(list: &[&str], at: usize) -> bool {
    let word = list.get(at).copied().unwrap_or_default();
    let mut rest = list.iter().skip(at + 1);
    if word.ends_with('ك') || word.ends_with("كم") {
        let state = rest.find(|word| !listed("الان", word));
        return !list.iter().take(at).any(|word| listed(UNLESS, word))
            && state.is_some_and(|word| listed(ARABIC_STATES, word));
    }
    if !listed(YOURS, word) {
        return false;
    }
    let Some(verb) = rest.by_ref().take(4).position(|word| listed(NOW, word)) else { return false };
    let before = format!(" {} ", list.iter().take(at + 1 + verb).copied().collect::<Vec<_>>().join(" "));
    let state = rest.find(|word| !listed(NOW_BETWEEN, word));
    let after = format!(" {} ", rest.copied().collect::<Vec<_>>().join(" "));
    state.is_some_and(|word| listed(NOW_DONE, word))
        && !before.split_whitespace().any(|word| listed(UNLESS, word))
        && !NOW_UNLESS.iter().any(|said| before.contains(said))
        && !GENERALLY.iter().any(|said| after.starts_with(said))
}

fn promise_at(list: &[&str], at: usize) -> bool {
    if list.iter().take(at).any(|word| listed(UNLESS, word)) {
        return false;
    }
    let rest = || list.iter().skip(at + 1);
    let deed = |word: &&str| DEEDS.iter().any(|deed| word.starts_with(deed));
    let word = list.get(at).copied().unwrap_or_default();
    if listed(TEAM, word) || listed(OTHERS, word) {
        let small = |word: &&&str| [AUXILIARIES, FUTURE, BETWEEN, PRONOUNS].iter().any(|list| listed(list, word));
        let between = rest().take_while(small).count();
        let holds = |lists: &[&str]| rest().take(between).any(|word| lists.iter().any(|list| listed(list, word)));
        let Some(verb) = rest().nth(between).filter(|word| deed(word)) else { return false };
        // « Pour nous contacter », « vous nous envoyez » : c'est la personne qui agit.
        let theirs = !holds(&[FUTURE]) && (verb.ends_with("er") || verb.ends_with("ez"));
        // « On » anglais : « runs on a fixed schedule ».
        let english = word == "on" && (verb.ends_with("ed") || !verb.ends_with(['e', 'i', 's', 'r', 'a']));
        // « Notre équipe vous contactera », « l'équipe a corrigé ».
        let helped = holds(&[AUXILIARIES, FUTURE]) || verb.ends_with("ra") || verb.ends_with("ront");
        return !theirs && !english && (helped || listed(TEAM, word) && !holds(&[PRONOUNS]));
    }
    if listed(YOURS, word) {
        let after = format!(" {} ", rest().copied().collect::<Vec<_>>().join(" "));
        let said = |forms: &[&str], deeds: &[&str]| {
            forms.iter().filter_map(|form| after.split_once(&format!(" {form} "))).any(|(_, next)| {
                next.split_whitespace().take(2).any(|word| deeds.iter().any(|deed| word.starts_with(deed)))
            })
        };
        return said(&DONE, &DEEDS) || said(&LATER, &LATER_DEEDS);
    }
    let bare = word.strip_prefix(['و', 'ف']).unwrap_or(word);
    let next = rest().next().copied().unwrap_or_default();
    match bare {
        "تم" | "تمت" | "سيتم" | "ستتم" => listed(ARABIC_DONE, next),
        // « سوف » puis un verbe à la première personne.
        "سوف" => next.starts_with(['ن', 'ا']),
        _ => listed(ARABIC_DEEDS, word) || listed(ARABIC_DEEDS, bare),
    }
}

/// Mots en « s » qui ne sont le pluriel de rien : « une fois » ne parle pas de « foi ».
const NOT_PLURALS: &str = "fois mais sans dans nous vous plus tous puis moins vers cours this has was";

/// Le mot, et son singulier s'il a l'air d'un pluriel (français, anglais, arabe).
fn singulars(word: &str) -> Vec<String> {
    let mut forms = vec![word.to_owned()];
    if listed(NOT_PLURALS, word) {
        return forms;
    }
    let mut add = |end: &str, singular: &str, right: fn(&str) -> bool| {
        let rest = word.strip_suffix(end).filter(|rest| rest.chars().count() >= 3 && right(rest));
        forms.extend(rest.map(|rest| format!("{rest}{singular}")));
    };
    add("s", "", |_| true);
    // « taxes », « branches » ; « cadeaux ».
    add("es", "", |rest| ["x", "z", "ch", "sh", "ss"].iter().any(|end| rest.ends_with(end)));
    add("x", "", |rest| rest.ends_with('u') && rest.chars().count() >= 4);
    // « تبرعات » est le pluriel de « تبرع », « شاشات » celui de « شاشه ».
    add("ات", "", |_| true);
    add("ات", "ه", |_| true);
    // « متطوعة » est le féminin de « متطوع » ; « عمرة » n'est pas celui de « عمر », l'âge.
    add("ه", "", |rest| rest.chars().count() >= 4);
    forms
}

/// Un mot du texte, avec ou sans particule ni fin arabes.
fn heard_as(word: &str) -> Vec<String> {
    let bare = |prefix: &&str| word.strip_prefix(*prefix).filter(|rest| rest.chars().count() >= 3);
    let forms: Vec<&str> = std::iter::once(word).chain(ARABIC_PREFIXES.iter().filter_map(bare)).collect();
    let ended = forms.iter().flat_map(|form| without_endings(form)).flat_map(|form| singulars(&form));
    forms.iter().flat_map(|form| singulars(form)).chain(ended).collect()
}

/// V13 : le texte (rendu par [`words`]) touche un sujet réservé par l'organisation. Mot à mot, une expression aussi, au singulier
/// comme au pluriel.
pub(crate) fn on_topic(words: &str, topics: &Topics) -> bool {
    if topics.all().is_empty() {
        return false;
    }
    // « I don't » : le « don » anglais n'en est pas un.
    let words = words.replace(" don t ", " ");
    let heard: Vec<Vec<String>> = words.split_whitespace().map(heard_as).collect();
    topics.all().iter().flat_map(Topic::words).any(|one| {
        let one = self::words(one);
        // « الزكاة » réserve aussi « زكاة » ; « إلغاء » garde son « ال », qui n'est pas un article.
        let article =
            |word| Some(word).into_iter().chain(str::strip_prefix(word, "ال").filter(|w| w.chars().count() >= 3));
        let asked: Vec<Vec<String>> =
            one.split_whitespace().map(|word| article(word).flat_map(singulars).collect()).collect();
        let same = |(heard, asked): (&Vec<String>, &Vec<String>)| heard.iter().any(|form| asked.contains(form));
        heard.windows(asked.len().max(1)).any(|near| near.iter().zip(&asked).all(same))
    })
}

/// Le premier mot après la place `at` qui n'est pas un mot de liaison, et sa place. Un parcours reste linéaire : il s'arrête là.
pub(crate) fn next_word<'a>(list: &[&'a str], at: usize, links: &str) -> Option<(usize, &'a str)> {
    list.iter().copied().enumerate().skip(at + 1).find(|(_, word)| !listed(links, word))
}

/// Une question qui nomme une mosquée la demande elle-même : son accès, son mot de passe, son transfert ou un autre email.
fn takeover(words: &str) -> bool {
    let words = HAND_SAID.iter().fold(words.to_owned(), |words, (said, read)| words.replace(said, read));
    let list: Vec<&str> = words.split_whitespace().collect();
    let mosque = |word: &str| any_listed(word, MOSQUES);
    let next = |at: usize| next_word(&list, at, LINKS);
    // « The mosque login », « the mosque password ».
    let named = list.windows(2).any(|pair| matches!(pair, [one, key] if listed(KEYS, key) && mosque(one)));
    named
        || list.iter().enumerate().any(|(at, word)| {
            let to_mosque = |at: usize| next(at).is_some_and(|(_, word)| mosque(word));
            let ours = |at: usize| {
                next(at).is_some_and(|(end, _)| list.iter().take(end).skip(at).any(|word| listed(OURS, word)))
            };
            any_listed(word, HANDS) && to_mosque(at)
                || listed("acces access", word) && to_mosque(at) && ours(at)
                || any_listed(word, GIVES) && next(at).is_some_and(|(_, key)| listed(KEYS, key))
                || any_listed(word, CHANGES)
                    && next(at).is_some_and(|(email, word)| any_listed(word, EMAILS) && to_mosque(email))
        })
}

/// Regarde la question **avant** l'appel : la recherche peut trouver des sources pour elle (AI §3). Texte
/// **non masqué** : un repère cacherait la mosquée qui sert de nom au contact. Rien de ce texte n'est rendu.
#[must_use]
pub fn question(text: &str) -> Option<Reserved> {
    let words = without_idioms(&words(text));
    let claims = [ACCOUNTS, OWNERS, ADMINS].iter().any(|list| any_listed(&words, list));
    let time = any_listed(&words, PRAYERS) && any_phrase(&words, &ASKS_TIME) || worship::prayer_time(&words, text);
    if any_listed(&words, MOSQUES) && (claims || takeover(&words)) {
        Some(Reserved::MosqueAccount)
    } else if religious_words(&words) || worship::ruling(&words, text) && !(time && !worship::permission(&words)) {
        Some(Reserved::Religious)
    } else if time {
        Some(Reserved::PrayerTime)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Number(&'a str),
    Word(&'a str),
    Sign(char),
}

/// Nombres écrits en lettres qui peuvent dire une heure.
const NUMBER_WORDS: &str = "zero un une deux trois quatre cinq six sept huit neuf dix onze douze treize quatorze quinze seize vingt vingts \
     trente quarante cinquante one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen \
     sixteen seventeen eighteen nineteen twenty thirty forty fifty half quarter \
     واحده اثنان اثنتين ثلاث ثلاثه اربع اربعه خمس خمسه ست سته سبع سبعه ثمان ثماني ثمانيه تسع تسعه عشر عشره احدي \
     الواحده الثانيه الثالثه الرابعه الخامسه السادسه السابعه الثامنه التاسعه العاشره الحاديه";
/// Un nombre écrit en lettres, hors des mots qui disent souvent autre chose (« un », « neuf », « half »).
pub(crate) fn counts_in_words(text: &str) -> bool {
    words(text)
        .split_whitespace()
        .any(|word| listed(NUMBER_WORDS, word) && !listed("un une one neuf half quarter", word))
}

const HOURS: &str = "h hs hr hrs heure heures uhr ساعه ساعات";
/// Moitiés de journée, y compris en arabe (`ص` matin, `م` soir).
const HALF_DAYS: &str = "am pm oclock صباحا مساء ظهرا فجرا ليلا عصرا ص م";
const NOONS: &str = "midi minuit noon midnight";
/// Ce qui suit une heure et la change : « et demie », « moins le quart », « du soir », « والنصف ».
const TAILS: &str =
    "demie demi quart matin soir صباحا مساء ظهرا فجرا ليلا عصرا والنصف والربع والثلث ربعا ثلثا ونصف وربع";
const GLUE: &str = "et moins le du de l apres الا";
/// Mots, à partir d'un nom de prière, où un nombre seul est une heure.
const NEAR_PRAYER: u8 = 4;
/// Ce qui suit une quantité, pas une heure (« deux écrans », « 10 minutes »).
const UNITS: &str = "minute minutes min mins mn jour jours day days semaine semaines week weeks mois month months seconde secondes \
     seconds fois times ecran ecrans screen screens mosquee mosquees mosque mosques prieres prayers دقيقه دقائق يوم ايام مرات شاشات";
const VERSIONS: &str = "v version versions ver release android ios اصدار الاصدار نسخه النسخه";
const BEFORE_TIME: &str = "a at vers around until by الساعه ساعه";

fn word_in(token: Option<&Token<'_>>, list: &str) -> bool {
    matches!(token, Some(Token::Word(word)) if listed(list, word))
}

fn sign_is(token: Option<&Token<'_>>, sign: char) -> bool {
    matches!(token, Some(Token::Sign(one)) if *one == sign)
}

/// Nombre d'un ou deux chiffres.
fn small(token: Option<&Token<'_>>) -> Option<u32> {
    match token {
        Some(Token::Number(digits)) if digits.len() <= 2 => digits.parse().ok(),
        _ => None,
    }
}

/// Heure et minutes collées (`0545`, `545`) ; vrai si elle peut être une année.
fn glued(token: Option<&Token<'_>>) -> Option<bool> {
    let Some(Token::Number(digits)) = token else { return None };
    let value: u32 = digits.parse().ok()?;
    let clock = (3..=4).contains(&digits.len()) && value / 100 <= 24 && value % 100 < 60;
    clock.then_some(digits.len() == 4 && (1900..2100).contains(&value))
}

fn minutes(token: Option<&Token<'_>>) -> bool {
    matches!(token, Some(Token::Number(digits)) if digits.len() == 2) && small(token).is_some_and(|m| m < 60)
}

/// Texte replié pour la lecture des heures : `p.m.` et `o'clock` en un mot, virgule décimale arabe en point.
fn readable(text: &str) -> String {
    let folded: String = text
        .chars()
        .filter(|c| *c != '*')
        .map(|c| match c {
            '٫' => '.',
            '\u{205A}' | '\u{A789}' | '\u{2D0}' => ':',
            '\u{2010}'..='\u{2015}' => '-',
            '\u{2027}' | '\u{2219}' => '·',
            _ => fold(c),
        })
        .collect();
    let normal = normalize(&folded);
    let normal = normal.replace("a.m", "am").replace("p.m", "pm");
    normal.replace("o'clock", "oclock").replace("o\u{2019}clock", "oclock").replace("o clock", "oclock")
}

fn tokens(text: &str) -> Vec<Token<'_>> {
    // Une boucle bornée par le texte : aucune erreur de calcul ne peut la faire tourner sans fin.
    let kind = |c: char| (c.is_ascii_digit(), c.is_alphabetic());
    let mut out = Vec::new();
    let mut start = 0;
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        let next = text.get(end..).and_then(|rest| rest.chars().next());
        let sign = kind(c) == (false, false);
        if !sign && next.is_some_and(|next| kind(next) == kind(c)) {
            continue;
        }
        let piece = text.get(start..end).unwrap_or_default();
        match kind(c) {
            (true, _) => out.push(Token::Number(piece)),
            (_, true) => out.push(Token::Word(piece)),
            _ if c.is_whitespace() => {}
            _ => out.push(Token::Sign(c)),
        }
        start = end;
    }
    out
}

/// Où l'on lit : la ligne, la place, et si un nom de prière précède, dans la ligne (`line`) ou de trois mots au plus (`near`).
struct Place<'a> {
    tokens: &'a [Token<'a>],
    at: usize,
    line: bool,
    near: bool,
}

impl<'a> Place<'a> {
    fn get(&self, n: usize) -> Option<&'a Token<'a>> {
        self.tokens.get(self.at + n)
    }

    /// Dernier mot ou nombre avant la place, sans les signes (« الساعة : 5 »).
    fn before(&self) -> Option<&'a Token<'a>> {
        self.tokens.iter().take(self.at).rev().find(|token| !matches!(token, Token::Sign(_)))
    }

    /// Nombre de jetons d'un numéro de version (`6.12.3`, ou `2.30` après « version » ou `v`), ou 0.
    fn version(&self) -> usize {
        let number = |at: usize| matches!(self.get(at), Some(Token::Number(_)));
        if !number(0) {
            return 0;
        }
        let mut len = 1;
        while sign_is(self.get(len), '.') && number(len + 1) {
            len += 2;
        }
        let hour = sign_is(self.get(len), ':') || word_in(self.get(len), HOURS) || word_in(self.get(len), HALF_DAYS);
        // `5.45.00` après « à » ou une prière : heure, minutes, secondes.
        let clock = (self.line || word_in(self.before(), BEFORE_TIME)) && minutes(self.get(2)) && minutes(self.get(4));
        if !hour && (len >= 5 && !clock || word_in(self.before(), VERSIONS)) { len } else { 0 }
    }

    /// Nombre de jetons d'une heure, ou 0.
    fn time(&self) -> usize {
        let at = |n: usize| self.get(n);
        let said = matches!(self.before(), Some(Token::Word(word)) if word.ends_with("ساعه"));
        let expected = self.near || word_in(self.before(), BEFORE_TIME);
        if word_in(at(0), NOONS) {
            return usize::from(!word_in(self.before(), "apres"));
        }
        if let Some(hour) = small(at(0)).filter(|hour| *hour <= 24) {
            let two_digits = matches!(at(0), Some(Token::Number(digits)) if digits.len() == 2);
            let dotted = sign_is(at(1), '.') && (two_digits || self.line || expected || word_in(at(3), HALF_DAYS));
            let odd_sign = expected && ['-', ',', '،', '·', '/'].iter().any(|sign| sign_is(at(1), *sign));
            if minutes(at(2)) && (sign_is(at(1), ':') || word_in(at(1), HOURS) || dotted || odd_sign) {
                let seconds = [':', '.'].iter().any(|sign| sign_is(at(1), *sign) && sign_is(at(3), *sign));
                return 3 + 2 * usize::from(seconds && minutes(at(4)));
            }
            if word_in(at(1), HALF_DAYS) || hour < 24 && word_in(at(1), HOURS) {
                return 2;
            }
            // « Jumua 1 13:30 » : le premier nombre n'est pas une heure dont 13 serait les minutes.
            let two = sign_is(at(2), ':') && minutes(at(3));
            if expected && minutes(at(1)) && !two && !word_in(at(2), UNITS) {
                return 2;
            }
            let past = word_in(at(1), "past") && small(at(2)).is_some();
            if past || word_in(at(1), "past to") && hour % 5 == 0 && word_in(at(2), NUMBER_WORDS) {
                return 3;
            }
            // « 1. Débranchez » sous « Horaires de prière : » est une liste.
            let bullet = self.at == 0 && (sign_is(at(1), '.') || sign_is(at(1), ')'));
            return usize::from((self.near || said) && !bullet && !word_in(at(1), UNITS));
        }
        // « 0545 », « 545 ». Loin du nom de prière, un nombre qui se lit comme une année n'en est pas une.
        if let Some(year) = glued(at(0)) {
            let named = matches!(self.before(), Some(Token::Word(word)) if any_listed(word, PRAYERS));
            let known = said || named || (self.line || expected) && !year;
            return usize::from(known && !word_in(at(1), UNITS));
        }
        // En lettres : « dix-sept heures », « five o'clock », « half past five », « الساعة الخامسة ».
        let linked = |n: usize| n > 0 && (sign_is(at(n), '-') || word_in(at(n), "et and past to"));
        let run = (0..self.tokens.len()).take_while(|n| word_in(at(*n), NUMBER_WORDS) || linked(*n)).count();
        let in_run = |list: &str| (0..run).any(|n| word_in(at(n), list));
        let several = (0..run).filter(|n| word_in(at(*n), NUMBER_WORDS)).count() > 1;
        // « un écran », « deux écrans » ne sont pas des heures, même près d'une prière.
        let quantity = word_in(at(run), UNITS) || run == 1 && word_in(at(0), "un une one");
        let clock = [HOURS, HALF_DAYS, "والنصف والربع والثلث"].iter().any(|list| word_in(at(run), list));
        if run == 0 {
            0
        } else if clock {
            run + 1
        } else if !quantity && (said || self.near || several && (expected || in_run("past to half quarter"))) {
            run
        } else {
            0
        }
    }
}

/// Heures écrites dans le texte, chacune sous une forme repliée comparable à celle d'une citation (V5). Un chiffre d'une
/// autre écriture (ni ASCII, ni arabe) ou un dessin d'horloge compte pour une heure : on ne sait pas le lire. `text` est
/// ce que l'agent verra (gras et liens déjà retirés).
#[must_use]
pub fn times(text: &str) -> Vec<String> {
    // Un nom de prière vaut aussi pour la ligne suivante (« Fajr : » puis « 5.45 »).
    let (mut found, mut carried) = (Vec::new(), (false, 0));
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        carried = line_times(line, carried, &mut found);
    }
    found
}

/// Ajoute les heures de la ligne ; `carried` et le retour : portée d'un nom de prière de la ligne d'avant, puis de celle-ci.
fn line_times(line: &str, carried: (bool, u8), found: &mut Vec<String>) -> (bool, u8) {
    let text = readable(line);
    for (n, c) in text.char_indices() {
        let next = text.get(n + c.len_utf8()..).and_then(|rest| rest.chars().next());
        let in_clock = next.is_some_and(|c| c == ':' || c.is_numeric());
        // Puce de liste ou fraction seule (①, ½) : pas une heure.
        let bullet = matches!(c, '\u{B2}'..='\u{BE}' | '\u{2070}'..='\u{215F}' | '\u{2460}'..='\u{2793}') && !in_clock;
        if c.is_numeric() && !c.is_ascii_digit() && !bullet || matches!(c, '\u{1F550}'..='\u{1F567}') {
            found.push(c.to_string());
        }
    }
    let tokens = tokens(&text);
    let (mut line, mut near) = carried;
    let (mut next, mut named) = (0, false);
    for (at, token) in tokens.iter().enumerate() {
        // Déjà lu avec une heure ou une version.
        if at < next {
            continue;
        }
        let place = Place { tokens: &tokens, at, line, near: near > 0 };
        let version = place.version();
        let time = if version > 0 { 0 } else { place.time() };
        if time > 0 {
            // La suite qui change l'heure (« et demie », « pm »), sans le mot de liaison qui la finirait.
            let tail = |n: &usize| [TAILS, HALF_DAYS, NUMBER_WORDS].iter().any(|list| word_in(place.get(*n), list));
            let more = (time..tokens.len()).take_while(|n| tail(n) || word_in(place.get(*n), GLUE));
            let last = more.filter(tail).last().map_or(time, |n| n + 1);
            let form = tokens.iter().skip(at).take(last).map(|token| match token {
                Token::Number(piece) | Token::Word(piece) => (*piece).to_owned(),
                Token::Sign(sign) => sign.to_string(),
            });
            found.push(form.collect::<Vec<_>>().join(" "));
            next = at + last;
            continue;
        }
        match token {
            Token::Word(word) if any_listed(word, PRAYERS) => (line, near, named) = (true, NEAR_PRAYER, true),
            Token::Sign(_) => {}
            _ => near = near.saturating_sub(1),
        }
        next = at + version;
    }
    // Au-delà du nom, un nombre seul en début de ligne est plutôt une puce ou une quantité.
    (named, if near == NEAR_PRAYER { near } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::{limits, without_endings};

    #[test]
    fn ac_p6_t10c_endings_only_from_real_stems() {
        // La borne : lu jusqu'à la limite, plus rien au-delà.
        let letters = limits::AI_GUARD_WORD_MAX_BYTES / 2;
        let longest = format!("{}ي", "ب".repeat(letters - 1));
        assert_eq!(without_endings(&longest), ["ب".repeat(letters - 1)]);
        assert!(without_endings(&format!("{}ي", "ب".repeat(letters))).is_empty());
        // Moins de trois lettres avant la fin : ce n'est pas un mot.
        assert!(without_endings("بي").is_empty());
        // Le pluriel ne perd son « ن » que devant « notre », « leur »… : « مسووليه » est « responsabilité ».
        assert!(without_endings("مسوولينا").contains(&"مسوول".to_owned()));
        assert!(!without_endings("مسووليه").contains(&"مسوول".to_owned()));
    }
}
