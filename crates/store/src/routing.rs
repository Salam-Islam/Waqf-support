//! Répartition des nouvelles demandes (P1-T13, F-COLLAB-6) : à l'ouverture d'une demande, dans la même transaction, un
//! agent présent la reçoit : d'après une règle, sinon au hasard. Elle ne joue qu'une fois ; personne n'est présent, ou la répartition est coupée : la demande
//! reste dans « Libres ».

use domain::audit::AuditActor;
use domain::conversation::DomainError;
use domain::decide::{Conversation, Decided};
use domain::report::Channel;
use domain::routing::{
    self, Arrival, Availability, Destination, Draw, Filters, Given, Roster, Routing, Rule, Share, Shares,
};
use domain::{AgentId, ConversationId, Locale, RuleId, TagId, TeamId, Timestamp, limits};
use sqlx::PgConnection;

use crate::conversation::{Change, RepoError, read, write_change};

/// La répartition est-elle allumée ?
pub async fn state(conn: &mut PgConnection) -> Result<Routing, sqlx::Error> {
    let on: bool = sqlx::query_scalar("SELECT routing_on FROM service_settings").fetch_one(conn).await?;
    Ok(if on { Routing::On } else { Routing::Off })
}

/// Les agents assignables (`agents::assignable`), présents ou en absence, et ceux de chaque équipe.
pub async fn roster(tx: &mut PgConnection) -> Result<Roster, RepoError> {
    let agents: Vec<(String, bool)> = sqlx::query_as(
        "SELECT id::text, available FROM agents WHERE disabled_at IS NULL
           AND role IN ('owner', 'admin', 'agent', 'kb_editor') ORDER BY id LIMIT $1",
    )
    .bind(rows_max(limits::ASSIGNABLE_AGENTS_MAX))
    .fetch_all(&mut *tx)
    .await?;
    let members: Vec<(String, String)> = sqlx::query_as(
        "SELECT team_id::text, agent_id::text FROM team_members
         WHERE team_id IN (SELECT team_id FROM routing_shares) ORDER BY team_id, agent_id LIMIT $1",
    )
    .bind(rows_max(limits::TEAMS_MAX.saturating_mul(limits::ASSIGNABLE_AGENTS_MAX)))
    .fetch_all(tx)
    .await?;
    let agent = |id: &str| AgentId::parse(id).map_err(|_| RepoError::Corrupt);
    let here = |available| if available { Availability::Here } else { Availability::Away };
    let team = |id: &str| TeamId::parse(id).map_err(|_| RepoError::Corrupt);
    Ok(Roster {
        agents: agents.iter().map(|(id, a)| Ok((agent(id)?, here(*a)))).collect::<Result<_, RepoError>>()?,
        members: members.iter().map(|(t, a)| Ok((team(t)?, agent(a)?))).collect::<Result<_, RepoError>>()?,
    })
}

fn rows_max(max: usize) -> i64 {
    i64::try_from(max).unwrap_or(i64::MAX)
}

#[derive(sqlx::FromRow)]
struct RuleRow {
    id: String,
    name: String,
    version: i64,
    enabled: bool,
    language: Option<String>,
    channel: Option<String>,
    tag_id: Option<String>,
    tag_archived: bool,
    agents: Vec<Option<String>>,
    teams: Vec<Option<String>>,
    percents: Vec<i16>,
}

/// Une règle telle qu'enregistrée, allumée ou non.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: RuleId,
    pub name: String,
    pub version: i64,
    pub enabled: bool,
    pub filters: Filters,
    pub tag_archived: bool,
    /// `None` : destinations que le domaine refuse (aucune, plus de 100 %).
    pub shares: Option<Shares>,
}

impl Listed {
    /// La règle, si le domaine l'accepte.
    #[must_use]
    pub fn rule(&self) -> Option<Rule> {
        let shares = self.shares.clone()?;
        Some(Rule { id: self.id, filters: self.filters, tag_archived: self.tag_archived, shares })
    }
}

impl RuleRow {
    fn listed(self) -> Option<Listed> {
        let shares = self.agents.iter().zip(&self.teams).zip(&self.percents).map(|((agent, team), percent)| {
            let to = match (agent, team) {
                (Some(agent), None) => Destination::Agent(AgentId::parse(agent).ok()?),
                (None, Some(team)) => Destination::Team(TeamId::parse(team).ok()?),
                _ => return None,
            };
            Some(Share { to, percent: u8::try_from(*percent).ok()? })
        });
        let shares = shares.collect::<Option<_>>().and_then(|shares| Shares::new(shares).ok());
        let filters = Filters {
            language: self.language.map(|l| Locale::parse(&l)).transpose().ok()?,
            channel: self.channel.map(|c| Channel::parse(&c)).transpose().ok()?,
            tag: self.tag_id.map(|t| TagId::parse(&t)).transpose().ok()?,
        };
        Some(Listed {
            id: RuleId::parse(&self.id).ok()?,
            name: self.name,
            version: self.version,
            enabled: self.enabled,
            filters,
            tag_archived: self.tag_archived,
            shares,
        })
    }
}

/// Toutes les règles, dans l'ordre. Une ligne illisible (la base l'interdit) est sautée : elle n'arrête jamais la réception.
pub async fn listed(conn: &mut PgConnection) -> Result<Vec<Listed>, RepoError> {
    let rows: Vec<RuleRow> = sqlx::query_as(
        "SELECT r.id::text AS id, r.name, r.version, r.enabled, r.language, r.channel::text AS channel,
                r.tag_id::text AS tag_id, coalesce(t.archived_at IS NOT NULL, false) AS tag_archived,
                array(SELECT s.agent_id::text FROM routing_shares s WHERE s.rule_id = r.id ORDER BY s.id) AS agents,
                array(SELECT s.team_id::text FROM routing_shares s WHERE s.rule_id = r.id ORDER BY s.id) AS teams,
                array(SELECT s.percent FROM routing_shares s WHERE s.rule_id = r.id ORDER BY s.id) AS percents
         FROM routing_rules r LEFT JOIN tags t ON t.id = r.tag_id ORDER BY r.position, r.id LIMIT $1",
    )
    .bind(rows_max(limits::ROUTING_RULES_MAX))
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().filter_map(RuleRow::listed).collect())
}

/// Les règles qui jouent : allumées, et acceptées par le domaine.
#[must_use]
pub fn playing(listed: &[Listed]) -> Vec<Rule> {
    listed.iter().filter(|r| r.enabled).filter_map(Listed::rule).collect()
}

/// Ce que les règles regardent. Les étiquettes : seulement celles que le système a posées (bot, IA), jamais un agent.
pub async fn arrival(tx: &mut PgConnection, id: &str) -> Result<Arrival, RepoError> {
    let (language, channel, tags): (Option<String>, String, Vec<String>) = sqlx::query_as(
        "SELECT c.language, c.channel::text, array(
                  SELECT t.tag_id::text FROM conversation_tags t WHERE t.conversation_id = c.id
                     AND EXISTS (SELECT 1 FROM conversation_events e WHERE e.conversation_id = c.id AND e.type = 'Tagged'
                                   AND e.actor_kind IN ('system', 'bot') AND e.payload->>'tag_id' = t.tag_id::text)
                  ORDER BY t.tag_id)
         FROM conversations c WHERE c.id = $1::uuid",
    )
    .bind(id)
    .fetch_one(tx)
    .await?;
    Ok(Arrival {
        language: language.map(|l| Locale::parse(&l)).transpose().map_err(|_| RepoError::Corrupt)?,
        channel: Channel::parse(&channel).map_err(|_| RepoError::Corrupt)?,
        tags: tags.iter().map(|t| TagId::parse(t)).collect::<Result<_, _>>().map_err(|_| RepoError::Corrupt)?,
    })
}

/// Encore présent et assignable ? Sa ligne est alors verrouillée en partage jusqu'au COMMIT : une absence ou une
/// désactivation concurrente attend.
async fn lock_present(tx: &mut PgConnection, agent: AgentId) -> Result<bool, RepoError> {
    let found = sqlx::query(
        "SELECT 1 FROM agents WHERE id = $1::uuid AND available AND disabled_at IS NULL
           AND role IN ('owner', 'admin', 'agent', 'kb_editor') FOR SHARE",
    );
    Ok(found.bind(agent.to_string()).fetch_optional(tx).await?.is_some())
}

/// Donne à un agent présent la demande `id`, que cette transaction vient d'ouvrir : la première règle qui convient, sinon
/// le hasard. `route` en fait la décision, avec la capacité de qui l'a ouverte (réception d'un email, formulaire).
pub(crate) async fn give(
    tx: &mut PgConnection,
    id: ConversationId,
    now: Timestamp,
    route: impl FnOnce(Conversation, Given) -> Result<Decided, DomainError> + Send,
) -> Result<(), RepoError> {
    if state(tx).await? == Routing::Off {
        return Ok(());
    }
    let (rules, arrival) = (playing(&listed(tx).await?), arrival(tx, &id.to_string()).await?);
    let mut roster = roster(tx).await?;
    let mut chosen = None;
    for _ in 0..roster.agents.len() {
        let Some(to) = routing::give(&rules, &arrival, &roster, Draw::of(id)) else { break };
        if lock_present(tx, to.agent).await? {
            chosen = Some(to);
            break;
        }
        // Parti entre la lecture et le verrou : on recommence, cette personne en absence (sa règle reste valable).
        for (other, here) in &mut roster.agents {
            if *other == to.agent {
                *here = Availability::Away;
            }
        }
    }
    let Some(to) = chosen else { return Ok(()) };
    let opened = read(tx, &id.to_string()).await?.ok_or(RepoError::NotFound)?;
    let version = opened.version();
    let decided = route(opened, to)?;
    let change = Change { decided: &decided, now, outbox: &[], audit: None };
    write_change(tx, change, AuditActor::System, version).await?;
    Ok(())
}
