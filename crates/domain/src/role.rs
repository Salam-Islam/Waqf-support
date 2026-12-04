//! Rôle d'un agent (SPEC §0). Les noms sont ceux de l'énumération SQL `agent_role` (`DATA_MODEL.md`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Admin,
    Agent,
    KbEditor,
    Viewer,
}

impl Role {
    /// Tous les rôles, dans l'ordre de l'énumération SQL.
    pub const ALL: [Role; 4] = [Role::Admin, Role::Agent, Role::KbEditor, Role::Viewer];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Agent => "agent",
            Role::KbEditor => "kb_editor",
            Role::Viewer => "viewer",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|role| role.as_str() == name)
    }
}
