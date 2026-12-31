//! Événements montrés dans le fil d'une demande (P2-T30, F-CONV-2).
use domain::catalogue::CatalogueField;
use domain::conversation::Priority;
use domain::{Locale, TagId, limits};
use sqlx::PgConnection;

use crate::conversation::RepoError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    Agent(String),
    Contact,
    Automatic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Agent, et nom de la règle de répartition qui l'a choisi.
    Assigned(String, Option<String>),
    /// La suite d'une demande fermée, rendue à qui la suivait (P1-T24).
    GivenBack(String),
    Unassigned(String),
    Tagged(TagId),
    Untagged(TagId),
    /// Priorité, et nom de la règle qui l'a fixée.
    Priority(Priority, Option<String>),
    Language(String),
    /// Produit ou thème choisi : son nom en français, arabe et anglais ; `None` : retiré.
    Classified(CatalogueField, Option<(String, String, String)>),
    /// Liée à un bulletin (`true`), ou plus liée.
    Bulletin(bool),
    Resolved,
    /// Fin du report, UTC, `AAAA-MM-JJ HH:MI`.
    Snoozed(String),
    Spam,
    Closed,
    Reopened,
    Woken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEvent {
    pub id: String,
    /// UTC, `AAAA-MM-JJ HH:MI`.
    pub at: String,
    pub at_us: i64,
    pub actor: Actor,
    pub change: Change,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    at: String,
    at_us: i64,
    kind: String,
    actor_kind: String,
    actor_name: Option<String>,
    agent_name: Option<String>,
    rule_name: Option<String>,
    tag_id: Option<String>,
    priority: Option<String>,
    language: Option<String>,
    linked: bool,
    follow_up: bool,
    chosen: bool,
    item: Option<(String, String, String)>,
    status: Option<String>,
    until: Option<String>,
}

/// Événements de la demande `conversation` pour la tranche de messages affichée, du plus ancien au plus récent, au plus
/// `CONVERSATION_PAGE_MAX_EVENTS` (les plus récents). `first` : premier message affiché, s'il en existe de plus anciens ;
/// `before` : premier message de la tranche suivante. Ainsi chaque événement est sur une page et une seule.
/// Écartés ici, pour ne pas compter dans la borne : la mise en attente après une réponse, et le passage à « ouverte » qui ne
/// rouvre ni ne réveille rien (création, retour d'un client attendu). Un contenu inconnu est ignoré.
pub(crate) async fn read(
    conn: &mut PgConnection,
    conversation: &str,
    first: Option<&str>,
    before: Option<&str>,
) -> Result<Vec<TimelineEvent>, RepoError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT e.id::text AS id, to_char(e.at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at,
                (extract(epoch FROM e.at) * 1000000)::bigint AS at_us, e.type AS kind, e.actor_kind,
                a.display_name AS actor_name, t.display_name AS agent_name, r.name AS rule_name, e.payload->>'tag_id' AS tag_id,
                e.payload->>'priority' AS priority, e.payload->>'language' AS language,
                e.payload->>'bulletin_id' IS NOT NULL AS linked, e.payload->>'follow_up' IS NOT NULL AS follow_up,
                e.payload->>'item_id' IS NOT NULL AS chosen,
                CASE WHEN i.id IS NOT NULL THEN ROW(i.label_fr, i.label_ar, i.label_en) END AS item,
                CASE WHEN e.payload->>'status' = 'open'
                     THEN CASE WHEN p.status = 'snoozed' THEN 'woken' ELSE 'reopened' END
                     ELSE e.payload->>'status' END AS status,
                CASE WHEN e.payload->>'until_us' ~ '^[0-9]{1,18}$'
                     THEN to_char(('epoch'::timestamptz + (e.payload->>'until_us')::bigint * interval '1 microsecond')
                                  AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') END AS until
         FROM conversation_events e
         LEFT JOIN agents a ON e.actor_kind = 'agent' AND a.id = e.actor_id
         LEFT JOIN agents t ON t.id::text = e.payload->>'agent_id'
         LEFT JOIN routing_rules r ON r.id::text = e.payload->>'rule_id'
         LEFT JOIN catalogue_items i ON i.id::text = e.payload->>'item_id'
         LEFT JOIN LATERAL (SELECT q.payload->>'status' AS status FROM conversation_events q
                            WHERE e.type = 'StatusChanged' AND e.payload->>'status' = 'open'
                              AND q.conversation_id = e.conversation_id AND q.type = 'StatusChanged'
                              AND (q.at, q.id) < (e.at, e.id)
                            ORDER BY q.at DESC, q.id DESC LIMIT 1) p ON true
         WHERE e.conversation_id = $1::uuid
           AND e.type IN ('Assigned', 'Unassigned', 'Tagged', 'Untagged', 'PriorityChanged', 'LanguageChanged',
                          'LinkedToBulletin', 'ProductChanged', 'ThemeChanged', 'StatusChanged')
           AND ($2::uuid IS NULL OR e.at >= (SELECT m.created_at FROM messages m WHERE m.id = $2::uuid))
           AND ($3::uuid IS NULL OR e.at < (SELECT m.created_at FROM messages m
                                            WHERE m.id = $3::uuid AND m.conversation_id = $1::uuid))
           AND (e.type <> 'StatusChanged' OR (e.payload->>'status' <> 'pending'
                AND (e.payload->>'status' <> 'open' OR p.status IN ('snoozed', 'resolved', 'closed', 'spam'))))
         ORDER BY e.at DESC, e.id DESC LIMIT $4",
    )
    .bind(conversation)
    .bind(first)
    .bind(before)
    .bind(i64::from(limits::CONVERSATION_PAGE_MAX_EVENTS))
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().rev().filter_map(event).collect())
}

fn event(row: Row) -> Option<TimelineEvent> {
    let actor = match row.actor_kind.as_str() {
        "agent" => Actor::Agent(row.actor_name?),
        "contact" => Actor::Contact,
        _ => Actor::Automatic,
    };
    let tag = || TagId::parse(row.tag_id.as_deref()?).ok();
    let change = match row.kind.as_str() {
        "Assigned" if row.follow_up => Change::GivenBack(row.agent_name?),
        "Assigned" => Change::Assigned(row.agent_name?, row.rule_name),
        "Unassigned" => Change::Unassigned(row.agent_name?),
        "Tagged" => Change::Tagged(tag()?),
        "Untagged" => Change::Untagged(tag()?),
        "PriorityChanged" => Change::Priority(Priority::parse(row.priority.as_deref()?)?, row.rule_name),
        "LanguageChanged" => Change::Language(Locale::parse(row.language.as_deref()?).ok()?.as_str().to_owned()),
        "LinkedToBulletin" => Change::Bulletin(row.linked),
        "ProductChanged" | "ThemeChanged" if row.chosen != row.item.is_some() => return None,
        "ProductChanged" => Change::Classified(CatalogueField::Product, row.item),
        "ThemeChanged" => Change::Classified(CatalogueField::Theme, row.item),
        "StatusChanged" => match row.status.as_deref()? {
            "resolved" => Change::Resolved,
            "snoozed" => Change::Snoozed(row.until?),
            "spam" => Change::Spam,
            "closed" => Change::Closed,
            "reopened" => Change::Reopened,
            "woken" => Change::Woken,
            _ => return None,
        },
        _ => return None,
    };
    Some(TimelineEvent { id: row.id, at: row.at, at_us: row.at_us, actor, change })
}
