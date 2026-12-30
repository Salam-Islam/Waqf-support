//! Annonces par email aux membres de l'équipe (P5-T14e1, SECURITY §4 G5) : la liste fermée des annonces que le
//! travailleur sait envoyer. Le nom d'une annonce est celui de la charge utile de l'outbox (`notify_agent`,
//! champ `template`). Une annonce absente de cette liste n'est jamais réservée. P5-T14e2 ajoute les alertes de sécurité
//! d'un compte (F-AUTH-6) et les annonces du bot.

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
    /// Un administrateur a fermé toutes les sessions d'un compte (P2-T21b).
    SessionsClosed,
    /// Une personne invitée a créé son compte.
    MemberJoined,
    /// Une personne invitée comme administrateur a créé son compte.
    AdminJoined,
    /// Un propriétaire a été nommé par une commande du serveur.
    OwnerNamed,
    OwnerRemoved,
    /// L'accès d'un compte a été remis à zéro par une commande du serveur (`app agent-reset`).
    AccessReset,
    /// Alertes de sécurité d'un compte, envoyées à lui seul (F-AUTH-6).
    Login,
    PasskeyAdded,
    PasskeyRemoved,
    RecoveryCodeUsed,
    RecoveryCodesRenewed,
    SessionsRevoked,
    /// Annonces du bot, aux administrateurs et propriétaires actifs (BOT §6 et §9).
    BotPublished,
    BotRolledBack,
    BotStopped,
    BotResumed,
    BotRestored,
    BotLoadRefused,
    /// Les protections de la mise en ligne ont été changées, ou un assouplissement annulé (P5-T17).
    BotRulesChanged,
    /// La liste des liens permis a changé (P2-T37c).
    AllowedLinksChanged,
    /// Le service d'IA extérieur, sa clé ou ce qui l'autorise a changé (P6-T11e), aux administrateurs et propriétaires actifs.
    AiServiceChanged,
    /// Le tableau des droits de chaque rôle a changé (P2-T39), aux administrateurs et propriétaires actifs.
    RoleRightsChanged,
    /// Une boîte mail a été ajoutée ou changée à l'écran (P2-T38c).
    MailboxChanged,
    /// Une note interne nomme l'agent (P1-T10c), à lui seul.
    Mentioned,
    /// Une demande lui est assignée par quelqu'un d'autre (P1-T10c), à lui seul.
    Assigned,
    /// Une réponse de la demande a échoué pour de bon (P2-T31) : à son auteur, sinon à l'agent assigné, à lui seul.
    ReplyFailed,
    /// Le délai de première réponse d'une demande approche (P2-T12a) : à l'agent assigné, à lui seul.
    SlaWarning,
    /// Le résumé quotidien d'un agent (P2-T12d) : ses mentions et assignations du jour, à lui seul.
    Digest,
    /// Des articles du centre d'aide attendent leur relecture (P4-T5, F-KB-3), aux administrateurs et propriétaires.
    ArticlesToReview,
    /// Un propriétaire a demandé une copie de toutes les données (P2-T13d), aux administrateurs et propriétaires actifs.
    AllDataRequested,
    /// Une version plus récente de l'application attend (P2-T52b), aux propriétaires actifs, une fois par version.
    UpdateWaiting,
    /// De même, et elle corrige une faille.
    SecurityUpdateWaiting,
}

impl Notice {
    pub const ALL: [Self; 37] = [
        Self::RoleChanged,
        Self::AdminNamed,
        Self::RightsChanged,
        Self::AccountDisabled,
        Self::AccountEnabled,
        Self::SessionsClosed,
        Self::MemberJoined,
        Self::AdminJoined,
        Self::OwnerNamed,
        Self::OwnerRemoved,
        Self::AccessReset,
        Self::Login,
        Self::PasskeyAdded,
        Self::PasskeyRemoved,
        Self::RecoveryCodeUsed,
        Self::RecoveryCodesRenewed,
        Self::SessionsRevoked,
        Self::BotPublished,
        Self::BotRolledBack,
        Self::BotStopped,
        Self::BotResumed,
        Self::BotRestored,
        Self::BotLoadRefused,
        Self::BotRulesChanged,
        Self::AllowedLinksChanged,
        Self::AiServiceChanged,
        Self::RoleRightsChanged,
        Self::MailboxChanged,
        Self::Mentioned,
        Self::Assigned,
        Self::ReplyFailed,
        Self::SlaWarning,
        Self::Digest,
        Self::ArticlesToReview,
        Self::AllDataRequested,
        Self::UpdateWaiting,
        Self::SecurityUpdateWaiting,
    ];

    /// Annonces d'une demande (P1-T10c, P2-T31, P2-T12a) : seul l'agent qu'elles visent les lit, et seulement tant que son compte est
    /// actif. La charge utile porte le numéro de la demande.
    pub const ABOUT_CONVERSATION: [Self; 4] = [Self::Mentioned, Self::Assigned, Self::ReplyFailed, Self::SlaWarning];

    /// Annonces lues par leur seul agent, encore actif et pas lecteur, et retenues par ses heures calmes : celles d'une demande,
    /// et le résumé qui en réunit.
    pub const FOR_AGENT: [Self; 5] =
        [Self::Mentioned, Self::Assigned, Self::ReplyFailed, Self::SlaWarning, Self::Digest];

    /// Celles que le résumé quotidien réunit (P2-T12d). Une réponse en échec ou un délai proche demande d'agir : jamais réunis.
    /// Gardées au moins `NOTICE_LATE_AFTER` (revérifiées à l'envoi). Après une longue panne, tout avis de demande est réuni.
    pub const GROUPED: [Self; 2] = [Self::Mentioned, Self::Assigned];

    /// Nom dans la charge utile de l'outbox.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RoleChanged => "team_role_changed",
            Self::AdminNamed => "team_admin_named",
            Self::RightsChanged => "team_rights_changed",
            Self::AccountDisabled => "team_account_disabled",
            Self::AccountEnabled => "team_account_enabled",
            Self::SessionsClosed => "team_sessions_closed",
            Self::MemberJoined => "team_member_joined",
            Self::AdminJoined => "team_admin_joined",
            Self::OwnerNamed => "owner_named",
            Self::OwnerRemoved => "owner_removed",
            Self::AccessReset => "agent_access_reset",
            Self::Login => "agent_login",
            Self::PasskeyAdded => "agent_passkey_added",
            Self::PasskeyRemoved => "agent_passkey_removed",
            Self::RecoveryCodeUsed => "agent_recovery_code",
            Self::RecoveryCodesRenewed => "agent_recovery_codes_renewed",
            Self::SessionsRevoked => "agent_sessions_revoked",
            Self::BotPublished => "bot_published",
            Self::BotRolledBack => "bot_rolled_back",
            Self::BotStopped => "bot_stopped",
            Self::BotResumed => "bot_resumed",
            Self::BotRestored => "bot_restored",
            Self::BotLoadRefused => "bot_load_refused",
            Self::BotRulesChanged => "bot_rules_changed",
            Self::AllowedLinksChanged => "allowed_links_changed",
            Self::AiServiceChanged => "ai_service_changed",
            Self::RoleRightsChanged => "role_rights_changed",
            Self::MailboxChanged => "mailbox_changed",
            Self::Mentioned => "conversation_mentioned",
            Self::Assigned => "conversation_assigned",
            Self::ReplyFailed => "conversation_reply_failed",
            Self::SlaWarning => "conversation_sla_warning",
            Self::Digest => "conversation_digest",
            Self::ArticlesToReview => "kb_review_due",
            Self::AllDataRequested => "data_export_requested",
            Self::UpdateWaiting => "update_waiting",
            Self::SecurityUpdateWaiting => "update_security_waiting",
        }
    }

    /// `None` pour un nom hors de la liste (annonce d'un autre lot, ou charge utile abîmée).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|notice| notice.as_str() == name)
    }
}

/// Le lien que porte l'email : où voir ce qui a changé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// L'outil (`/`).
    Tool,
    /// La page de l'équipe (`/admin/team`), pour qui la gère.
    Team,
    /// Les clés d'accès du compte (`/passkeys`).
    Keys,
    /// Aucun lien : le compte vient d'être désactivé, il ne peut plus se connecter.
    None,
    /// La page de la demande (`/c/<numéro>`), numéro tiré de la charge utile.
    Conversation,
    /// La page de chaque demande du résumé.
    Conversations,
    /// Les articles du centre d'aide (`/kb`).
    HelpCenter,
    /// Les protections du bot, dans les réglages (`/admin/settings#bot`).
    BotRules,
    /// Les liens permis (`/admin/links`).
    AllowedLinks,
    /// L'intelligence artificielle, dans les réglages (`/admin/ai`).
    Ai,
    /// Les mises à jour, dans les réglages (`/admin/updates`).
    Updates,
    /// Les boîtes mail (`/admin/mailboxes`).
    Mailboxes,
}

impl Notice {
    /// Le lien pour ce lecteur. La personne concernée n'a pas forcément accès à la page de l'équipe. Une alerte du
    /// compte parle toujours du compte qui la lit (une ligne mise en file avant `about` est lue comme « équipe ») :
    /// toujours le lien de ses passkeys.
    #[must_use]
    pub fn link(self, reader: Reader) -> Link {
        match (self, reader) {
            (Self::Mentioned | Self::Assigned | Self::ReplyFailed | Self::SlaWarning, _) => Link::Conversation,
            (Self::Digest, _) => Link::Conversations,
            (Self::ArticlesToReview, _) => Link::HelpCenter,
            (Self::BotRulesChanged, _) => Link::BotRules,
            (Self::AllowedLinksChanged, _) => Link::AllowedLinks,
            (Self::AiServiceChanged, _) => Link::Ai,
            (Self::UpdateWaiting | Self::SecurityUpdateWaiting, _) => Link::Updates,
            (Self::MailboxChanged, _) => Link::Mailboxes,
            (Self::AccountDisabled, Reader::Concerned) => Link::None,
            (
                Self::Login
                | Self::PasskeyAdded
                | Self::PasskeyRemoved
                | Self::RecoveryCodeUsed
                | Self::RecoveryCodesRenewed
                | Self::SessionsRevoked,
                _,
            ) => Link::Keys,
            (
                Self::BotPublished
                | Self::BotRolledBack
                | Self::BotStopped
                | Self::BotResumed
                | Self::BotRestored
                | Self::BotLoadRefused
                | Self::RoleRightsChanged
                | Self::AllDataRequested,
                _,
            )
            | (
                Self::RoleChanged
                | Self::AdminNamed
                | Self::RightsChanged
                | Self::AccountEnabled
                | Self::SessionsClosed
                | Self::MemberJoined
                | Self::AdminJoined
                | Self::OwnerNamed
                | Self::OwnerRemoved
                | Self::AccessReset,
                Reader::Concerned,
            ) => Link::Tool,
            (
                Self::RoleChanged
                | Self::AdminNamed
                | Self::RightsChanged
                | Self::AccountDisabled
                | Self::AccountEnabled
                | Self::SessionsClosed
                | Self::MemberJoined
                | Self::AdminJoined
                | Self::OwnerNamed
                | Self::OwnerRemoved
                | Self::AccessReset,
                Reader::Team,
            ) => Link::Team,
        }
    }
}

/// Les avis qu'un agent refuse par email (F-NOTIF-2) : parmi `Notice::ABOUT_CONVERSATION` seulement, les alertes de
/// sécurité ne se règlent pas. On garde les refus : un futur type d'avis est reçu tant qu'on ne le décoche pas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MutedNotices(Vec<Notice>);

impl MutedNotices {
    /// Les refus tels qu'ils sont gardés. `None` : un nom inconnu, ou d'une annonce qui ne se refuse pas.
    #[must_use]
    pub fn parse<'a>(muted: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let named = Self::requests(muted)?;
        Some(Self(Notice::ABOUT_CONVERSATION.into_iter().filter(|notice| named.contains(notice)).collect()))
    }

    /// Les refus d'après les cases restées cochées : tout avis de demande absent de `received`. Même refus que `parse`.
    #[must_use]
    pub fn all_but<'a>(received: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let named = Self::requests(received)?;
        Some(Self(Notice::ABOUT_CONVERSATION.into_iter().filter(|notice| !named.contains(notice)).collect()))
    }

    fn requests<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<Vec<Notice>> {
        names.into_iter().map(|name| Notice::ABOUT_CONVERSATION.into_iter().find(|n| n.as_str() == name)).collect()
    }

    #[must_use]
    pub fn contains(&self, notice: Notice) -> bool {
        self.0.contains(&notice)
    }

    /// Les noms à garder, sans doublon, dans l'ordre de `ABOUT_CONVERSATION`.
    #[must_use]
    pub fn names(&self) -> Vec<&'static str> {
        self.0.iter().map(|notice| notice.as_str()).collect()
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
        assert_eq!(Notice::parse("bot_deleted"), None);
        assert_eq!(Notice::parse(""), None);
    }

    #[test]
    fn ac_p2_t12_only_request_notices_can_be_muted() {
        let all = Notice::ABOUT_CONVERSATION.map(Notice::as_str);
        assert_eq!(MutedNotices::parse([]), Some(MutedNotices::default()));
        assert_eq!(MutedNotices::all_but(all), Some(MutedNotices::default()));
        assert_eq!(MutedNotices::all_but([]).map(|m| m.names()), Some(all.to_vec()));
        let muted = MutedNotices::parse(["conversation_sla_warning", "conversation_assigned", "conversation_assigned"]);
        let muted = muted.unwrap_or_default();
        assert_eq!(muted.names(), ["conversation_assigned", "conversation_sla_warning"]);
        assert!(muted.contains(Notice::Assigned) && !muted.contains(Notice::Mentioned));
        let kept = MutedNotices::all_but(["conversation_mentioned", "conversation_reply_failed"]);
        assert_eq!(kept, Some(muted));
        for refused in ["conversation_digest", "agent_login", "team_role_changed", "bot_stopped", "inconnu", ""] {
            assert_eq!(MutedNotices::parse([refused]), None, "{refused}");
            assert_eq!(MutedNotices::all_but(["conversation_assigned", refused]), None, "{refused}");
        }
    }

    #[test]
    fn link_follows_reader_and_kind() {
        assert_eq!(Notice::RoleChanged.link(Reader::Team), Link::Team);
        assert_eq!(Notice::RoleChanged.link(Reader::Concerned), Link::Tool);
        assert_eq!(Notice::AccountDisabled.link(Reader::Concerned), Link::None);
        assert_eq!(Notice::AccountDisabled.link(Reader::Team), Link::Team);
        for notice in Notice::ABOUT_CONVERSATION {
            assert_eq!(notice.link(Reader::Concerned), Link::Conversation);
            assert_eq!(notice.link(Reader::Team), Link::Conversation);
        }
        assert_eq!(Notice::Digest.link(Reader::Concerned), Link::Conversations);
        assert_eq!(Notice::Login.link(Reader::Concerned), Link::Keys);
        assert_eq!(Notice::SessionsRevoked.link(Reader::Concerned), Link::Keys);
        assert_eq!(Notice::Login.link(Reader::Team), Link::Keys);
        assert_eq!(Notice::BotStopped.link(Reader::Team), Link::Tool);
        assert_eq!(Notice::BotRulesChanged.link(Reader::Team), Link::BotRules);
        assert_eq!(Notice::AllowedLinksChanged.link(Reader::Team), Link::AllowedLinks);
        assert_eq!(Notice::AiServiceChanged.link(Reader::Team), Link::Ai);
        assert_eq!(Notice::UpdateWaiting.link(Reader::Team), Link::Updates);
        assert_eq!(Notice::MailboxChanged.link(Reader::Team), Link::Mailboxes);
        assert_eq!(Notice::BotLoadRefused.link(Reader::Concerned), Link::Tool);
    }

    #[test]
    fn reader_is_concerned_only_about_themselves() {
        assert_eq!(Reader::of("a", Some("a")), Reader::Concerned);
        assert_eq!(Reader::of("a", Some("b")), Reader::Team);
        assert_eq!(Reader::of("a", None), Reader::Team);
    }
}
