//! Actions d'une macro (P1-T12e, SPEC F-MACRO-1) : poser des étiquettes, assigner, changer le statut. Liste fermée :
//! une action se lit depuis sa forme stockée (chaînes) et n'existe que si elle y est permise. Elles ne s'appliquent
//! qu'à l'envoi de la réponse, par les commandes ordinaires de la demande (`decide`), comme dans Intercom.

use crate::ids::{AgentId, TagId};
use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResponseActionsError {
    #[error("étiquette illisible")]
    Tag,
    #[error("trop d'étiquettes")]
    TooManyTags,
    #[error("assignation inconnue")]
    Assign,
    #[error("statut inconnu")]
    Status,
}

/// À qui assigner : l'agent qui envoie (« me »), ou un agent nommé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroAssign {
    Me,
    Agent(AgentId),
}

/// Statut après l'envoi : résolue, ou reportée d'un des délais de l'interface (`SNOOZE_CHOICES_SECS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroStatus {
    Resolve,
    Snooze { secs: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroActions {
    tags: Vec<TagId>,
    assign: Option<MacroAssign>,
    status: Option<MacroStatus>,
}

impl MacroActions {
    pub fn none() -> Self {
        Self { tags: Vec::new(), assign: None, status: None }
    }

    /// Forme stockée : identifiants d'étiquettes, `me` ou un identifiant d'agent, `resolve` ou `snooze:<secondes>`.
    pub fn parse(tags: &[&str], assign: Option<&str>, status: Option<&str>) -> Result<Self, ResponseActionsError> {
        let mut unique = Vec::new();
        for tag in tags {
            let tag = TagId::parse(tag).map_err(|_| ResponseActionsError::Tag)?;
            if !unique.contains(&tag) {
                if unique.len() >= limits::RESPONSE_ACTION_TAGS_MAX {
                    return Err(ResponseActionsError::TooManyTags);
                }
                unique.push(tag);
            }
        }
        let assign = match assign {
            None => None,
            Some("me") => Some(MacroAssign::Me),
            Some(id) => Some(MacroAssign::Agent(AgentId::parse(id).map_err(|_| ResponseActionsError::Assign)?)),
        };
        let status = match status {
            None => None,
            Some("resolve") => Some(MacroStatus::Resolve),
            Some(other) => {
                let secs = other.strip_prefix("snooze:").and_then(|s| s.parse::<u64>().ok());
                let secs =
                    secs.filter(|s| limits::SNOOZE_CHOICES_SECS.contains(s)).ok_or(ResponseActionsError::Status)?;
                Some(MacroStatus::Snooze { secs })
            }
        };
        Ok(Self { tags: unique, assign, status })
    }

    pub fn tags(&self) -> &[TagId] {
        &self.tags
    }

    pub fn assign(&self) -> Option<MacroAssign> {
        self.assign
    }

    pub fn status(&self) -> Option<MacroStatus> {
        self.status
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.assign.is_none() && self.status.is_none()
    }

    /// Forme stockée, relue par `parse`.
    pub fn to_parts(&self) -> (Vec<String>, Option<String>, Option<String>) {
        let tags = self.tags.iter().map(|tag| tag.as_uuid().to_string()).collect();
        let assign = self.assign.map(|a| match a {
            MacroAssign::Me => "me".to_owned(),
            MacroAssign::Agent(agent) => agent.to_string(),
        });
        let status = self.status.map(|s| match s {
            MacroStatus::Resolve => "resolve".to_owned(),
            MacroStatus::Snooze { secs } => format!("snooze:{secs}"),
        });
        (tags, assign, status)
    }
}
