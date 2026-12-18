//! Rôle d'un agent (SPEC §0). Les noms sont ceux de l'énumération SQL `agent_role` (`DATA_MODEL.md`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Admin,
    Agent,
    KbEditor,
    Viewer,
    /// Propriétaire (ADR 0020). Absent de `ALL` et de `parse` tant que la base ne connaît pas la valeur (P5-T14b) :
    /// aucun compte lu en base ne peut l'avoir d'ici là.
    Owner,
}

impl Role {
    /// Rôles de l'énumération SQL, dans son ordre.
    pub const ALL: [Role; 4] = [Role::Admin, Role::Agent, Role::KbEditor, Role::Viewer];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Agent => "agent",
            Role::KbEditor => "kb_editor",
            Role::Viewer => "viewer",
            Role::Owner => "owner",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|role| role.as_str() == name)
    }
}
