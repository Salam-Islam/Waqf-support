//! Moteur du parcours du bot (P5-T1c, BOT §3 et §9) : écrans, boutons et écran suivant, sans texte. Un seul moteur :
//! la table d'écrans compilée ici sert l'aperçu de l'éditeur comme le bouton public, qui la suit sans règle propre.
//!
//! Les boutons fixes sont ajoutés par le moteur : « Écrire à l'équipe » est sur tout écran sauf le formulaire lui-même,
//! et toute marche en avant atteint une réponse ou le formulaire en deux clics (preuve K10). Le moteur travaille sur
//! la forme du plan (`Node`), une liste sans texte qui suit l'ordre du plan : chaque sujet appartient au thème qui le
//! précède. Après « C'est réglé », un écran de fin propose « Retour au début » et « Écrire à l'équipe ».

use crate::bot::TopicId;

/// Sorte d'une ligne du plan vue par le moteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Theme,
    Answer,
    /// Sujet dont la réponse n'est pas choisie : il mène au formulaire (un plan « prêt » n'en a pas).
    Unanswered,
    Team,
}

/// Une ligne du plan sans texte : thème ou sujet (l'accueil n'en est pas une). Champs privés : une liste de `Node`
/// ne s'obtient que d'un plan bien formé, par `Outline::nodes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    pub(crate) id: TopicId,
    pub(crate) kind: NodeKind,
}

impl Node {
    pub fn id(&self) -> TopicId {
        self.id
    }
    pub fn kind(&self) -> NodeKind {
        self.kind
    }
}

/// D'où vient le visiteur qui arrive au formulaire : sert à remplir la demande et à compter « Je ne sais pas » à part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Home,
    Theme(TopicId),
    /// Clic sur un sujet « équipe » ou dont la réponse n'est pas choisie.
    Topic(TopicId),
    /// « Écrire à l'équipe » après avoir lu la réponse.
    Answer(TopicId),
    /// « Écrire à l'équipe » après « C'est réglé ».
    Solved(TopicId),
    /// « Je ne sais pas », depuis l'accueil (`None`) ou depuis un thème, gardé.
    DontKnow(Option<TopicId>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Welcome,
    Theme(TopicId),
    Answer(TopicId),
    /// Après « C'est réglé » sur une réponse.
    Solved(TopicId),
    /// Le formulaire de contact : aucun bouton du bot.
    Team(Origin),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Theme(TopicId),
    Topic(TopicId),
    DontKnow,
    Back,
    WriteTeam,
    Solved,
    Restart,
}

fn kind_of(nodes: &[Node], id: TopicId) -> Option<NodeKind> {
    nodes.iter().find(|n| n.id == id).map(|n| n.kind)
}

/// Thème qui précède le sujet `id` dans le plan.
fn theme_of(nodes: &[Node], id: TopicId) -> Option<TopicId> {
    let at = nodes.iter().position(|n| n.id == id)?;
    nodes.iter().take(at).rev().find(|n| n.kind == NodeKind::Theme).map(|n| n.id)
}

/// Vrai si l'écran montre ce bouton. Sans allocation : c'est la fonction que la preuve K10 explore.
pub fn offers(nodes: &[Node], screen: Screen, button: Button) -> bool {
    let is = |id: TopicId, kind: NodeKind| kind_of(nodes, id) == Some(kind);
    match (screen, button) {
        (Screen::Welcome, Button::DontKnow | Button::WriteTeam) => true,
        (Screen::Theme(t), Button::Topic(x)) => {
            is(t, NodeKind::Theme) && !is(x, NodeKind::Theme) && theme_of(nodes, x) == Some(t)
        }
        (Screen::Welcome, Button::Theme(t))
        | (Screen::Theme(t), Button::DontKnow | Button::Back | Button::WriteTeam) => is(t, NodeKind::Theme),
        (Screen::Answer(x), Button::Solved | Button::WriteTeam | Button::Restart)
        | (Screen::Solved(x), Button::WriteTeam | Button::Restart) => is(x, NodeKind::Answer),
        _ => false,
    }
}

/// Écran suivant, `None` si l'écran ne montre pas ce bouton. Ne panique jamais et ne sort jamais du plan.
pub fn step(nodes: &[Node], screen: Screen, button: Button) -> Option<Screen> {
    if !offers(nodes, screen, button) {
        return None;
    }
    let next = match (screen, button) {
        (_, Button::Theme(t)) => Screen::Theme(t),
        (_, Button::Topic(x)) if kind_of(nodes, x) == Some(NodeKind::Answer) => Screen::Answer(x),
        (_, Button::Topic(x)) => Screen::Team(Origin::Topic(x)),
        (Screen::Answer(x), Button::WriteTeam) => Screen::Team(Origin::Answer(x)),
        (Screen::Solved(x), Button::WriteTeam) => Screen::Team(Origin::Solved(x)),
        (Screen::Theme(t), Button::DontKnow) => Screen::Team(Origin::DontKnow(Some(t))),
        (_, Button::DontKnow) => Screen::Team(Origin::DontKnow(None)),
        (Screen::Theme(t), Button::WriteTeam) => Screen::Team(Origin::Theme(t)),
        (_, Button::WriteTeam) => Screen::Team(Origin::Home),
        (Screen::Answer(x), Button::Solved) => Screen::Solved(x),
        _ => Screen::Welcome,
    };
    Some(next)
}

/// Boutons d'un écran, dans l'ordre d'affichage (BOT §3) : ceux du plan, puis les boutons fixes.
pub fn buttons(nodes: &[Node], screen: Screen) -> Vec<Button> {
    let content: Vec<Button> = match screen {
        Screen::Welcome => nodes.iter().filter(|n| n.kind == NodeKind::Theme).map(|n| Button::Theme(n.id)).collect(),
        Screen::Theme(_) => nodes.iter().map(|n| Button::Topic(n.id)).collect(),
        _ => Vec::new(),
    };
    let fixed = [Button::DontKnow, Button::Back, Button::Solved, Button::WriteTeam, Button::Restart];
    content.into_iter().chain(fixed).filter(|b| offers(nodes, screen, *b)).collect()
}

/// Une ligne de la table d'écrans : l'écran, puis chaque bouton avec l'écran où il mène.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub screen: Screen,
    pub buttons: Vec<(Button, Screen)>,
}

/// Table d'écrans d'un plan : tout écran atteignable depuis l'accueil, une ligne chacun, dans l'ordre du plan
/// (accueil, puis chaque thème, ses réponses et ses écrans de fin, puis les formulaires). Taille bornée par le plan.
pub fn compile(nodes: &[Node]) -> Vec<Row> {
    let mut screens = vec![Screen::Welcome];
    let mut forms = vec![Screen::Team(Origin::Home), Screen::Team(Origin::DontKnow(None))];
    for node in nodes {
        match node.kind {
            NodeKind::Theme => {
                screens.push(Screen::Theme(node.id));
                forms.push(Screen::Team(Origin::Theme(node.id)));
                forms.push(Screen::Team(Origin::DontKnow(Some(node.id))));
            }
            NodeKind::Answer => {
                screens.push(Screen::Answer(node.id));
                screens.push(Screen::Solved(node.id));
                forms.push(Screen::Team(Origin::Answer(node.id)));
                forms.push(Screen::Team(Origin::Solved(node.id)));
            }
            NodeKind::Unanswered | NodeKind::Team => forms.push(Screen::Team(Origin::Topic(node.id))),
        }
    }
    screens.extend(forms);
    let row = |screen: Screen| Row {
        screen,
        buttons: buttons(nodes, screen).into_iter().filter_map(|b| step(nodes, screen, b).map(|s| (b, s))).collect(),
    };
    screens.into_iter().map(row).collect()
}
