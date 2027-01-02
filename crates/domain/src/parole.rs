//! Barre de parole (P1-T21d2, CIBLE §9) : un ordre tapé, ou dicté (P1-T25d), devient au plus UN geste déjà offert par
//! l'écran. L'interpréteur est sans IA : des tables de mots en français, en anglais et en arabe, cherchées mot à mot.
//! Il ne lit jamais le texte d'une demande : seule la phrase de l'agent lui parvient. Trois sortes d'ordres : aller ou
//! montrer (fait tout de suite), agir sur la demande (après « Valider »), préparer (une réponse type insérée en
//! pointillé). Déclencher (envoyer, mettre en ligne) est refusé : il reste au clavier ou à la souris (ADR 0021).
//! Dans le doute (deux ordres différents, ou aucun), rien : l'agent reformule ou ouvre la palette.
//! Depuis P1-T25a, le champ est sur tous les écrans : il ouvre aussi une page, un réglage ou une demande par son numéro,
//! cherche des demandes, et prépare le passage d'une demande à un collègue. La page visée refait son contrôle des droits.

use crate::conversation_number::ConversationNumber;
use crate::inbox::InboxView;
use crate::limits::{PAROLE_MAX_CHARS, PAROLE_MAX_WORDS, PAROLE_NAME_MAX_WORDS};

/// Un geste de la demande, désigné par le même identifiant que sa commande de la palette (`palette-action-<id>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    Reply,
    Assign,
    AssignMe,
    Snooze,
    Unsnooze,
    Resolve,
    Reopen,
    Priority,
    Language,
    Tag,
    Spam,
}

impl Gesture {
    /// Identifiant de la commande de la palette.
    pub fn palette_id(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::Assign => "assign",
            Self::AssignMe => "assign-me",
            Self::Snooze => "snooze",
            Self::Unsnooze => "unsnooze",
            Self::Resolve => "resolve",
            Self::Reopen => "reopen",
            Self::Priority => "priority",
            Self::Language => "language",
            Self::Tag => "tag",
            Self::Spam => "spam",
        }
    }

    /// Vrai pour un geste qui change la demande : il attend « Valider ». Les autres ne font que placer le curseur.
    pub fn changes_request(self) -> bool {
        matches!(self, Self::AssignMe | Self::Snooze | Self::Unsnooze | Self::Resolve | Self::Reopen | Self::Spam)
    }
}

/// Une page de l'outil, hors des vues de la liste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Search,
    Responses,
    Bot,
    HelpCenter,
    Team,
    Reports,
    Settings,
    Account,
}

impl Page {
    /// Adresse de la page.
    pub fn path(self) -> &'static str {
        match self {
            Self::Search => "/search",
            Self::Responses => "/responses",
            Self::Bot => "/bot",
            Self::HelpCenter => "/kb",
            Self::Team => "/admin/team",
            Self::Reports => "/reports",
            Self::Settings => "/admin",
            Self::Account => "/passkeys",
        }
    }
}

/// Ce que l'interpréteur a compris.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Aller à une vue de la liste.
    Go(InboxView),
    /// Un geste de la demande ouverte.
    Do(Gesture),
    /// Chercher une réponse type par ces mots (déjà repliés : minuscules, sans accents) et l'insérer en proposition.
    Prepare(String),
    /// Ouvrir une page.
    Open(Page),
    /// Chercher un réglage par ces mots (repliés).
    Setting(String),
    /// Chercher des demandes par ces mots, tels que tapés : une adresse ou `tag:…` y garde ses signes.
    Find(String),
    /// Ouvrir la demande de ce numéro ; `prefix` : celui tapé (« WS »), à comparer à celui de l'organisation.
    Show { prefix: Option<String>, number: ConversationNumber },
    /// Passer la demande ouverte au collègue de ce nom (replié) : l'écran le cherche parmi ceux qu'il propose déjà.
    Pass(String),
    /// Rendre la demande ouverte à l'équipe.
    PassToTeam,
    /// Écrire au contact ce que ces mots disent, tels que tapés : une proposition dans le champ de réponse (P1-T25c).
    Tell(String),
    /// Envoyer ou publier : refusé à la parole.
    Refused,
}

/// Rien de sûr : aucun ordre reconnu, deux ordres différents, ou une phrase trop longue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotUnderstood;

/// Repli d'une phrase pour la comparer aux tables : minuscules, accents latins et voyelles brèves arabes retirés,
/// formes de l'alif ramenées à « ا », tatwil retiré ; un accent tapé à part (é = e + U+0301, après un collage) est retiré
/// aussi ; tout ce qui n'est ni lettre ni chiffre sépare les mots.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' => 'i',
            'ô' | 'ö' | 'ó' | 'õ' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'ÿ' => 'y',
            'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
            '\u{0300}'..='\u{036F}' | '\u{0640}' | '\u{064B}'..='\u{065F}' | '\u{0670}' => continue,
            c if c.is_alphanumeric() => c,
            _ => ' ',
        };
        out.push(c);
    }
    out
}

/// Négations : « ce n'est pas un spam », « ne pas résoudre », « not spam » ne sont pas des ordres (relecture). « t » : la fin de « isn't »,
/// « can't », « won't », que l'apostrophe coupe ; « can » seul n'en est pas une (« can you resolve »).
const NEGATIONS: &[&str] = &[
    "pas", "ne", "n", "non", "jamais", "sans", "inutile", "not", "no", "never", "cannot", "without", "t", "dont",
    "don", "isnt", "cant", "wont", "لا", "ليس", "ليست", "لم", "لن", "غير", "بدون",
];

fn negates(words: &[&str]) -> bool {
    words.iter().any(|word| NEGATIONS.contains(word))
}

/// Vrai si la phrase porte une négation : « ce n'est pas un spam ».
pub fn negated(text: &str) -> bool {
    negates(&fold(text).split_whitespace().collect::<Vec<_>>())
}

/// Formules de politesse qui portent une négation sans rien nier, entre deux espaces.
const COURTESIES: &[&str] = &[
    " n hesitez pas ",
    " n hesite pas ",
    " ne vous inquietez pas ",
    " do not hesitate ",
    " don t hesitate ",
    " do not worry ",
    " don t worry ",
    " لا تتردد ",
    " لا تترددي ",
    " لا تترددوا ",
    " لا تقلق ",
    " لا تقلقوا ",
];

/// Vrai si un texte écrit nie quelque chose, formules de politesse mises à part : « N'hésitez pas à nous écrire » ne nie rien.
pub fn denies(text: &str) -> bool {
    let words = fold(text).split_whitespace().collect::<Vec<_>>().join(" ");
    let plain = COURTESIES.iter().fold(format!(" {words} "), |text, polite| text.replace(polite, " "));
    negated(&plain)
}

/// Petits mots retirés du titre d'une réponse cherchée : « insérer la réponse pour l'heure » cherche « heure ».
const STOP_WORDS: &[&str] = &[
    "la", "le", "les", "l", "un", "une", "de", "du", "des", "d", "pour", "sur", "the", "a", "an", "for", "about", "of",
];

/// Phrases qui déclenchent : jamais à la parole.
const TRIGGERS: &[&str] = &[
    "envoyer",
    "envoie",
    "envoyez",
    "expedier",
    "expedie",
    "publier",
    "publie",
    "mettre en ligne",
    "send",
    "publish",
    "ارسل",
    "ارسلها",
    "ارسله",
    "ابعث",
    "انشر",
];

/// Débuts de phrase qui cherchent une réponse type ; les mots qui suivent sont ceux de son titre.
const PREPARE: &[&str] = &[
    "reponse type",
    "reponse",
    "inserer",
    "insere",
    "macro",
    "canned response",
    "response",
    "insert",
    "رد جاهز",
    "رد نموذجي",
    "ادرج",
];

const VIEWS: &[(InboxView, &[&str])] = &[
    (InboxView::Mine, &["a moi", "mes demandes", "mine", "my requests", "لي", "طلباتي"]),
    (InboxView::Unassigned, &["libres", "libre", "non assignees", "free", "unassigned", "متاحة"]),
    (InboxView::Open, &["toutes", "all", "الكل"]),
    (InboxView::Pending, &["en attente", "pending"]),
    (InboxView::Snoozed, &["en pause", "paused", "snoozed"]),
    (InboxView::Resolved, &["resolues", "resolved"]),
    (InboxView::Spam, &["les spams"]),
    (InboxView::Mentions, &["mentions", "mes mentions", "tag me", "tagged me", "الاشارات"]),
];

const GESTURES: &[(Gesture, &[&str])] = &[
    (Gesture::Reply, &["repondre", "reponds", "ecrire", "reply", "write", "رد", "اكتب"]),
    (Gesture::Assign, &["assigner", "assigne", "attribuer", "assign", "اسند"]),
    (
        Gesture::AssignMe,
        &[
            "me l assigner",
            "m assigner",
            "assigner a moi",
            "assigne moi",
            "je prends",
            "assign to me",
            "assign me",
            "take it",
        ],
    ),
    (
        Gesture::Snooze,
        &[
            "reporter",
            "reporte",
            "plus tard",
            "mettre en pause",
            "mettre en attente",
            "pause",
            "snooze",
            "later",
            "اجل",
        ],
    ),
    (
        Gesture::Unsnooze,
        &["reprendre", "reprends", "reveiller", "reveille", "resume", "unsnooze", "wake", "استئناف", "استانف"],
    ),
    (Gesture::Resolve, &["resoudre", "resous", "resolve", "حل", "انهاء"]),
    (Gesture::Reopen, &["rouvrir", "reouvrir", "reopen", "اعد فتح"]),
    (Gesture::Priority, &["priorite", "prioritaire", "urgent", "urgente", "priority", "اولوية", "عاجل"]),
    (Gesture::Language, &["langue", "language", "لغة"]),
    (Gesture::Tag, &["etiquette", "etiqueter", "tag", "label", "وسم"]),
    (Gesture::Spam, &["spam", "classer en spam", "indesirable", "مزعج"]),
];

/// Débuts qui dictent ce qu'il faut répondre au contact.
const TELL: &[&str] = &[
    "dis lui",
    "dites lui",
    "reponds lui",
    "repondez lui",
    "ecris lui",
    "explique lui",
    "tell him",
    "tell her",
    "tell them",
    "let them know",
    "قل له",
    "قل لها",
    "اخبره",
    "اخبرها",
    "اكتب له",
    "اكتب لها",
];

/// Débuts qui dictent une question à lui poser : la phrase entière se garde, ce début dit que c'en est une.
const ASK: &[&str] = &["demande lui", "demandez lui", "ask him", "ask her", "ask them", "اساله", "اسالها"];

/// Mots qui suivent « résume » écrit sans accent : ce n'est pas l'anglais « resume ».
const AFTER_SUM_UP: &[&str] = &["moi", "nous", "la", "le", "les", "l", "ce", "cet", "cette", "ces"];

/// Débuts qui cherchent des demandes ; les mots qui suivent sont ceux de la recherche.
const FIND: &[&str] = &[
    "cherche",
    "chercher",
    "cherchez",
    "recherche",
    "rechercher",
    "trouve",
    "trouver",
    "search",
    "find",
    "ابحث",
    "بحث",
];

/// Débuts qui ouvrent quelque chose : retirés avant de lire le nom d'une page.
const OPENERS: &[&str] = &[
    "ouvre", "ouvrir", "ouvrez", "va", "aller", "montre", "montrer", "affiche", "afficher", "open", "go", "show",
    "افتح", "اذهب", "اعرض",
];

/// Petits mots entre « ouvre » et le nom de la page.
const LINKS: &[&str] = &["a", "au", "aux", "moi", "mes", "mon", "page", "to", "my", "me", "الى", "صفحة"];

/// Mots qui peuvent entourer un numéro de demande.
const REQUEST_WORDS: &[&str] = &["demande", "ticket", "numero", "no", "n", "request", "number", "طلب", "الطلب", "رقم"];

const SETTINGS: &[&str] = &[
    "reglage",
    "reglages",
    "parametre",
    "parametres",
    "configuration",
    "setting",
    "settings",
    "اعداد",
    "اعدادات",
    "الاعدادات",
];

/// Une page se reconnaît à son nom seul, jamais à un mot perdu dans une phrase.
const PAGES: &[(Page, &[&str])] = &[
    (Page::Responses, &["reponses", "reponses types", "canned responses", "responses", "الردود", "الردود النموذجية"]),
    (Page::Bot, &["bot", "robot", "البوت", "الروبوت"]),
    (
        Page::HelpCenter,
        &["aide", "centre aide", "articles", "help", "help center", "help centre", "مركز المساعدة", "المقالات"],
    ),
    (Page::Team, &["equipe", "team", "الفريق"]),
    (
        Page::Reports,
        &[
            "chiffres",
            "rapports",
            "statistiques",
            "reports",
            "statistics",
            "figures",
            "numbers",
            "الارقام",
            "التقارير",
            "الاحصائيات",
        ],
    ),
    (Page::Account, &["compte", "account", "حسابي"]),
];

/// Débuts qui passent la demande à quelqu'un, seulement suivis de « à » et d'un nom.
const PASS: &[&str] = &[
    "passe",
    "passer",
    "passez",
    "donne",
    "donner",
    "assigne",
    "assigner",
    "attribue",
    "attribuer",
    "transfere",
    "transferer",
    "confie",
    "confier",
    "pass",
    "assign",
    "give",
    "transfer",
    "اسند",
    "حول",
    "مرر",
    "احالة",
    "احل",
];
const PASS_BETWEEN: &[&str] =
    &["la", "le", "l", "cette", "ce", "demande", "ticket", "the", "this", "it", "request", "هذا", "هذه", "الطلب"];
/// « mets la demande en pause » : le verbe, les petits mots de `PASS_BETWEEN`, puis la mise en pause.
const PUT: &[&str] = &["mets", "met", "mettre", "mettez", "put", "ضع"];
const ASIDE: &[&str] = &["en pause", "en attente", "on hold", "on pause", "قيد الانتظار", "في الانتظار"];
/// Un jour ou une durée, que la mise en pause ne sait pas lire : elle prend la durée habituelle, et la barre le dit.
const TIMES: &[&str] = &[
    "aujourd",
    "demain",
    "nuit",
    "week",
    "weekend",
    "matin",
    "midi",
    "soir",
    "lundi",
    "mardi",
    "mercredi",
    "jeudi",
    "vendredi",
    "samedi",
    "dimanche",
    "minute",
    "minutes",
    "heure",
    "heures",
    "jour",
    "jours",
    "semaine",
    "semaines",
    "mois",
    "jusqu",
    "today",
    "tomorrow",
    "night",
    "tonight",
    "morning",
    "noon",
    "afternoon",
    "evening",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "hour",
    "hours",
    "day",
    "days",
    "weeks",
    "month",
    "months",
    "until",
    "janvier",
    "fevrier",
    "mars",
    "avril",
    "mai",
    "juin",
    "juillet",
    "aout",
    "septembre",
    "octobre",
    "novembre",
    "decembre",
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "اليوم",
    "الليلة",
    "غد",
    "الغد",
    "غدا",
    "صباحا",
    "مساء",
    "الاثنين",
    "الثلاثاء",
    "الاربعاء",
    "الخميس",
    "الجمعة",
    "السبت",
    "الاحد",
    "دقيقة",
    "دقائق",
    "ساعة",
    "ساعتين",
    "ساعات",
    "يوم",
    "يومين",
    "ايام",
    "اسبوع",
    "الاسبوع",
    "اسبوعين",
    "شهر",
    "الشهر",
    "حتى",
];
const PASS_TO: &[&str] = &["a", "au", "to", "الى"];
const MYSELF: &[&str] = &["moi", "me", "myself", "نفسي"];
const TEAM: &[&str] = &["equipe", "team", "tous", "everyone", "الفريق"];
/// Un nom suivi d'un autre ordre n'est pas un nom.
const AND: &[&str] = &["et", "puis", "ou", "and", "then", "or", "ثم", "او"];

/// Toutes les phrases des tables, pour vérifier qu'elles sont déjà repliées.
pub fn table_phrases() -> impl Iterator<Item = &'static str> {
    let views = VIEWS.iter().flat_map(|(_, p)| p.iter());
    let pages = PAGES.iter().flat_map(|(_, p)| p.iter());
    let words = [
        FIND,
        OPENERS,
        LINKS,
        REQUEST_WORDS,
        SETTINGS,
        PASS,
        PASS_BETWEEN,
        TELL,
        ASK,
        AFTER_SUM_UP,
        PUT,
        ASIDE,
        TIMES,
        PASS_TO,
        MYSELF,
        TEAM,
        AND,
    ];
    let words = words.into_iter().flatten().chain(pages);
    TRIGGERS.iter().chain(PREPARE).chain(views).chain(GESTURES.iter().flat_map(|(_, p)| p.iter())).chain(words).copied()
}

/// Toutes les places de `phrase` (mots séparés par une espace) dans `words`, mot entier par mot entier. Aucune boucle
/// ouverte : une place par fenêtre, au plus autant que de mots (un mutant qui bouclait a fait tomber la machine de CI).
fn spans(words: &[&str], phrase: &str) -> Vec<(usize, usize)> {
    let wanted: Vec<&str> = phrase.split(' ').collect();
    let n = wanted.len();
    words
        .windows(n)
        .enumerate()
        .filter(|(_, window)| *window == wanted.as_slice())
        .map(|(at, _)| (at, at + n))
        .collect()
}

/// Fin du plus long début de phrase qui cherche une réponse type, s'il y en a un.
fn prepare_prefix(words: &[&str]) -> Option<usize> {
    PREPARE.iter().filter_map(|p| spans(words, p).first().filter(|(start, _)| *start == 0).map(|(_, end)| *end)).max()
}

/// Les mots après « ouvre », « va à », « montre-moi »… ; tous les mots sans l'un d'eux.
fn after_opener<'a, 'b>(words: &'a [&'b str]) -> &'a [&'b str] {
    let opened = words.first().is_some_and(|word| OPENERS.contains(word));
    let skipped = |word: &&&str| OPENERS.contains(*word) || LINKS.contains(*word) || STOP_WORDS.contains(*word);
    let small = if opened { words.iter().take_while(skipped).count() } else { 0 };
    words.get(small..).unwrap_or_default()
}

/// Chiffres arabes et persans ramenés à 0 à 9.
fn latin_digit(c: char) -> char {
    let zero = match c {
        '٠'..='٩' => '٠',
        '۰'..='۹' => '۰',
        _ => return c,
    };
    u32::from(c).checked_sub(u32::from(zero)).and_then(|digit| char::from_digit(digit, 10)).unwrap_or(c)
}

/// « WS-1010 », « ouvre la demande 1010 » : rien d'autre qu'un numéro et des mots qui l'annoncent. Un nombre tout seul est un doute.
fn request_number(text: &str) -> Option<Order> {
    let text: String = text.chars().map(latin_digit).collect();
    let mut found = None;
    let mut announced = false;
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, '°' | '#')).filter(|token| !token.is_empty()) {
        let (head, digits) = token.rsplit_once('-').unwrap_or(("", token));
        let letters = head.chars().all(|c| c.is_ascii_alphabetic());
        if letters && !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            let read = digits.parse().ok().and_then(|n| ConversationNumber::new(n).ok())?;
            announced |= !head.is_empty();
            let prefix = (!head.is_empty()).then(|| head.to_owned());
            if found.replace(Order::Show { prefix, number: read }).is_some() {
                return None;
            }
            continue;
        }
        for word in fold(token).split_whitespace() {
            let known = OPENERS.contains(&word) || REQUEST_WORDS.contains(&word);
            announced |= known;
            if !known && !STOP_WORDS.contains(&word) && !LINKS.contains(&word) {
                return None;
            }
        }
    }
    found.filter(|_| announced)
}

/// Une page ou un réglage, nommé seul ou après « ouvre ».
fn page(words: &[&str]) -> Option<Order> {
    let own = |word: &&&str| matches!(**word, "mon" | "mes" | "my");
    let named: Vec<&str> = after_opener(words).iter().skip_while(own).copied().collect();
    let titled = |words: &[&str]| {
        let title: Vec<&str> = words.iter().copied().filter(|word| !STOP_WORDS.contains(word)).collect();
        if title.is_empty() { Order::Open(Page::Settings) } else { Order::Setting(title.join(" ")) }
    };
    match named.as_slice() {
        [first, rest @ ..] if SETTINGS.contains(first) => return Some(titled(rest)),
        [rest @ .., "settings" | "setting"] => return Some(titled(rest)),
        _ => {}
    }
    let name: Vec<&str> = named.iter().copied().filter(|word| !STOP_WORDS.contains(word)).collect();
    let name = name.join(" ");
    PAGES.iter().find(|(_, names)| names.contains(&name.as_str())).map(|(page, _)| Order::Open(*page))
}

/// « passe la demande à Sarah » : un verbe, « à », puis un nom. `None` : une autre forme (« assigner », « assigner à moi »).
fn pass(words: &[&str]) -> Option<Result<Order, NotUnderstood>> {
    let (verb, rest) = words.split_first()?;
    let between = rest.iter().take_while(|word| PASS_BETWEEN.contains(*word)).count();
    let (link, name) = rest.get(between..)?.split_first()?;
    if !PASS.contains(verb) || !PASS_TO.contains(link) {
        return None;
    }
    match name {
        [one] if MYSELF.contains(one) => return Some(Ok(Order::Do(Gesture::AssignMe))),
        several if several.iter().any(|word| MYSELF.contains(word)) => return None,
        _ => {}
    }
    let name: Vec<&str> = name.iter().copied().filter(|word| !STOP_WORDS.contains(word)).collect();
    Some(match name.as_slice() {
        [one] if TEAM.contains(one) => Ok(Order::PassToTeam),
        [] => Err(NotUnderstood),
        several if several.len() > PAROLE_NAME_MAX_WORDS || several.iter().any(|word| AND.contains(word)) => {
            Err(NotUnderstood)
        }
        several => Ok(Order::Pass(several.join(" "))),
    })
}

/// Place de « mets la demande en pause » en tête de phrase.
fn put_aside(words: &[&str]) -> Option<(usize, usize)> {
    let (_, rest) = words.split_first().filter(|(verb, _)| PUT.contains(*verb))?;
    let start = 1 + rest.iter().take_while(|word| PASS_BETWEEN.contains(*word)).count();
    ASIDE.iter().flat_map(|aside| spans(words, aside)).find(|(at, _)| *at == start).map(|(_, end)| (0, end))
}

/// « cherche horaires de Lyon » : les mots tels que tapés, sans les petits mots de tête ; aucun : la page de recherche.
fn find(text: &str, words: &[&str]) -> Option<Order> {
    if !words.first().is_some_and(|word| FIND.contains(word)) {
        return None;
    }
    let small = |token: &&str| {
        let folded = fold(token);
        folded
            .split_whitespace()
            .all(|word| STOP_WORDS.contains(&word) || matches!(word, "demandes" | "requests" | "عن"))
    };
    // « cherche:horaires » : le signe collé au verbe vaut une espace.
    let text = text.trim_start();
    let sign = |c: char| c.is_whitespace() || c.is_ascii_punctuation() || c == '،';
    let rest = text.split_once(sign).map_or_default(|(_, rest)| rest);
    let sought: Vec<&str> = rest.split_whitespace().skip_while(small).collect();
    Some(if sought.is_empty() { Order::Open(Page::Search) } else { Order::Find(sought.join(" ")) })
}

/// « dis-lui que c'est réparé » : « c'est réparé », tel que tapé. `None` : la phrase ne commence pas ainsi, ou rien n'est dicté
/// (« réponds-lui » place le curseur dans la réponse).
fn tell(text: &str, words: &[&str]) -> Option<Order> {
    if asks_words(words) {
        return Some(Order::Tell(text.trim().to_owned()));
    }
    let start = TELL.iter().map(|p| p.split(' ').collect::<Vec<_>>()).find(|p| words.starts_with(p))?;
    let mut left = start.len();
    let mut rest = text.trim_start();
    // Un mot tapé peut en faire deux une fois replié (« dis-lui »).
    for _ in 0..start.len() {
        if left == 0 {
            break;
        }
        let (token, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        left = left.checked_sub(fold(token).split_whitespace().count())?;
        rest = after.trim_start();
    }
    let (first, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let said = match fold(first).as_str() {
        "que" | "that" => after,
        _ => ["qu'", "qu’"].iter().find_map(|that| rest.strip_prefix(that)).unwrap_or(rest),
    };
    let said = said.trim();
    (!fold(said).trim().is_empty()).then(|| Order::Tell(said.to_owned()))
}

/// Vrai si la phrase dictée lui pose une question (« demande-lui le modèle de son téléphone »).
pub fn asks(text: &str) -> bool {
    asks_words(&fold(text).split_whitespace().collect::<Vec<_>>())
}

fn asks_words(words: &[&str]) -> bool {
    ASK.iter().any(|ask| spans(words, ask).iter().any(|(start, end)| *start == 0 && *end < words.len()))
}

/// « résume » en français, avec son accent ou suivi d'un mot français.
fn sums_up(text: &str, words: &[&str]) -> bool {
    text.to_lowercase().contains("résume")
        || words.windows(2).any(|pair| matches!(pair, ["resume", next] if AFTER_SUM_UP.contains(next)))
}

/// Vrai si la phrase nomme un jour ou une durée (« mets en pause demain »).
pub fn names_a_time(text: &str) -> bool {
    fold(text).split_whitespace().any(|word| TIMES.contains(&word))
}

/// Interprète la phrase de l'agent. Ordre de lecture : un numéro de demande ; une réponse type nommée en tête de phrase ; puis un mot qui
/// déclenche, n'importe où (refus) ; une page, un réglage, un collègue ; puis les vues et les gestes, où la plus longue phrase reconnue l'emporte sur
/// celles qu'elle recouvre (« assigner à moi » n'est pas la vue « à moi ») ; deux ordres différents restent un doute.
pub fn interpret(text: &str) -> Result<Order, NotUnderstood> {
    if text.chars().count() > PAROLE_MAX_CHARS {
        return Err(NotUnderstood);
    }
    let folded = fold(text);
    let words: Vec<&str> = folded.split_whitespace().collect();
    // Avant tout le reste : « dis-lui que je l'envoie demain » n'envoie rien, c'est ce qu'il faut écrire.
    if let Some(order) = tell(text, &words) {
        return Ok(order);
    }
    let triggers = || TRIGGERS.iter().any(|t| !spans(&words, t).is_empty());
    // Trop longue pour les tables, mais « envoie » y reste refusé : le modèle ne la lira pas (`parole_menu`).
    if words.is_empty() || words.len() > PAROLE_MAX_WORDS {
        return if triggers() { Ok(Order::Refused) } else { Err(NotUnderstood) };
    }
    if let Some(order) = request_number(text) {
        return Ok(order);
    }
    if let Some(order) = find(text, &words) {
        return Ok(order);
    }
    // Le plus long début reconnu : « réponse type » seul n'a pas de titre, ce n'est pas la réponse « type ».
    if let Some(end) = prepare_prefix(&words) {
        let mut title: Vec<&str> =
            words.get(end..).unwrap_or_default().iter().copied().filter(|w| !STOP_WORDS.contains(w)).collect();
        // « insérer la réponse type colis » : le second début (« réponse type ») n'est pas un mot du titre.
        for _ in 0..PAROLE_MAX_WORDS {
            let Some(end) = prepare_prefix(&title) else { break };
            title.drain(..end);
        }
        return if title.is_empty() { Err(NotUnderstood) } else { Ok(Order::Prepare(title.join(" "))) };
    }
    if triggers() {
        return Ok(Order::Refused);
    }
    // Un résumé se demande par son bouton : ce mot sortirait la demande de pause.
    if sums_up(text, &words) {
        return Err(NotUnderstood);
    }
    if !negates(&words) {
        if let Some(order) = page(&words) {
            return Ok(order);
        }
        if let Some(order) = pass(&words) {
            return order;
        }
    }
    let views = VIEWS.iter().flat_map(|(v, p)| p.iter().map(|p| (*p, Order::Go(*v))));
    let gestures = GESTURES.iter().flat_map(|(g, p)| p.iter().map(|p| (*p, Order::Do(*g))));
    let mut found: Vec<((usize, usize), Order)> = Vec::new();
    for (phrase, order) in views.chain(gestures) {
        found.extend(spans(&words, phrase).into_iter().map(|span| (span, order.clone())));
    }
    found.extend(put_aside(&words).map(|span| (span, Order::Do(Gesture::Snooze))));
    // La plus longue d'abord ; une phrase recouverte par une phrase déjà retenue est écartée.
    found.sort_by_key(|((start, end), _)| std::cmp::Reverse(end - start));
    let mut kept: Vec<((usize, usize), Order)> = Vec::new();
    for (span, order) in found {
        if kept.iter().all(|((s, e), _)| span.1 <= *s || span.0 >= *e) {
            kept.push((span, order));
        }
    }
    // Une négation hors des phrases reconnues (« non assignées » en est une) : rien.
    let negated = words
        .iter()
        .enumerate()
        .any(|(at, word)| NEGATIONS.contains(word) && kept.iter().all(|((s, e), _)| at < *s || at >= *e));
    if negated {
        return Err(NotUnderstood);
    }
    let first = kept.first().map(|(_, order)| order.clone()).ok_or(NotUnderstood)?;
    // « mets le bot en pause » ne demande pas la liste des demandes en pause.
    if matches!(first, Order::Go(_)) && words.first().is_some_and(|verb| PUT.contains(verb)) {
        return Err(NotUnderstood);
    }
    // « résous la demande 1010 » : le geste irait à la demande ouverte, peut-être une autre.
    let numbered = matches!(first, Order::Do(_)) && words.iter().any(|word| word.contains(char::is_numeric));
    if !numbered && kept.iter().all(|(_, order)| *order == first) { Ok(first) } else { Err(NotUnderstood) }
}
