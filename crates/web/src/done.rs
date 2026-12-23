//! Bandeau « fait » (P1-T22f, DIRECTION §2) : après un geste qui clôt ou transmet une demande, la page reste sur elle ; à
//! la place du champ, elle dit ce qui est fait, offre un geste pour revenir dessus, puis « Continuer ici » ou « Demande suivante ».
//! Le geste et la suivante sont dans l'adresse (`fait`, `suite`), relus par des tables fermées. L'état lu en base décide :
//! un bandeau qui ne correspond plus à la demande (rouverte par un collègue, réponse du contact) ne s'affiche pas.

use domain::{ConversationNumber, ConversationPrefix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gesture {
    Resolved,
    Paused,
    Spam,
    /// Passée à un collègue, nommé par `vers` dans l'adresse.
    Passed,
    /// Remise dans Libres.
    Freed,
}

impl Gesture {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Resolved => "resolve",
            Self::Paused => "snooze",
            Self::Spam => "spam",
            Self::Passed => "assign",
            Self::Freed => "free",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Resolved, Self::Paused, Self::Spam, Self::Passed, Self::Freed].into_iter().find(|g| g.as_str() == text)
    }

    /// Le geste que dit une valeur acceptée du formulaire de statut (« snooze-1h » est une pause) ; les autres (rouvrir,
    /// reprendre, pas un spam) laissent travailler sur la demande : pas de bandeau.
    pub(crate) fn of_status(value: &str) -> Option<Self> {
        match value {
            "resolve" => Some(Self::Resolved),
            "spam" => Some(Self::Spam),
            _ if value.starts_with("snooze") => Some(Self::Paused),
            _ => None,
        }
    }
}

/// Ce que la page affiche à la place du champ.
pub(crate) struct Done {
    pub(crate) text: &'static str,
    /// À qui la demande est passée ; personne si elle est remise à l'équipe.
    pub(crate) name: Option<String>,
    /// Geste pour revenir dessus : (route, valeur, libellé). Absent si l'agent n'en a pas le droit.
    pub(crate) undo: Option<(&'static str, String, &'static str)>,
    pub(crate) next: Option<String>,
}

/// Lit `fait` et `suite` dans l'adresse, et ne garde le bandeau que si la demande est bien dans l'état annoncé.
/// `offered` : les actions de statut offertes à cet agent.
pub(crate) fn read(
    query: &str,
    prefix: &ConversationPrefix,
    current: &str,
    status: &str,
    assignee: Option<(&str, &str)>,
    me: &str,
    offered: &[(&'static str, &'static str)],
) -> Option<Done> {
    let one = |name: &str| url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == name).map(|(_, v)| v);
    let gesture = Gesture::parse(&one("fait")?)?;
    let next = one("suite")
        .and_then(|text| ConversationNumber::parse(&text, prefix).ok())
        .map(|number| number.to_text(prefix))
        .filter(|number| number != current);
    let undo_status = |value: &'static str| {
        let (_, label) = offered.iter().find(|(offer, _)| *offer == value)?;
        Some(("status", value.to_owned(), *label))
    };
    let take_back = ("assign", me.to_owned(), "triage-assign-me");
    let (text, name, undo) = match (gesture, status, assignee) {
        (Gesture::Resolved, "resolved", _) => ("done-resolved", None, undo_status("reopen")),
        (Gesture::Paused, "snoozed", _) => ("done-paused", None, undo_status("unsnooze")),
        (Gesture::Spam, "spam", _) => ("done-spam", None, undo_status("not-spam")),
        (Gesture::Passed, _, Some((id, name))) if id != me && one("vers")? == id => {
            ("done-passed", Some(name.to_owned()), Some(take_back))
        }
        (Gesture::Freed, _, None) => ("done-freed", None, Some(take_back)),
        _ => return None,
    };
    Some(Done { text, name, undo, next })
}
