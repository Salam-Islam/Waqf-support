//! Les réglages qui passent d'une installation à une autre (P2-T42b, SPEC F-ADMIN-6). N'y sont pas, donc jamais repris : ce qui
//! ouvre au public ou envoie des emails, les boîtes, l'IA et les protections du bot. Ces réglages dépendent du serveur ou
//! demandent un geste à part.

use crate::accent::Accent;
use crate::bot::review::ReviewEvery;
use crate::languages::Languages;
use crate::organisation::Organisation;
use crate::pause::Pauses;
use crate::routing::{FollowUps, Routing};
use crate::service_settings::{Everyday, ImageRoom, Lasting, Reminders, SessionRule};
use crate::signature::Signatures;
use crate::team_hours::TeamHours;
use crate::time_zone::TimeZone;
use crate::tool_name::ToolName;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsCopy {
    pub tool: ToolName,
    /// `None` : la couleur d'origine.
    pub accent: Option<Accent>,
    pub languages: Languages,
    pub zone: TimeZone,
    pub hours: TeamHours,
    /// `None` : pas encore remplie. Un fichier ne la retire jamais.
    pub organisation: Option<Organisation>,
    pub signatures: Signatures,
    pub routing: Routing,
    pub follow_ups: FollowUps,
    pub everyday: Everyday,
    pub reminders: Reminders,
    pub pauses: Pauses,
    pub bot_review: ReviewEvery,
    pub images: ImageRoom,
    pub lasting: Lasting,
    pub sessions: SessionRule,
}
