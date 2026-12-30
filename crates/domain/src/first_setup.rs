//! Première mise en route (P2-T42a, SPEC F-ADMIN-6) : cinq étapes, chacune réglée sur sa page normale. Une étape est faite
//! quand les réglages le montrent ; le guide ne garde que celles que le propriétaire a passées, et s'il l'a fermé.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Nom de l'outil.
    Name,
    /// Seul ou en équipe.
    Profile,
    Languages,
    /// Boîte mail et email d'essai.
    Mailbox,
    /// Formulaire de contact.
    Form,
}

impl Step {
    /// Dans l'ordre du guide.
    pub const ALL: [Self; 5] = [Self::Name, Self::Profile, Self::Languages, Self::Mailbox, Self::Form];

    /// Valeur du formulaire et de la base.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Profile => "profile",
            Self::Languages => "languages",
            Self::Mailbox => "mailbox",
            Self::Form => "form",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|step| step.as_str() == text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Done,
    Passed,
    Todo,
}

/// Où en est le guide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub done: Vec<Step>,
    pub passed: Vec<Step>,
    /// Fermé par le propriétaire : il n'est plus montré, même si un réglage est défait plus tard.
    pub ended: bool,
}

impl Progress {
    /// Une étape faite l'est même si elle avait été passée.
    #[must_use]
    pub fn standing(&self, step: Step) -> Standing {
        if self.done.contains(&step) {
            Standing::Done
        } else if self.passed.contains(&step) {
            Standing::Passed
        } else {
            Standing::Todo
        }
    }

    fn todo(&self) -> impl Iterator<Item = Step> {
        Step::ALL.into_iter().filter(|step| self.standing(*step) == Standing::Todo)
    }

    /// La première étape ni faite ni passée ; aucune une fois le guide fermé.
    #[must_use]
    pub fn current(&self) -> Option<Step> {
        self.todo().next().filter(|_| !self.ended)
    }

    /// Étapes qui restent ; `None` : guide fermé.
    #[must_use]
    pub fn left(&self) -> Option<usize> {
        (!self.ended).then(|| self.todo().count())
    }
}
