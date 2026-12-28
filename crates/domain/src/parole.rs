//! Barre de parole (P1-T21d2, CIBLE §9) : un ordre tapé, plus tard dicté, devient au plus UN geste déjà offert par
//! l'écran. L'interpréteur est sans IA : des tables de mots en français, en anglais et en arabe, cherchées mot à mot.
//! Il ne lit jamais le texte d'une demande : seule la phrase de l'agent lui parvient. Trois sortes d'ordres : aller ou
//! montrer (fait tout de suite), agir sur la demande (après « Valider »), préparer (une réponse type insérée en
//! pointillé). Déclencher (envoyer, mettre en ligne) est refusé : il reste au clavier ou à la souris (ADR 0021 proposé).
//! Dans le doute (deux ordres différents, ou aucun), rien : l'agent reformule ou ouvre la palette.

use crate::inbox::InboxView;
use crate::limits::{PAROLE_MAX_CHARS, PAROLE_MAX_WORDS};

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

/// Ce que l'interpréteur a compris.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Aller à une vue de la liste.
    Go(InboxView),
    /// Un geste de la demande ouverte.
    Do(Gesture),
    /// Chercher une réponse type par ces mots (déjà repliés : minuscules, sans accents) et l'insérer en proposition.
    Prepare(String),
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

/// Négations : « ce n'est pas un spam », « ne pas résoudre », « not spam » ne sont pas des ordres (relecture).
const NEGATIONS: &[&str] = &["pas", "ne", "n", "non", "not", "no", "dont", "don", "لا", "ليس", "لم"];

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
    "publier",
    "publie",
    "mettre en ligne",
    "send",
    "publish",
    "ارسل",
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
    (InboxView::Mentions, &["mentions", "mes mentions", "الاشارات"]),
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

/// Toutes les phrases des tables, pour vérifier qu'elles sont déjà repliées.
pub fn table_phrases() -> impl Iterator<Item = &'static str> {
    let views = VIEWS.iter().flat_map(|(_, p)| p.iter());
    TRIGGERS.iter().chain(PREPARE).chain(views).chain(GESTURES.iter().flat_map(|(_, p)| p.iter())).copied()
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

/// Interprète la phrase de l'agent. Ordre de lecture : une réponse type nommée en tête de phrase ; puis un mot qui
/// déclenche, n'importe où (refus) ; puis les vues et les gestes, où la plus longue phrase reconnue l'emporte sur
/// celles qu'elle recouvre (« assigner à moi » n'est pas la vue « à moi ») ; deux ordres différents restent un doute.
pub fn interpret(text: &str) -> Result<Order, NotUnderstood> {
    if text.chars().count() > PAROLE_MAX_CHARS {
        return Err(NotUnderstood);
    }
    let folded = fold(text);
    let words: Vec<&str> = folded.split_whitespace().collect();
    if words.is_empty() || words.len() > PAROLE_MAX_WORDS {
        return Err(NotUnderstood);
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
    if TRIGGERS.iter().any(|t| !spans(&words, t).is_empty()) {
        return Ok(Order::Refused);
    }
    let views = VIEWS.iter().flat_map(|(v, p)| p.iter().map(|p| (*p, Order::Go(*v))));
    let gestures = GESTURES.iter().flat_map(|(g, p)| p.iter().map(|p| (*p, Order::Do(*g))));
    let mut found: Vec<((usize, usize), Order)> = Vec::new();
    for (phrase, order) in views.chain(gestures) {
        found.extend(spans(&words, phrase).into_iter().map(|span| (span, order.clone())));
    }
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
    if kept.iter().all(|(_, order)| *order == first) { Ok(first) } else { Err(NotUnderstood) }
}
