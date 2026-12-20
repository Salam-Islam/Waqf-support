//! Annonces par email aux membres de l'équipe (P5-T14e1, SECURITY §4 G5) : la liste fermée des annonces que le
//! travailleur sait envoyer. Le nom d'une annonce est celui de la charge utile de l'outbox (`notify_agent`,
//! champ `template`). Une annonce absente de cette liste reste en file, intacte, jusqu'au lot qui la traite (e2).

/// Une annonce, vue par une personne de l'équipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// Le rôle d'un compte a changé (sauf vers administrateur).
    RoleChanged,
    /// Un compte est devenu administrateur.
    AdminNamed,
    /// Des droits en plus ont été donnés ou retirés.
    RightsChanged,
    AccountDisabled,
    AccountEnabled,
    /// Une personne invitée a créé son compte.
    MemberJoined,
    /// Une personne invitée comme administrateur a créé son compte.
    AdminJoined,
    /// Un propriétaire a été nommé par une commande du serveur.
    OwnerNamed,
    OwnerRemoved,
}

impl Notice {
    pub const ALL: [Self; 9] = [
        Self::RoleChanged,
        Self::AdminNamed,
        Self::RightsChanged,
        Self::AccountDisabled,
        Self::AccountEnabled,
        Self::MemberJoined,
        Self::AdminJoined,
        Self::OwnerNamed,
        Self::OwnerRemoved,
    ];

    /// Nom dans la charge utile de l'outbox.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RoleChanged => "team_role_changed",
            Self::AdminNamed => "team_admin_named",
            Self::RightsChanged => "team_rights_changed",
            Self::AccountDisabled => "team_account_disabled",
            Self::AccountEnabled => "team_account_enabled",
            Self::MemberJoined => "team_member_joined",
            Self::AdminJoined => "team_admin_joined",
            Self::OwnerNamed => "owner_named",
            Self::OwnerRemoved => "owner_removed",
        }
    }

    /// `None` pour un nom hors de la liste (annonce d'un autre lot, ou charge utile abîmée).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|notice| notice.as_str() == name)
    }
}

/// À qui parle l'annonce : à la personne concernée (« votre rôle »), ou à un autre membre (« le rôle d'un membre »).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    Concerned,
    Team,
}

impl Reader {
    /// La personne qui lit est-elle celle dont parle l'annonce ? Une annonce sans personne concernée (charge utile
    /// sans `about`) parle à l'équipe.
    #[must_use]
    pub fn of(reader: &str, about: Option<&str>) -> Self {
        if about == Some(reader) { Self::Concerned } else { Self::Team }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_stay_distinct() {
        for notice in Notice::ALL {
            assert_eq!(Notice::parse(notice.as_str()), Some(notice));
        }
        assert_eq!(Notice::parse("agent_login"), None);
        assert_eq!(Notice::parse(""), None);
    }

    #[test]
    fn reader_is_concerned_only_about_themselves() {
        assert_eq!(Reader::of("a", Some("a")), Reader::Concerned);
        assert_eq!(Reader::of("a", Some("b")), Reader::Team);
        assert_eq!(Reader::of("a", None), Reader::Team);
    }
}
