//! Menu fermé des ordres qu'un modèle peut proposer quand les tables de mots n'ont rien reconnu (P1-T25b). Le modèle rend un numéro de ce
//! menu, rien d'autre : ni texte, ni nom, ni adresse. Ce qu'il choisit attend toujours « Valider ».

use crate::inbox::InboxView;
use crate::limits::PAROLE_MAX_CHARS;
use crate::parole::{Gesture, Order, Page, negated};

/// Pourquoi le modèle n'a rien lu : la phrase reste dans le champ. Des mots fermés, sans contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// L'IA est éteinte, ou son modèle n'est pas sur ce serveur.
    Off,
    /// Le budget du jour est dépensé.
    Budget,
    /// Une autre phrase est en cours de lecture.
    Busy,
    /// Le modèle ne répond pas, ou pas comme demandé.
    Failed,
    /// Ce qu'il fallait écrire, ou ce qu'il a écrit, n'est pas pour lui : heure, avis religieux, sujet réservé, lien, chiffre nouveau (P1-T25c).
    Refused,
}

const VIEWS: &[(InboxView, &str)] = &[
    (InboxView::Mine, "voir mes demandes : celles que je suis, mon travail, ce que j'ai à faire"),
    (InboxView::Unassigned, "voir la liste des demandes libres, que personne n'a prises"),
    (InboxView::Open, "voir toutes les demandes ouvertes, tout ce qui n'est pas fini"),
    (InboxView::Pending, "voir la liste des demandes en attente d'une réponse du contact"),
    (InboxView::Snoozed, "voir la liste des demandes mises en pause"),
    (InboxView::Resolved, "voir la liste des demandes résolues"),
    (InboxView::Spam, "voir la liste des indésirables (spams)"),
    (InboxView::Mentions, "voir les demandes où un collègue me mentionne"),
];

const PAGES: &[(Page, &str)] = &[
    (Page::Search, "ouvrir la page pour chercher des demandes"),
    (Page::Responses, "ouvrir la page des réponses types : textes tout prêts, modèles, à lire ou à corriger"),
    (Page::Bot, "ouvrir l'éditeur du bot"),
    (Page::HelpCenter, "ouvrir les articles du centre d'aide"),
    (Page::Team, "ouvrir la page de l'équipe : inviter ou retirer un collègue, changer un rôle"),
    (Page::Reports, "ouvrir les chiffres et statistiques de l'équipe"),
    (Page::Settings, "ouvrir les réglages de l'outil : logo, couleur, horaires de l'équipe, délais, boîtes mail"),
    (Page::Account, "ouvrir mon compte : clés d'accès, sessions, sécurité"),
];

const GESTURES: &[(Gesture, &str)] = &[
    (Gesture::Reply, "sur la demande affichée : écrire une réponse au contact"),
    (Gesture::Assign, "sur la demande affichée : la passer à un collègue précis, à choisir"),
    (Gesture::AssignMe, "sur la demande affichée : me l'attribuer, je m'en occupe moi-même"),
    (
        Gesture::Snooze,
        "sur la demande affichée : la mettre en pause, la revoir plus tard, demain ou la semaine prochaine",
    ),
    (Gesture::Unsnooze, "sur la demande affichée : la sortir de pause maintenant"),
    (Gesture::Resolve, "sur la demande affichée : la marquer résolue, terminée"),
    (Gesture::Reopen, "sur la demande affichée : la rouvrir"),
    (Gesture::Priority, "sur la demande affichée : changer sa priorité, elle est urgente ou ne peut pas attendre"),
    (Gesture::Language, "sur la demande affichée : changer sa langue, la personne parle ou écrit une autre langue"),
    (Gesture::Tag, "sur la demande affichée : lui mettre une étiquette, la ranger dans un thème"),
    (Gesture::Spam, "sur la demande affichée : la classer en indésirable (spam)"),
];

/// Les ordres possibles pour cette phrase, et leur description pour le modèle. Vide : phrase vide ou trop longue, pas d'appel. Une
/// phrase qui porte un nombre peut viser une autre demande que celle affichée, et une négation dit peut-être de ne pas le faire : aucun
/// geste ne leur est proposé.
pub fn menu(phrase: &str) -> Vec<(Order, &'static str)> {
    if phrase.trim().is_empty() || phrase.chars().count() > PAROLE_MAX_CHARS {
        return Vec::new();
    }
    let views = VIEWS.iter().map(|(view, line)| (Order::Go(*view), *line));
    let pages = PAGES.iter().map(|(page, line)| (Order::Open(*page), *line));
    let gestures = GESTURES.iter().map(|(gesture, line)| (Order::Do(*gesture), *line));
    let team = (
        Order::PassToTeam,
        "sur la demande affichée : la rendre à l'équipe, je n'ai plus le temps, un autre peut la prendre",
    );
    let unsure = phrase.contains(char::is_numeric) || negated(phrase);
    let on_request = gestures.chain([team]).filter(|_| !unsure);
    views.chain(pages).chain(on_request).collect()
}
