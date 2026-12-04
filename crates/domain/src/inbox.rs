//! Vues de l'inbox (SPEC F-INBOX-1, P1-T8a) et texte reçu affiché sur une ligne, sans contrôle bidirectionnel.

/// *En retard (SLA)* arrivera avec les SLA (P1-T12, décision D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxView {
    Unassigned,
    Mine,
    Pending,
    Open,
    Resolved,
    Spam,
    Sensitive,
}

impl InboxView {
    pub const ALL: [Self; 7] =
        [Self::Unassigned, Self::Mine, Self::Pending, Self::Open, Self::Resolved, Self::Spam, Self::Sensitive];

    /// Nom dans l'URL (`?view=`) et dans la requête SQL.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::Mine => "mine",
            Self::Pending => "pending",
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Spam => "spam",
            Self::Sensitive => "sensitive",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.as_str() == input)
    }
}

/// Retire les contrôles bidirectionnels (U+202A à U+202E, U+2066 à U+2069) d'un texte reçu (sujet, nom, adresse) :
/// il ne peut plus retourner l'affichage de ce qui l'entoure. Les autres caractères de contrôle deviennent des espaces.
#[must_use]
pub fn neutralize_bidi(text: &str) -> String {
    let text = text.chars().filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'));
    text.map(|c| if c.is_control() { ' ' } else { c }).collect()
}
