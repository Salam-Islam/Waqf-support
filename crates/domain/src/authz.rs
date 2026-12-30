//! Autorisation par capacités (ARCHITECTURE §4, SPEC §0). Une capacité ne se construit **que** dans ce module :
//! ses champs sont privés et il n'existe aucun autre constructeur. Une commande qui l'exige ne peut donc pas
//! être fabriquée sans passer par ces fonctions. Rien ici n'est `Clone` ni `Copy` (relecture de sécurité, M1) :
//! une capacité vaut pour une commande et ne se garde pas dans un état durable.

use crate::contact_form::{AdmittedRequest, ListRequest};
use crate::ids::AgentId;
use crate::rights::{Access, Extras, Right};
use crate::role::Role;
use crate::role_rights::RoleRights;
use crate::tracking::TrackingToken;

/// Jeton privé : rend les capacités impossibles à écrire littéralement hors de ce module.
#[derive(Debug, PartialEq, Eq)]
struct Private;

/// État du compte, lu en base avec le rôle (`agents.disabled_at`). Un compte désactivé n'a aucun droit (F-AUTH-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    Active,
    Disabled,
}

/// Un agent authentifié et actif, son rôle et ses droits (lus en base par la couche d'authentification, session
/// vérifiée). Les droits se calculent depuis le rôle et les droits en plus actifs (P5-T14, SPEC §0), jamais copiés.
#[derive(Debug, PartialEq, Eq)]
pub struct Principal {
    agent: AgentId,
    role: Role,
    access: Access,
}

impl Principal {
    /// Réservé à la couche d'authentification, une fois la session vérifiée : qui crée un `Principal` obtient
    /// toutes les capacités de son rôle. Interdit ailleurs par `disallowed-methods` (`clippy.toml`) ; exceptions dans
    /// le `Cargo.toml` des crates autorisées (`domain`, `testkit`, puis la crate `authn` de P0-T8b), relues une fois.
    /// `table` : tableau des droits en vigueur ; `extras` : droits en plus actifs à cet instant (`rights::active_extras`). Une combinaison interdite (droit en
    /// plus hors agent, D11 sans D10, D14 sans D13) ne donne rien : `Denied::Grants`, à signaler par l'appelant.
    pub fn new(
        agent: AgentId,
        role: Role,
        (extras, table): (Extras, RoleRights),
        state: AccountState,
    ) -> Result<Self, Denied> {
        match state {
            AccountState::Active => {
                Access::new(role, extras, table).map(|access| Self { agent, role, access }).map_err(|_| Denied::Grants)
            }
            AccountState::Disabled => Err(Denied::Disabled),
        }
    }
    #[must_use]
    pub fn allows(&self, right: Right) -> bool {
        self.access.allows(right)
    }
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }
}

/// Refus d'autorisation. Ne contient aucune donnée personnelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Denied {
    #[error("rôle insuffisant")]
    Role,
    #[error("compte désactivé")]
    Disabled,
    #[error("droits en plus incohérents")]
    Grants,
}

/// Répondre publiquement au contact.
#[derive(Debug, PartialEq, Eq)]
pub struct CanReply {
    agent: AgentId,
    _p: Private,
}

/// Écrire une note interne.
#[derive(Debug, PartialEq, Eq)]
pub struct CanNote {
    agent: AgentId,
    _p: Private,
}

/// Traiter une conversation : l'assigner, la taguer, changer son statut.
#[derive(Debug, PartialEq, Eq)]
pub struct CanAssign {
    agent: AgentId,
    _p: Private,
}

/// D7 : voir la version du bot en ligne.
#[derive(Debug, PartialEq, Eq)]
pub struct CanSeeBot {
    _p: Private,
}

/// D8 : voir les changements en attente du bot, son historique et sa page de relecture ; signaler un texte.
#[derive(Debug, PartialEq, Eq)]
pub struct CanFollowBot {
    agent: AgentId,
    _p: Private,
}

/// D10 : modifier le bot (textes, traductions, structure, annuler un changement).
#[derive(Debug, PartialEq, Eq)]
pub struct CanEditBot {
    agent: AgentId,
    _p: Private,
}

/// D11 : mettre le bot en ligne, revenir à une version (exige D10). La clé d'accès s'y ajoute en P5-T3c.
#[derive(Debug, PartialEq, Eq)]
pub struct CanPublishBot {
    agent: AgentId,
    _p: Private,
}

/// D13 (`kb_edit`) : écrire le centre d'aide (créer, modifier, traduire, proposer à la relecture).
#[derive(Debug, PartialEq, Eq)]
pub struct CanEditHelpCenter {
    agent: AgentId,
    _p: Private,
}

/// D14 (`kb_publish`, exige D13) : publier, dépublier, archiver un article du centre d'aide.
#[derive(Debug, PartialEq, Eq)]
pub struct CanPublishHelpCenter {
    agent: AgentId,
    _p: Private,
}

/// D24 (`bulk_reply`) : la même réponse à toutes les demandes liées à un bulletin clos (P4-T4c, F-BULLETIN-3).
#[derive(Debug, PartialEq, Eq)]
pub struct CanBulkReply {
    agent: AgentId,
    _p: Private,
}

impl CanBulkReply {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

/// D9 : arrêter le bot.
#[derive(Debug, PartialEq, Eq)]
pub struct CanStopBot {
    agent: AgentId,
    _p: Private,
}

/// D12 : relancer le bot après un arrêt. Dit aussi si l'auteur est administrateur ou propriétaire : après un arrêt « compte
/// peut-être volé », seul un administrateur ou un propriétaire relance (G11).
#[derive(Debug, PartialEq, Eq)]
pub struct CanResumeBot {
    agent: AgentId,
    administers: bool,
    _p: Private,
}

/// D2 : ouvrir la copie reconstruite d'une pièce jointe (P1-T7c1). L'observateur lit sans les pièces jointes (D1).
#[derive(Debug, PartialEq, Eq)]
pub struct CanOpenAttachment {
    agent: AgentId,
    _p: Private,
}

/// D2 (« fusionner, corriger un contact ») : ranger une fiche contact dans une autre (P1-T16b).
#[derive(Debug, PartialEq, Eq)]
pub struct CanMergeContacts {
    agent: AgentId,
    _p: Private,
}

/// D2 (« corriger un contact ») : nom, langue, mosquée et notes d'une fiche contact (P1-T16d).
#[derive(Debug, PartialEq, Eq)]
pub struct CanEditContact {
    agent: AgentId,
    _p: Private,
}

/// D6 : créer, archiver, restaurer une étiquette du catalogue.
#[derive(Debug, PartialEq, Eq)]
pub struct CanManageTags {
    agent: AgentId,
    _p: Private,
}

/// P2-T26b : proposer une étiquette au catalogue, pour qui peut en poser une (D2) sans pouvoir en créer (D6).
#[derive(Debug, PartialEq, Eq)]
pub struct CanProposeTags {
    agent: AgentId,
    _p: Private,
}

/// D2 : lire et traiter les entrées des listes sans demande (P5-T16).
#[derive(Debug, PartialEq, Eq)]
pub struct CanHandleLists {
    agent: AgentId,
    _p: Private,
}

/// D23 : réception des emails (sortir une demande des indésirables, page des emails non traités).
#[derive(Debug, PartialEq, Eq)]
pub struct CanReception {
    agent: AgentId,
    _p: Private,
}

/// D5 ou D10 : créer, modifier, retirer une réponse publique de la bibliothèque (macros de l'équipe, textes du bot).
/// Dit aussi s'il est administrateur ou propriétaire : lui seul touche la réponse
/// réservée aux agents d'un collègue (décision du 23 déc. 2026).
#[derive(Debug, PartialEq, Eq)]
pub struct CanEditSharedResponses {
    agent: AgentId,
    administers: bool,
    _p: Private,
}

/// D13 ou D10 : envoyer une image et suivre sa copie. Le centre d'aide et le bot partagent la même bibliothèque d'images.
#[derive(Debug, PartialEq, Eq)]
pub struct CanAddImages {
    agent: AgentId,
    _p: Private,
}

/// D17 : changer les réglages courants (délais, objectifs, annulation d'une réponse).
#[derive(Debug, PartialEq, Eq)]
pub struct CanChangeSettings {
    agent: AgentId,
    _p: Private,
}

/// D20 : changer les réglages sensibles (durées de conservation, clôture automatique). Ce qu'ils ferment ou suppriment
/// ne revient pas : l'écriture exige en plus une ré-authentification (« clé », SPEC §0).
#[derive(Debug, PartialEq, Eq)]
pub struct CanChangeSensitiveSettings {
    agent: AgentId,
    _p: Private,
}

/// D22 : importer, exporter le bot, caviarder une version (P5-T3d). Geste « clé » (SPEC §0) : `store` exige en plus une
/// ré-authentification faite pour ce geste et ce contenu.
#[derive(Debug, PartialEq, Eq)]
pub struct CanAdministerBot {
    agent: AgentId,
    _p: Private,
}

/// D21 : exporter toutes les données de l'association (P2-T13, F-GDPR-3). Geste « clé » : l'écran qui le lancera exigera en
/// plus une ré-authentification.
#[derive(Debug, PartialEq, Eq)]
pub struct CanExportEverything {
    agent: AgentId,
    _p: Private,
}

/// D21 : remettre un export complet dans une base vide (P2-T13c). Aucun compte n'existe encore : seule la commande du
/// serveur le fait, avec le mot de passe de `migrator`.
#[derive(Debug, PartialEq, Eq)]
pub struct CanImportEverything {
    _p: Private,
}

impl CanImportEverything {
    /// Réservé à la commande du serveur (`crates/app/src/main.rs`), comme `CanExportPerson::for_server_command`.
    #[must_use]
    pub fn for_server_command() -> Self {
        Self { _p: Private }
    }
}

/// Reprendre le contenu d'un ancien outil (P4-T3), au nom d'un compte de l'équipe : seule la commande du serveur le fait.
/// `store::help_import` relit sous verrou que ce compte est actif et a D13 et D14.
#[derive(Debug, PartialEq, Eq)]
pub struct CanImportContent {
    agent: AgentId,
    _p: Private,
}

impl CanImportContent {
    /// Réservé à la commande du serveur (`crates/app/src/main.rs`), comme `CanExportPerson::for_server_command`.
    #[must_use]
    pub fn for_server_command(agent: AgentId) -> Self {
        Self { agent, _p: Private }
    }
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    #[must_use]
    pub fn edit_help_center(&self) -> CanEditHelpCenter {
        CanEditHelpCenter { agent: self.agent, _p: Private }
    }
    /// `store::response_import` relit D5 sous verrou.
    #[must_use]
    pub fn edit_shared_responses(&self) -> CanEditSharedResponses {
        CanEditSharedResponses { agent: self.agent, administers: false, _p: Private }
    }
    #[must_use]
    pub fn publish_help_center(&self) -> CanPublishHelpCenter {
        CanPublishHelpCenter { agent: self.agent, _p: Private }
    }
    #[must_use]
    pub fn add_images(&self) -> CanAddImages {
        CanAddImages { agent: self.agent, _p: Private }
    }
}

impl CanAdministerBot {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanExportEverything {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

/// D18 : consulter le journal d'audit (P2-T24).
#[derive(Debug, PartialEq, Eq)]
pub struct CanReadAudit {
    _p: Private,
}

/// D21 : exporter le journal d'audit (P2-T24). Geste « clé » : `store::audit_export` exige en plus une ré-authentification
/// faite pour lui.
#[derive(Debug, PartialEq, Eq)]
pub struct CanExportAudit {
    agent: AgentId,
    _p: Private,
}

impl CanExportAudit {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

/// D15 : voir les chiffres de l'équipe (P2-T6b), sans ceux de chaque agent.
#[derive(Debug, PartialEq, Eq)]
pub struct CanSeeReports {
    _p: Private,
}

/// F-REPORT-4 : voir les chiffres d'un agent (`Some`) ou de chacun (`None`).
#[derive(Debug, PartialEq, Eq)]
pub struct CanSeeAgentFigures {
    only: Option<AgentId>,
    _p: Private,
}

/// D16 : gérer l'équipe (inviter, changer un rôle, donner ou retirer un droit en plus, désactiver). Porte le rôle de la
/// session : `store::team` le relit sous verrou et `rights::may_change` décide quelles cibles il gère (G8, G10).
#[derive(Debug, PartialEq, Eq)]
pub struct CanManageTeam {
    agent: AgentId,
    role: Role,
    access: Access,
    _p: Private,
}

/// Qui efface un contact : un agent qui a D3 (données d'une personne), ou le rejeu de la liste des effacements après
/// une restauration (tâche `effacement`, sans agent derrière : l'auteur est `Actor::System`), ou l'option du propriétaire qui
/// rend anonymes les demandes anciennes (tâche `anonymisation`, P2-T8b5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eraser {
    Agent(AgentId),
    Replay,
    Age,
}

/// D3 : effacer un contact (SPEC F-CONTACT-4). Geste irréversible : la route exige en plus une ré-authentification
/// consommée dans la transaction de l'effacement (« clé », SPEC §0), comme la gestion de l'équipe.
#[derive(Debug, PartialEq, Eq)]
pub struct CanErasePerson {
    by: Eraser,
    _p: Private,
}

impl CanErasePerson {
    /// Réservé au rejeu de la liste des effacements (`jobs::erasure`). Interdit ailleurs par `disallowed-methods`
    /// (`clippy.toml`) et par la garde textuelle `ac_p2_t8b_replay_capability_only_in_erasure_job`. Il ne fait que
    /// refaire un effacement déjà décidé par un agent qui avait D3 : la liste ne contient que ces identifiants.
    #[must_use]
    pub fn for_erasure_replay() -> Self {
        Self { by: Eraser::Replay, _p: Private }
    }

    /// Réservé à la tâche `anonymisation` (`jobs::anonymise`), avec les mêmes gardes (`ac_p2_t8b_age_capability_only_in_its_job`).
    /// Le propriétaire a coché l'option avec sa clé ; la base relit la règle pour chaque personne.
    #[must_use]
    pub fn for_aged_requests() -> Self {
        Self { by: Eraser::Age, _p: Private }
    }

    #[must_use]
    pub fn by(&self) -> Eraser {
        self.by
    }
}

/// Qui exporte les données d'un contact : un agent qui a D3, depuis l'écran, ou la commande `app contact-export` du
/// serveur, sans agent derrière (`Actor::System`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exporter {
    Agent(AgentId),
    Server,
}

/// D3 : exporter les données d'un contact (SPEC F-CONTACT-5). Pour un agent, `store::contact_export` exige en plus une
/// ré-authentification faite pour ce geste et cette personne (SECURITY §4), comme `CanErasePerson`.
#[derive(Debug, PartialEq, Eq)]
pub struct CanExportPerson {
    by: Exporter,
    _p: Private,
}

impl CanExportPerson {
    /// Réservé à la commande du serveur (`crates/app/src/main.rs`). Interdit ailleurs par `disallowed-methods`
    /// (`clippy.toml`) et par la garde textuelle `ac_p2_t8b_export_capability_only_in_server_command`.
    #[must_use]
    pub fn for_server_command() -> Self {
        Self { by: Exporter::Server, _p: Private }
    }
    #[must_use]
    pub fn by(&self) -> Exporter {
        self.by
    }
}

/// Capacité **système** du job de réception (F-MAIL-IN-1) : ouvrir une conversation, classer un email en spam.
/// Aucun agent derrière : l'auteur est `Actor::System`. Seul le job de réception la crée (`disallowed-methods`).
#[derive(Debug, PartialEq, Eq)]
pub struct CanIngest {
    _p: Private,
}

impl CanIngest {
    /// Réservé au job de réception. Interdit ailleurs par `disallowed-methods` (`clippy.toml`), comme la création d'un `Principal`.
    #[must_use]
    pub fn for_reception_job() -> Self {
        Self { _p: Private }
    }

    /// Ouverture d'une demande par le formulaire de contact (P3-T1b) : exige une demande admise, donc une preuve de travail
    /// vérifiée. Invisible hors de `domain` : seul `AdmittedRequest::open` s'en sert, et n'en rend que des décisions.
    pub(crate) fn for_admitted_request(_admitted: &AdmittedRequest) -> Self {
        Self { _p: Private }
    }

    /// Entrée d'une liste devenue demande (P5-T16c3) : `ListRequest` exige lui-même `CanHandleLists`.
    pub(crate) fn for_list_request(_request: &ListRequest) -> Self {
        Self { _p: Private }
    }

    /// Geste de la personne qui tient le lien de suivi (P3-T3). Invisible hors de `domain`, comme `for_admitted_request` :
    /// seuls `TrackingToken::receive` et `TrackingToken::disown` s'en servent, et n'en rendent que des décisions.
    pub(crate) fn for_tracking_link(_token: &TrackingToken) -> Self {
        Self { _p: Private }
    }
}

/// Capacité **système** du travailleur d'envoi (F-MAIL-OUT-5) : noter qu'une réponse publique est réellement partie
/// (ou, pour `claim` et `finish_failed`, qu'elle ne partira pas). Aucun agent derrière : l'auteur est `Actor::System`.
/// Seul le travailleur d'envoi (`jobs::outbox`) la crée (`disallowed-methods` + garde textuelle) : un agent ne peut pas
/// faire passer une conversation « en attente » sans qu'un message soit réellement parti.
#[derive(Debug, PartialEq, Eq)]
pub struct CanRecordSend {
    _p: Private,
}

impl CanRecordSend {
    /// Réservé au travailleur d'envoi. Interdit ailleurs par `disallowed-methods` (`clippy.toml`), comme `CanIngest`.
    #[must_use]
    pub fn for_send_worker() -> Self {
        Self { _p: Private }
    }
}

impl CanReply {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanNote {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanOpenAttachment {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanAssign {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanFollowBot {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanEditBot {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanHandleLists {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanPublishBot {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanEditHelpCenter {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    /// Écrire le centre d'aide suffit pour y mettre des images.
    #[must_use]
    pub fn images(&self) -> CanAddImages {
        CanAddImages { agent: self.agent, _p: Private }
    }
}

impl CanPublishHelpCenter {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanStopBot {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanResumeBot {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    #[must_use]
    pub fn administers(&self) -> bool {
        self.administers
    }
}

impl CanSeeAgentFigures {
    #[must_use]
    pub fn only(&self) -> Option<AgentId> {
        self.only
    }
}

impl CanMergeContacts {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanEditContact {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanManageTags {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanProposeTags {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanChangeSettings {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanChangeSensitiveSettings {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanReception {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanEditSharedResponses {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    #[must_use]
    pub fn administers(&self) -> bool {
        self.administers
    }
}

impl CanAddImages {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanManageTeam {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }
    /// Les droits de la session, pour l'écran ; `store::team` les relit sous verrou.
    #[must_use]
    pub fn access(&self) -> Access {
        self.access
    }
}

/// Chaque capacité demande un droit de SPEC §0 (P5-T14c1).
fn allow(p: &Principal, right: Right) -> Result<(), Denied> {
    allow_all(p, &[right])
}

fn allow_all(p: &Principal, rights: &[Right]) -> Result<(), Denied> {
    if rights.iter().all(|right| p.access.allows(*right)) { Ok(()) } else { Err(Denied::Role) }
}

/// D2 : traiter les conversations (`viewer` ne fait que lire, D1).
pub fn can_reply(p: &Principal) -> Result<CanReply, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanReply { agent: p.agent, _p: Private })
}

pub fn can_note(p: &Principal) -> Result<CanNote, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanNote { agent: p.agent, _p: Private })
}

pub fn can_assign(p: &Principal) -> Result<CanAssign, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanAssign { agent: p.agent, _p: Private })
}

pub fn can_open_attachment(p: &Principal) -> Result<CanOpenAttachment, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanOpenAttachment { agent: p.agent, _p: Private })
}

pub fn can_merge_contacts(p: &Principal) -> Result<CanMergeContacts, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanMergeContacts { agent: p.agent, _p: Private })
}

pub fn can_edit_contact(p: &Principal) -> Result<CanEditContact, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanEditContact { agent: p.agent, _p: Private })
}

pub fn can_manage_tags(p: &Principal) -> Result<CanManageTags, Denied> {
    allow(p, Right::TagCatalog).map(|()| CanManageTags { agent: p.agent, _p: Private })
}

/// Refusé à qui a le catalogue : il crée directement.
pub fn can_propose_tags(p: &Principal) -> Result<CanProposeTags, Denied> {
    allow(p, Right::HandleConversations)?;
    if p.access.allows(Right::TagCatalog) {
        return Err(Denied::Role);
    }
    Ok(CanProposeTags { agent: p.agent, _p: Private })
}

pub fn can_reception(p: &Principal) -> Result<CanReception, Denied> {
    allow(p, Right::Reception).map(|()| CanReception { agent: p.agent, _p: Private })
}

pub fn can_change_settings(p: &Principal) -> Result<CanChangeSettings, Denied> {
    allow(p, Right::Settings).map(|()| CanChangeSettings { agent: p.agent, _p: Private })
}

/// Propriétaire seulement.
pub fn can_change_sensitive_settings(p: &Principal) -> Result<CanChangeSensitiveSettings, Denied> {
    allow(p, Right::SensitiveSettings).map(|()| CanChangeSensitiveSettings { agent: p.agent, _p: Private })
}

/// D18 : administrateur et propriétaire.
pub fn can_read_audit(p: &Principal) -> Result<CanReadAudit, Denied> {
    allow(p, Right::AuditLog).map(|()| CanReadAudit { _p: Private })
}

/// D5 (macros de l'équipe) ou D10 (modifier le bot : ses textes sont des réponses publiques de la bibliothèque, BOT §5).
/// Une révision n'atteint le public qu'à la mise en ligne du bot, qui demande D11 (F-MACRO-4).
pub fn can_edit_shared_responses(p: &Principal) -> Result<CanEditSharedResponses, Denied> {
    if p.access.allows(Right::SharedMacros) || p.access.allows(Right::EditBot) {
        let administers = p.access.administers();
        Ok(CanEditSharedResponses { agent: p.agent, administers, _p: Private })
    } else {
        Err(Denied::Role)
    }
}

/// D13 (centre d'aide) ou D10 (bot) : l'un des deux suffit.
pub fn can_add_images(p: &Principal) -> Result<CanAddImages, Denied> {
    if p.access.allows(Right::EditHelpCenter) || p.access.allows(Right::EditBot) {
        Ok(CanAddImages { agent: p.agent, _p: Private })
    } else {
        Err(Denied::Role)
    }
}

/// D16 : gérer l'équipe des agents et des observateurs (et des administrateurs pour un propriétaire, D19).
pub fn can_manage_team(p: &Principal) -> Result<CanManageTeam, Denied> {
    allow(p, Right::ManageTeam).map(|()| CanManageTeam { agent: p.agent, role: p.role, access: p.access, _p: Private })
}

/// D15 : tous les rôles.
pub fn can_see_reports(p: &Principal) -> Result<CanSeeReports, Denied> {
    allow(p, Right::SeeReports).map(|()| CanSeeReports { _p: Private })
}

/// F-REPORT-4 : qui gère l'équipe voit chaque agent, ou celui qu'il demande ; un agent ne voit que les siens, et demander
/// ceux d'un autre est refusé ; un observateur n'en voit aucun.
pub fn can_see_agent_figures(p: &Principal, asked: Option<AgentId>) -> Result<CanSeeAgentFigures, Denied> {
    allow_all(p, &[Right::SeeReports, Right::HandleConversations])?;
    if p.allows(Right::ManageTeam) {
        return Ok(CanSeeAgentFigures { only: asked, _p: Private });
    }
    match asked {
        Some(other) if other != p.agent => Err(Denied::Role),
        _ => Ok(CanSeeAgentFigures { only: Some(p.agent), _p: Private }),
    }
}

/// D3 : données d'une personne (administrateur et propriétaire ; jamais un droit en plus).
pub fn can_erase_person(p: &Principal) -> Result<CanErasePerson, Denied> {
    allow(p, Right::PersonData).map(|()| CanErasePerson { by: Eraser::Agent(p.agent), _p: Private })
}

/// D21 : propriétaire seulement.
pub fn can_export_everything(p: &Principal) -> Result<CanExportEverything, Denied> {
    allow(p, Right::DataExport).map(|()| CanExportEverything { agent: p.agent, _p: Private })
}

/// D21, comme la copie de toutes les données.
pub fn can_export_audit(p: &Principal) -> Result<CanExportAudit, Denied> {
    allow(p, Right::DataExport).map(|()| CanExportAudit { agent: p.agent, _p: Private })
}

/// D3, comme l'effacement.
pub fn can_export_person(p: &Principal) -> Result<CanExportPerson, Denied> {
    allow(p, Right::PersonData).map(|()| CanExportPerson { by: Exporter::Agent(p.agent), _p: Private })
}

pub fn can_see_bot(p: &Principal) -> Result<CanSeeBot, Denied> {
    allow(p, Right::SeeBot).map(|()| CanSeeBot { _p: Private })
}

pub fn can_follow_bot(p: &Principal) -> Result<CanFollowBot, Denied> {
    allow(p, Right::FollowBot).map(|()| CanFollowBot { agent: p.agent, _p: Private })
}

pub fn can_edit_bot(p: &Principal) -> Result<CanEditBot, Denied> {
    allow(p, Right::EditBot).map(|()| CanEditBot { agent: p.agent, _p: Private })
}

pub fn can_publish_bot(p: &Principal) -> Result<CanPublishBot, Denied> {
    allow(p, Right::PublishBot).map(|()| CanPublishBot { agent: p.agent, _p: Private })
}

pub fn can_edit_help_center(p: &Principal) -> Result<CanEditHelpCenter, Denied> {
    allow(p, Right::EditHelpCenter).map(|()| CanEditHelpCenter { agent: p.agent, _p: Private })
}

pub fn can_publish_help_center(p: &Principal) -> Result<CanPublishHelpCenter, Denied> {
    allow(p, Right::PublishHelpCenter).map(|()| CanPublishHelpCenter { agent: p.agent, _p: Private })
}

/// D2 : lire et traiter les entrées des listes sans demande. Créer ou archiver une liste demande D10 (`CanEditBot`).
pub fn can_handle_lists(p: &Principal) -> Result<CanHandleLists, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanHandleLists { agent: p.agent, _p: Private })
}

/// D24, et D2 : chaque message du lot est une réponse publique.
pub fn can_bulk_reply(p: &Principal) -> Result<CanBulkReply, Denied> {
    allow_all(p, &[Right::BulkReply, Right::HandleConversations]).map(|()| CanBulkReply { agent: p.agent, _p: Private })
}

/// D22 : administrateur et propriétaire ; jamais un droit en plus.
pub fn can_administer_bot(p: &Principal) -> Result<CanAdministerBot, Denied> {
    allow(p, Right::AdministerBot).map(|()| CanAdministerBot { agent: p.agent, _p: Private })
}

pub fn can_stop_bot(p: &Principal) -> Result<CanStopBot, Denied> {
    allow(p, Right::StopBot).map(|()| CanStopBot { agent: p.agent, _p: Private })
}

pub fn can_resume_bot(p: &Principal) -> Result<CanResumeBot, Denied> {
    let administers = p.access.administers();
    allow(p, Right::ResumeBot).map(|()| CanResumeBot { agent: p.agent, administers, _p: Private })
}
