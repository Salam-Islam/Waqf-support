//! Le modèle de chaque fonction de l'IA (P6-T12, ADR 0031 §1) : une liste fermée de fonctions, et pour chacune un choix de
//! l'organisation. Une fonction nouvelle est une valeur de plus ici ; la base n'a rien à changer.

/// Une fonction de l'IA. Seules celles qui existent : le bot du site suit ses parcours, il n'appelle aucun modèle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiUse {
    /// Proposer une réponse à un agent.
    Drafts,
    /// Traduire un message reçu, ou la réponse d'un agent.
    Translate,
    /// Résumer un échange.
    Summary,
    /// Lire une phrase de « Demander » que l'outil ne reconnaît pas (P1-T25b).
    Orders,
    /// Mettre par écrit un ordre dit à voix haute (P1-T25d).
    Voice,
    /// Proposer une étiquette à l'arrivée d'une demande (P6-T4a).
    Tags,
}

impl AiUse {
    pub const ALL: [Self; 6] = [Self::Drafts, Self::Translate, Self::Summary, Self::Orders, Self::Voice, Self::Tags];

    /// Son nom en base et au journal.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Drafts => "drafts",
            Self::Translate => "translate",
            Self::Summary => "summary",
            Self::Orders => "orders",
            Self::Voice => "voice",
            Self::Tags => "tags",
        }
    }

    /// Traduire et résumer lisent le message, et un ordre tapé peut porter un nom : ils restent chez nous (ADR 0026). Une voix ne se masque pas : chez nous aussi (ADR 0021). Proposer une réponse se partage : le modèle du serveur
    /// lit la demande, le service n'a qu'une fiche.
    #[must_use]
    pub const fn accepts(self, model: UseModel) -> bool {
        matches!((self, model), (Self::Drafts, _) | (_, UseModel::Off | UseModel::Server))
    }

    /// Son nom de réglage : champ du formulaire, libellé et journal.
    #[must_use]
    pub const fn setting(self) -> &'static str {
        match self {
            Self::Drafts => "ai_use_drafts",
            Self::Translate => "ai_use_translate",
            Self::Summary => "ai_use_summary",
            Self::Orders => "ai_use_orders",
            Self::Voice => "ai_use_voice",
            Self::Tags => "ai_use_tags",
        }
    }

    /// Le choix de départ. Les étiquettes sont éteintes : elles lisent chaque nouvelle demande, sans qu'un agent le demande.
    #[must_use]
    pub const fn at_start(self) -> UseModel {
        match self {
            Self::Tags => UseModel::Off,
            Self::Drafts | Self::Translate | Self::Summary | Self::Orders | Self::Voice => UseModel::Server,
        }
    }
}

/// Le modèle choisi pour une fonction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseModel {
    /// Cette fonction est éteinte, même quand l'IA est allumée.
    Off,
    /// Le modèle du serveur.
    Server,
    /// Le service extérieur enregistré, sous les conditions de l'ADR 0031 §4 ([`crate::ai_service::Missing`]).
    Service,
}

impl UseModel {
    pub const ALL: [Self; 3] = [Self::Off, Self::Server, Self::Service];

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Server => "server",
            Self::Service => "service",
        }
    }

    #[must_use]
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.code() == code)
    }

    /// Sa valeur dans le formulaire, dont tous les champs sont des nombres.
    #[must_use]
    pub const fn number(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Server => 1,
            Self::Service => 2,
        }
    }

    #[must_use]
    pub fn from_number(number: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.number() == number)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("choix du modèle d'une fonction illisible")]
pub struct UsesError;

/// Le choix de chaque fonction ; au départ, [`AiUse::at_start`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiUses {
    drafts: UseModel,
    translate: UseModel,
    summary: UseModel,
    orders: UseModel,
    voice: UseModel,
    tags: UseModel,
}

impl Default for AiUses {
    fn default() -> Self {
        Self {
            drafts: AiUse::Drafts.at_start(),
            translate: AiUse::Translate.at_start(),
            summary: AiUse::Summary.at_start(),
            orders: AiUse::Orders.at_start(),
            voice: AiUse::Voice.at_start(),
            tags: AiUse::Tags.at_start(),
        }
    }
}

impl AiUses {
    #[must_use]
    pub const fn get(self, of: AiUse) -> UseModel {
        match of {
            AiUse::Drafts => self.drafts,
            AiUse::Translate => self.translate,
            AiUse::Summary => self.summary,
            AiUse::Orders => self.orders,
            AiUse::Voice => self.voice,
            AiUse::Tags => self.tags,
        }
    }

    /// Un choix que cette fonction n'accepte pas laisse son départ.
    #[must_use]
    pub const fn with(mut self, of: AiUse, model: UseModel) -> Self {
        let model = if of.accepts(model) { model } else { of.at_start() };
        match of {
            AiUse::Drafts => self.drafts = model,
            AiUse::Translate => self.translate = model,
            AiUse::Summary => self.summary = model,
            AiUse::Orders => self.orders = model,
            AiUse::Voice => self.voice = model,
            AiUse::Tags => self.tags = model,
        }
        self
    }

    /// Relit la base, une ligne `fonction:choix` chacune. Une fonction inconnue est passée : elle vient d'une version plus
    /// récente, avant un retour arrière. Un choix inconnu ou refusé, pour la même raison, éteint sa fonction : jamais lu comme « allumée ».
    pub fn parse(lines: &[String]) -> Result<Self, UsesError> {
        lines.iter().try_fold(Self::default(), |uses, line| {
            let (code, model) = line.split_once(':').ok_or(UsesError)?;
            match AiUse::ALL.into_iter().find(|of| of.code() == code) {
                Some(of) => {
                    Ok(uses
                        .with(of, UseModel::parse(model).filter(|model| of.accepts(*model)).unwrap_or(UseModel::Off)))
                }
                None => Ok(uses),
            }
        })
    }

    /// Ce que garde la base : seulement ce qui diffère du départ.
    #[must_use]
    pub fn lines(self) -> Vec<String> {
        let changed = AiUse::ALL.into_iter().filter(|of| self.get(*of) != of.at_start());
        changed.map(|of| format!("{}:{}", of.code(), self.get(of).code())).collect()
    }
}
