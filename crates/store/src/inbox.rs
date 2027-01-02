//! Liste de l'inbox (P1-T8a, SPEC F-INBOX-1 et 2), en lecture seule. Tri par priorité, puis par ancienneté de la
//! dernière activité ; pagination par clé `(priorité, updated_at, id)` après une conversation donnée par son numéro.
//! Tri « récentes » (P1-T14) : dernière activité d'abord, clé `(updated_at, id)` décroissante.
//! Limite acceptée : une conversation qui change entre deux pages peut y sauter ou s'y répéter.

use domain::conversation::Priority;
use domain::inbox::{AssigneeFilter, ChannelFilter, CodeFilter, InboxSort, InboxView, LanguageFilter, ReplyFilter};
use domain::sla::SlaPolicy;
use domain::{AgentId, ConversationNumber, MessageId, TagId, Timestamp, limits};
use sqlx::PgConnection;

use crate::conversation::RepoError;

/// Une ligne de l'inbox ; textes tels qu'en base, à neutraliser et échapper à l'affichage.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct InboxRow {
    pub number: i64,
    pub subject: String,
    pub contact_name: Option<String>,
    pub contact_email: Option<String>,
    pub status: String,
    pub assignee: Option<String>,
    /// Le collègue qui a cette demande en cours est absent (P1-T24) ; jamais l'agent qui lit la liste.
    pub absent: bool,
    /// UTC, `AAAA-MM-JJ HH:MI`.
    pub updated: String,
    /// Même instant, en microsecondes UTC depuis l'epoch (heure relative de la liste).
    pub updated_us: i64,
    /// Marques du dernier email reçu.
    pub from_junk: bool,
    pub sender_mismatch: bool,
    pub suspicious: bool,
    /// `conv_priority`, en texte.
    pub priority: String,
    /// Début du dernier message reçu ou de la dernière réponse publique en file ou envoyée (texte nouveau s'il est
    /// stocké et non vide). `None` sans message. Jamais une note interne, ni une réponse annulée ou en échec (elle n'a pas atteint le contact).
    pub preview: Option<String>,
    /// Conversation ouverte dont le dernier message vient du contact (il n'y a pas d'état lu/non lu par agent).
    pub awaiting_reply: bool,
    /// L'aperçu vient d'une réponse de l'équipe, pas d'un message reçu.
    pub preview_ours: bool,
    /// La dernière réponse n'est pas partie, et personne n'a écrit depuis.
    pub send_failed: bool,
    /// L'agent qui lit la liste a un brouillon non vide sur cette demande : une réponse est prête, pas encore envoyée.
    pub reply_ready: bool,
    /// Une note de cette demande nomme l'agent qui lit la liste, et il ne l'a pas encore ouverte depuis (P1-T10c).
    pub mention_unseen: bool,
    /// Échéance SLA (F-SLA-1, P2-T4c) d'une demande ouverte, lue par `conversation_sla` (migration 0090).
    #[sqlx(try_from = "Option<String>")]
    pub sla: SlaMark,
}

/// Où en est une demande vis-à-vis de ses échéances SLA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlaMark {
    /// Aucune échéance proche, ou demande qui n'est pas ouverte.
    OnTime,
    /// Prochaine échéance dans `SlaClock::soon`.
    Soon,
    /// Échéance passée.
    Late,
}

impl TryFrom<Option<String>> for SlaMark {
    type Error = &'static str;

    fn try_from(value: Option<String>) -> Result<Self, Self::Error> {
        match value.as_deref() {
            None => Ok(Self::OnTime),
            Some("soon") => Ok(Self::Soon),
            Some("late") => Ok(Self::Late),
            Some(_) => Err("état SLA inconnu"),
        }
    }
}

/// Lecture des échéances SLA (F-SLA-1, P2-T4c) : les objectifs de chaque priorité et l'instant de la lecture. La règle
/// est écrite une seule fois, dans la fonction SQL `conversation_due` (migration 0212), que lit `conversation_sla` ; les
/// colonnes `*_due_at` restent vides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlaClock {
    pub policy: SlaPolicy,
    /// Seuil « bientôt en retard » (`Reminders::soon`).
    pub soon: std::time::Duration,
    pub now: Timestamp,
}

impl SlaClock {
    /// Paramètres liés à la requête. Au-delà du plus grand instant représentable, la fin de « bientôt » y est ramenée.
    fn binds(self) -> SlaBinds {
        let micros = |d: std::time::Duration| i64::try_from(d.as_micros()).unwrap_or(i64::MAX);
        let targets = Priority::ALL.map(|p| (p.as_str(), self.policy.targets(p)));
        let soon = self.now.checked_add(self.soon).unwrap_or(Timestamp::MAX);
        SlaBinds {
            priorities: targets.iter().map(|(p, _)| *p).collect(),
            first: targets.iter().map(|(_, t)| micros(t.first_response())).collect(),
            resolve: targets.iter().map(|(_, t)| micros(t.resolution())).collect(),
            now: self.now.as_unix_micros(),
            soon: soon.as_unix_micros(),
        }
    }
}

/// Priorités et leurs objectifs de première réponse et de résolution (µs), maintenant et fin de « bientôt » (µs UTC).
struct SlaBinds {
    priorities: Vec<&'static str>,
    first: Vec<i64>,
    resolve: Vec<i64>,
    now: i64,
    soon: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxPage {
    pub rows: Vec<InboxRow>,
    /// Numéro de la dernière ligne s'il reste des conversations après.
    pub next: Option<i64>,
}

/// Filtres de la liste (F-INBOX-2), tous facultatifs et cumulés entre eux et avec la vue : une demande doit les passer tous.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListFilter {
    pub tag: Option<TagId>,
    pub priority: Option<Priority>,
    pub assignee: Option<AssigneeFilter>,
    /// Seulement les demandes créées avant cet instant (`AgeFilter::cutoff`).
    pub created_before: Option<Timestamp>,
    pub reply: Option<ReplyFilter>,
    pub language: Option<LanguageFilter>,
    pub channel: Option<ChannelFilter>,
    pub product: Option<CodeFilter>,
    pub theme: Option<CodeFilter>,
    /// `None` : le tri par défaut, par priorité puis par ancienneté de la dernière activité.
    pub sort: Option<InboxSort>,
}

pub async fn list(
    conn: &mut PgConnection,
    view: InboxView,
    me: AgentId,
    after: Option<ConversationNumber>,
    filter: ListFilter,
    sla: SlaClock,
) -> Result<InboxPage, RepoError> {
    let sla = sla.binds();
    let after = after.map(|n| i64::try_from(n.get())).transpose().map_err(|_| RepoError::Corrupt)?;
    // `page` choisit d'abord les demandes de la page ; contact, aperçu et marques ne sont lus que pour elles, et non
    // pour toute la vue avant le tri (budget de vitesse, P2-T20). Tri « récentes » : le curseur est une comparaison de
    // lignes, que l'index `(status, updated_at DESC, id DESC)` sait suivre ; un numéro inconnu la rend nulle (page vide).
    // `sla` lit toutes les demandes ouvertes, donc seulement pour les vues « En retard » et « Bientôt en retard » (une CTE
    // jamais lue n'est pas calculée) ; l'échéance montrée sur chaque ligne ne se calcule que pour la page (P2-T56a).
    // `OFFSET 0` oblige PostgreSQL à partir des lignes de la page : sans lui, il peut préférer calculer toutes les demandes
    // ouvertes puis les joindre (51 ms mesurées au lieu de 4 sur 36 000 demandes).
    let mut rows: Vec<InboxRow> = sqlx::query_as(
        "WITH cursor AS (SELECT priority, updated_at, id FROM conversations WHERE number = $3),
         sla AS MATERIALIZED (SELECT * FROM conversation_sla($15, $16, $17, $18, $19)),
         instants AS (SELECT 'epoch'::timestamptz + $18::bigint * interval '1 microsecond' AS now,
                             'epoch'::timestamptz + $19::bigint * interval '1 microsecond' AS soon),
         page AS (
           SELECT c.id, c.channel, c.confirmed_email, c.reply_email, c.number, c.subject, c.contact_id, c.status, c.assignee_id, c.updated_at, c.priority
           FROM conversations c
           WHERE CASE $1
                   WHEN 'unassigned' THEN c.status = 'open' AND c.assignee_id IS NULL
                   WHEN 'mine' THEN c.assignee_id = $2::uuid AND c.status = 'open'
                   WHEN 'mine-pending' THEN c.assignee_id = $2::uuid AND c.status = 'pending'
                   WHEN 'mine-snoozed' THEN c.assignee_id = $2::uuid AND c.status = 'snoozed'
                   WHEN 'pending' THEN c.status = 'pending'
                   WHEN 'open' THEN c.status = 'open'
                   WHEN 'resolved' THEN c.status = 'resolved'
                   WHEN 'spam' THEN c.status = 'spam'
                   WHEN 'snoozed' THEN c.status = 'snoozed'
                   WHEN 'mentions' THEN EXISTS (SELECT 1 FROM note_mentions nm
                                                WHERE nm.conversation_id = c.id AND nm.agent_id = $2::uuid)
                   WHEN 'late' THEN c.status = 'open' AND c.id IN (SELECT s.conversation_id FROM sla s WHERE s.sla = 'late')
                   WHEN 'soon' THEN c.status = 'open' AND c.id IN (SELECT s.conversation_id FROM sla s WHERE s.sla = 'soon')
                   ELSE false
                 END
             AND ($6::uuid IS NULL OR EXISTS (SELECT 1 FROM conversation_tags t WHERE t.conversation_id = c.id AND t.tag_id = $6::uuid))
             AND ($7::text IS NULL OR c.priority = $7::conv_priority)
             AND (NOT $8 OR c.assignee_id IS NULL)
             AND ($9::uuid IS NULL OR c.assignee_id = $9::uuid)
             AND (NOT $23 OR c.assignee_id IN (SELECT g.id FROM agents g WHERE g.id <> $2::uuid AND NOT g.available))
             AND ($10::bigint IS NULL OR c.created_at < 'epoch'::timestamptz + $10::bigint * interval '1 microsecond')
             AND (NOT $11 OR (c.status = 'open' AND 'inbound' = (
                    SELECT m.kind::text FROM messages m
                    WHERE m.conversation_id = c.id
                      AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))
                    ORDER BY m.created_at DESC, m.id DESC LIMIT 1)))
             AND ($13::text IS NULL OR c.language = $13::text)
             AND (NOT $14 OR c.language IS NULL)
             AND ($20::text IS NULL OR c.channel = $20::conv_channel)
             AND ($21::text IS NULL OR CASE $21 WHEN '-' THEN c.product IS NULL ELSE c.product = $21 END)
             AND ($22::text IS NULL OR CASE $22 WHEN '-' THEN c.topic IS NULL ELSE c.topic = $22 END)
             AND ($3::bigint IS NULL OR CASE WHEN $12
                  THEN (c.updated_at, c.id) < ((SELECT k.updated_at FROM cursor k), (SELECT k.id FROM cursor k))
                  ELSE EXISTS (SELECT 1 FROM cursor k WHERE c.priority < k.priority
                               OR (c.priority = k.priority AND (c.updated_at, c.id) > (k.updated_at, k.id)))
                END)
           ORDER BY CASE WHEN $12 THEN NULL ELSE c.priority END DESC,
                    CASE WHEN $12 THEN c.updated_at END DESC, CASE WHEN $12 THEN c.id END DESC,
                    c.updated_at, c.id
           LIMIT $4)
         SELECT c.number, c.subject, ct.display_name AS contact_name,
                coalesce((SELECT ce.email::text FROM contact_emails ce WHERE ce.contact_id = c.contact_id
                          ORDER BY ce.status = 'bouncing', ce.email = c.confirmed_email DESC NULLS LAST, ce.email = c.reply_email DESC NULLS LAST, ce.created_at, ce.email LIMIT 1),
                         CASE WHEN c.channel = 'widget' THEN ct.unverified_email::text END) AS contact_email,
                c.status::text AS status, a.display_name AS assignee,
                coalesce(NOT a.available AND a.id <> $2::uuid AND c.status IN ('open', 'pending', 'snoozed'), false) AS absent,
                to_char(c.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated,
                (extract(epoch FROM c.updated_at) * 1000000)::bigint AS updated_us,
                coalesce(e.from_junk, false) AS from_junk, coalesce(e.sender_mismatch, false) AS sender_mismatch,
                coalesce(cardinality(e.suspicion) > 0, false) AS suspicious, c.priority::text AS priority,
                left(CASE WHEN p.new_text ~ '[^[:space:]]' THEN p.new_text ELSE p.body END, $5) AS preview,
                coalesce(c.status = 'open' AND p.kind = 'inbound', false) AS awaiting_reply,
                coalesce(p.kind = 'public_reply', false) AS preview_ours,
                coalesce((SELECT c.status IN ('open', 'pending', 'snoozed') AND m.delivery = 'failed' AND NOT EXISTS (SELECT 1 FROM outbox o
                                  WHERE o.kind = 'send_email' AND o.message_id = m.id AND o.send_error = 'unknown_result')
                          FROM messages m
                          WHERE m.conversation_id = c.id
                            -- Un avis de non-remise ou une réponse automatique arrive après le refus : ne compte que ce qu'une
                            -- personne a écrit.
                            AND ((m.kind = 'inbound' AND NOT EXISTS (SELECT 1 FROM email_meta x
                                    WHERE x.message_id_pk = m.id AND x.category <> 'human'))
                                 OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent', 'failed', 'held')))
                          ORDER BY m.created_at DESC, m.id DESC LIMIT 1), false) AS send_failed,
                EXISTS (SELECT 1 FROM drafts d WHERE d.conversation_id = c.id AND d.agent_id = $2::uuid
                        AND d.body IS NOT NULL) AS reply_ready,
                EXISTS (SELECT 1 FROM note_mentions nm WHERE nm.conversation_id = c.id AND nm.agent_id = $2::uuid
                        AND nm.seen_at IS NULL) AS mention_unseen,
                CASE WHEN due.at <= i.now THEN 'late' WHEN due.at <= i.soon THEN 'soon' END AS sla
         FROM page c
         CROSS JOIN instants i
         LEFT JOIN LATERAL (SELECT d.due AS at FROM conversation_due($15, $16, $17) d
                            WHERE d.conversation_id = c.id AND d.status = 'open' OFFSET 0) due ON true
         JOIN contacts ct ON ct.id = c.contact_id
         LEFT JOIN agents a ON a.id = c.assignee_id
         LEFT JOIN LATERAL (SELECT em.from_junk, em.sender_mismatch, em.suspicion FROM messages m
                            JOIN email_meta em ON em.message_id_pk = m.id
                            WHERE m.conversation_id = c.id ORDER BY m.created_at DESC, m.id DESC LIMIT 1) e ON true
         LEFT JOIN LATERAL (SELECT m.kind::text AS kind, m.body_new_text AS new_text, m.body_text AS body FROM messages m
                            WHERE m.conversation_id = c.id
                              AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))
                            ORDER BY m.created_at DESC, m.id DESC LIMIT 1) p ON true
         ORDER BY CASE WHEN $12 THEN NULL ELSE c.priority END DESC,
                  CASE WHEN $12 THEN c.updated_at END DESC, CASE WHEN $12 THEN c.id END DESC,
                  c.updated_at, c.id",
    )
    .bind(view.as_str())
    .bind(me.to_string())
    .bind(after)
    .bind(i64::from(limits::INBOX_PAGE_MAX) + 1)
    .bind(i32::from(limits::INBOX_PREVIEW_CHARS))
    .bind(filter.tag.map(|t| t.as_uuid().to_string()))
    .bind(filter.priority.map(Priority::as_str))
    .bind(filter.assignee == Some(AssigneeFilter::Unassigned))
    .bind(match filter.assignee {
        Some(AssigneeFilter::Me) => Some(me.to_string()),
        Some(AssigneeFilter::Agent(agent)) => Some(agent.to_string()),
        Some(AssigneeFilter::Unassigned | AssigneeFilter::Away) | None => None,
    })
    .bind(filter.created_before.map(|t| t.as_unix_micros()))
    .bind(filter.reply == Some(ReplyFilter::Awaited))
    .bind(filter.sort == Some(InboxSort::Recent))
    .bind(match filter.language {
        Some(LanguageFilter::Is(locale)) => Some(locale.as_str().to_owned()),
        Some(LanguageFilter::Unknown) | None => None,
    })
    .bind(filter.language == Some(LanguageFilter::Unknown))
    .bind(&sla.priorities)
    .bind(&sla.first)
    .bind(&sla.resolve)
    .bind(sla.now)
    .bind(sla.soon)
    .bind(filter.channel.map(ChannelFilter::as_str))
    .bind(filter.product.as_ref().map(CodeFilter::as_str))
    .bind(filter.theme.as_ref().map(CodeFilter::as_str))
    .bind(filter.assignee == Some(AssigneeFilter::Away))
    // Sans nom, donc planifiée avec les vraies valeurs (comme `search`) : le plan générique, possible après cinq exécutions,
    // ne connaît pas la vue demandée et relit toute la table (110 ms mesurées au lieu de 4 sur 360 000 demandes).
    .persistent(false)
    .fetch_all(conn)
    .await?;
    let full = rows.len() > usize::from(limits::INBOX_PAGE_MAX);
    rows.truncate(usize::from(limits::INBOX_PAGE_MAX));
    let next = if full { rows.last().map(|r| r.number) } else { None };
    Ok(InboxPage { rows, next })
}

/// Étiquettes posées sur une conversation (au plus `limits::MAX_TAGS_PER_CONVERSATION`), lues sur la connexion de la page.
pub async fn conversation_tags(conn: &mut PgConnection, conversation_id: &str) -> Result<Vec<TagId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT tag_id::text FROM conversation_tags WHERE conversation_id = $1::uuid ORDER BY tag_id LIMIT $2",
    )
    .bind(conversation_id)
    .bind(i64::try_from(limits::MAX_TAGS_PER_CONVERSATION).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(conn)
    .await?;
    ids.iter().map(|id| TagId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// Nombre de conversations de chaque vue comptée. Pas de compteur pour *Résolues* ni *Spam* : elles grossissent sans borne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct ViewCounts {
    pub unassigned: i64,
    pub mine: i64,
    pub pending: i64,
    pub open: i64,
    pub snoozed: i64,
    /// Mes demandes en attente du contact, et en pause (P1-T22c) ; `mine` : celles à traiter.
    pub mine_pending: i64,
    pub mine_snoozed: i64,
    /// Demandes, de tout statut, où une mention de moi n'est pas encore lue (P1-T10c).
    pub mentions: i64,
    /// Demandes en retard et bientôt en retard (P2-T4c, `conversation_sla`, comme la liste).
    pub late: i64,
    pub soon: i64,
    /// Demandes à traiter d'un collègue absent (P1-T24, comme le filtre `AssigneeFilter::Away`).
    pub absent: i64,
}

/// Demandes en retard et bientôt en retard, de toute l'équipe : les mêmes pour chaque agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct LateCounts {
    pub late: i64,
    pub soon: i64,
}

/// Compte les demandes en retard et bientôt en retard. Lit toutes les demandes ouvertes : le plus cher des compteurs.
pub async fn late_counts(conn: &mut PgConnection, sla: SlaClock) -> Result<LateCounts, RepoError> {
    let sla = sla.binds();
    let counts = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE s.sla = 'late') AS late, count(*) FILTER (WHERE s.sla = 'soon') AS soon
         FROM conversation_sla($1, $2, $3, $4, $5) s",
    )
    .bind(&sla.priorities)
    .bind(&sla.first)
    .bind(&sla.resolve)
    .bind(sla.now)
    .bind(sla.soon)
    .fetch_one(conn)
    .await?;
    Ok(counts)
}

/// Compteurs des vues en une seule requête (`late` : ceux des retards, déjà lus), sur les conversations `open`, `pending`
/// ou `snoozed` seulement, sauf `mentions` (tout statut, mentions non lues seulement). Mêmes conditions que `list` (un test
/// les compare).
pub async fn counts(conn: &mut PgConnection, me: AgentId, late: LateCounts) -> Result<ViewCounts, RepoError> {
    let counts = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE c.status = 'open' AND c.assignee_id IS NULL) AS unassigned,
                count(*) FILTER (WHERE c.status = 'open' AND c.assignee_id = $1::uuid) AS mine,
                count(*) FILTER (WHERE c.status = 'pending') AS pending,
                count(*) FILTER (WHERE c.status = 'open') AS open,
                count(*) FILTER (WHERE c.status = 'snoozed') AS snoozed,
                count(*) FILTER (WHERE c.status = 'pending' AND c.assignee_id = $1::uuid) AS mine_pending,
                count(*) FILTER (WHERE c.status = 'snoozed' AND c.assignee_id = $1::uuid) AS mine_snoozed,
                count(*) FILTER (WHERE c.status = 'open' AND c.assignee_id IN (SELECT g.id FROM agents g WHERE g.id <> $1::uuid AND NOT g.available)) AS absent,
                (SELECT count(DISTINCT nm.conversation_id) FROM note_mentions nm
                 WHERE nm.agent_id = $1::uuid AND nm.seen_at IS NULL) AS mentions,
                $2::bigint AS late, $3::bigint AS soon
         FROM conversations c
         WHERE c.status IN ('open', 'pending', 'snoozed')",
    )
    .bind(me.to_string())
    .bind(late.late)
    .bind(late.soon)
    .fetch_one(conn)
    .await?;
    Ok(counts)
}

/// Une conversation et ses derniers messages (P1-T8b), textes tels qu'en base.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ConversationHead {
    pub id: String,
    pub subject: String,
    pub status: String,
    pub contact_name: Option<String>,
    pub contact_email: Option<String>,
    /// `contact_email` est marquée vérifiée, ou prouvée par ses emails dans cette demande (`recipient::proven`) ; faux
    /// sans adresse.
    pub contact_email_confirmed: bool,
    /// Adresses du contact « en échec » (P2-T27), montrées même quand aucune autre ne reste : (adresse, depuis quand en
    /// microsecondes, 0 si inconnu : désigne cet échec au bouton « Réessayer » ; jour UTC).
    pub bouncing: Vec<(String, i64, Option<String>)>,
    /// Les adresses du contact qui marchent (P1-T16b), de la plus ancienne à la plus récente, `contact_email` comprise.
    pub addresses: Vec<String>,
    /// Fiche avec une adresse à elle, donc pas effacée : une autre peut y être rangée (P1-T16b).
    pub mergeable: bool,
    /// Ce que l'équipe sait de la personne (P1-T16d) : langue, mosquée liée, notes.
    pub contact_language: Option<String>,
    pub contact_mosque: Option<String>,
    pub contact_notes: Option<String>,
    /// Fiche ni effacée ni en cours d'effacement : elle peut être corrigée.
    pub editable: bool,
    /// Demande du formulaire de contact : son adresse a été tapée par la personne, ou par une autre.
    pub from_form: bool,
    /// « Ce n'est pas moi » (P3-T3b) : seul motif qui range une demande du formulaire en indésirable au nom du système.
    pub disowned: bool,
    /// Version lue, que le formulaire de réponse renvoie (P1-T9a : une réponse par version).
    pub version: i64,
    /// Agent assigné (P1-T11a), et priorité (`conv_priority`).
    pub assignee_id: Option<String>,
    /// Nom affiché de l'agent assigné (lecture seule d'un `viewer`).
    pub assignee_name: Option<String>,
    /// L'agent assigné d'une demande en cours est absent (P1-T24).
    pub assignee_absent: bool,
    pub priority: String,
    /// Langue de la demande (P1-T13c), code en minuscules ; `None` : inconnue.
    pub language: Option<String>,
    /// Produit de la demande : code, puis nom en français, arabe et anglais (le code s'il n'est pas au catalogue). `None` :
    /// non précisé.
    pub product: Option<(String, String, String, String)>,
    /// Son thème (P2-T29b), de même.
    pub theme: Option<(String, String, String, String)>,
    /// Parcours du bot déclaré par le visiteur (P5-T4c2) : version, dernier bloc et sorties prises, à lire par
    /// `bot_trail::of_request`.
    pub bot: Option<(i64, String, Vec<String>)>,
    /// Une réponse au bot au moins n'a pas pu être lue (P5-T15d) ; les autres : `bot_trail::of_request`.
    pub bot_answers_lost: bool,
    /// Arrivée de la demande (P1-T22g), UTC, `AAAA-MM-JJ HH:MI`.
    pub received_at: String,
    /// Fin de la pause d'une demande reportée (P1-T20b), UTC, `AAAA-MM-JJ HH:MI`.
    pub snoozed_until: Option<String>,
    /// Boîte en marche parallèle (P2-T10a) : aucune réponse ne partira.
    pub parallel: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MessageRow {
    pub id: String,
    /// UTC, `AAAA-MM-JJ HH:MI`.
    pub at: String,
    /// Même instant, en microsecondes UTC depuis l'epoch (« aujourd'hui » : l'heure seule suffit).
    pub at_us: i64,
    pub kind: String,
    pub body: String,
    pub author_name: Option<String>,
    /// Agent auteur d'une réponse : lui seul peut l'annuler (F-MAIL-OUT-4).
    pub author_agent_id: Option<String>,
    /// Adresse réelle de l'expéditeur d'un email reçu (`email_meta.from_address`).
    pub from_address: Option<String>,
    pub sender_mismatch: bool,
    /// Rattaché par les en-têtes ou le sujet sans DMARC prouvé pour l'expéditeur (relecture du 7 déc., S1).
    pub attached_unverified: bool,
    pub suspicion: Vec<String>,
    pub from_junk: bool,
    /// Texte nouveau (P1-T6a), s'il diffère du corps complet.
    pub new_text: Option<String>,
    /// Un HTML nettoyé existe (affiché par `message_html`, dans une iframe isolée).
    pub has_html: bool,
    /// HTML nettoyé d'un email mis en page (P1-T23c), à lire par `mail::letter` : tableaux ou titres, rien de cité.
    #[sqlx(default)]
    pub letter: Option<String>,
    /// `message_delivery`, avec `unknown` pour un message en échec dont une tentative a un résultat inconnu (P1-T9c) : il est
    /// peut-être arrivé, même si un renvoi a été refusé depuis.
    pub delivery: String,
    /// Réponse en échec : le code de sa dernière tentative (`outbox.send_error`), jamais le texte du serveur.
    pub send_error: Option<String>,
    /// Un renvoi humain est permis : la règle de `reply::resend_unknown` (dernière tentative inconnue, `REPLY_RESEND_MAX`).
    pub resendable: bool,
    /// Fin du délai d'annulation (µs depuis l'epoch) tant que la ligne d'envoi n'est pas réservée ; `None` sinon.
    pub cancel_until_us: Option<i64>,
    /// Note interne : les collègues qu'elle nomme (P1-T10b), par nom.
    pub mentioned: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationPage {
    pub head: ConversationHead,
    /// Du plus ancien au plus récent, au plus `CONVERSATION_PAGE_MAX_MESSAGES`.
    pub messages: Vec<MessageRow>,
    /// Messages plus anciens non affichés.
    pub older: i64,
    /// Événements de la période affichée (P2-T30), du plus ancien au plus récent.
    pub events: Vec<crate::timeline::TimelineEvent>,
}

/// Les derniers messages d'une demande, ou ceux qui précèdent le message `before`. `None` : numéro inconnu, ou rien avant
/// `before` (inconnu, d'une autre demande, ou premier message).
pub async fn conversation(
    conn: &mut PgConnection,
    number: ConversationNumber,
    before: Option<&MessageId>,
) -> Result<Option<ConversationPage>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let before = before.map(ToString::to_string);
    let head: Option<ConversationHead> = sqlx::query_as(
        "SELECT c.id::text AS id, c.subject, c.status::text AS status, ct.display_name AS contact_name,
                NULL::text AS contact_email, false AS contact_email_confirmed, c.channel = 'widget' AS from_form,
                c.disowned_at IS NOT NULL AS disowned, c.version,
                c.assignee_id::text AS assignee_id, a.display_name AS assignee_name,
                coalesce(NOT a.available AND c.status IN ('open', 'pending', 'snoozed'), false) AS assignee_absent,
                c.priority::text AS priority,
                c.language, CASE WHEN c.product IS NOT NULL THEN ROW(c.product, coalesce(p.label_fr, c.product),
                    coalesce(p.label_ar, c.product), coalesce(p.label_en, c.product)) END AS product,
                CASE WHEN c.topic IS NOT NULL THEN ROW(c.topic, coalesce(h.label_fr, c.topic),
                    coalesce(h.label_ar, c.topic), coalesce(h.label_en, c.topic)) END AS theme,
                CASE WHEN c.bot_version IS NOT NULL THEN ROW(c.bot_version, c.bot_from, c.bot_path) END AS bot, c.bot_answers_lost,
                to_char(c.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS received_at,
                to_char(c.snoozed_until AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS snoozed_until,
                coalesce(b.send_mode = 'parallel', false) AS parallel,
                ARRAY(SELECT ROW(ce.email::text,
                                 coalesce((extract(epoch FROM ce.bounced_at) * 1000000)::bigint, 0),
                                 to_char(ce.bounced_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'))
                      FROM contact_emails ce WHERE ce.contact_id = c.contact_id AND ce.status = 'bouncing'
                      ORDER BY ce.created_at, ce.email) AS bouncing,
                ARRAY(SELECT ce.email::text FROM contact_emails ce WHERE ce.contact_id = c.contact_id AND ce.status <> 'bouncing'
                      ORDER BY ce.created_at, ce.email) AS addresses,
                ct.unverified_email IS NULL AND EXISTS (SELECT 1 FROM contact_emails ce WHERE ce.contact_id = ct.id) AS mergeable,
                ct.locale AS contact_language, ct.mosque_ref AS contact_mosque, ct.notes AS contact_notes,
                ct.erased_at IS NULL AND NOT EXISTS (SELECT 1 FROM erasure_followups f WHERE f.contact_id = ct.id) AS editable
         FROM conversations c JOIN contacts ct ON ct.id = c.contact_id LEFT JOIN agents a ON a.id = c.assignee_id
         LEFT JOIN mailboxes b ON b.id = c.mailbox_id
         LEFT JOIN catalogue_items p ON p.kind = 'product' AND p.slug = c.product
         LEFT JOIN catalogue_items h ON h.kind = 'theme' AND h.slug = c.topic
         WHERE c.number = $1",
    )
    .bind(number)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(mut head) = head else { return Ok(None) };
    // Même lecture que l'envoi (`recipient::primary`) : l'agent voit l'adresse à laquelle sa réponse partira.
    if let Some(recipient) = crate::recipient::primary(&mut *conn, &head.id).await? {
        head.contact_email_confirmed =
            recipient.verified || crate::recipient::proven(&mut *conn, &head.id, &recipient.email).await?;
        // Un email prouvé de cette adresse, venu ensuite, l'emporte.
        head.disowned = head.disowned && !head.contact_email_confirmed;
        head.contact_email = Some(recipient.email);
    }
    let mut messages: Vec<MessageRow> = sqlx::query_as(
        "SELECT m.id::text AS id, to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at,
                (extract(epoch FROM m.created_at) * 1000000)::bigint AS at_us, m.kind::text AS kind,
                m.body_text AS body, coalesce(a.display_name, ct.display_name, card.display_name) AS author_name, m.author_agent_id::text AS author_agent_id,
                e.from_address::text AS from_address, coalesce(e.sender_mismatch, false) AS sender_mismatch,
                coalesce(e.attached_unverified, false) AS attached_unverified, coalesce(e.suspicion, '{}') AS suspicion, coalesce(e.from_junk, false) AS from_junk,
                m.body_new_text AS new_text, m.body_html_clean IS NOT NULL AS has_html,
                CASE WHEN m.delivery = 'failed' AND EXISTS (SELECT 1 FROM outbox o
                         WHERE o.kind = 'send_email' AND o.message_id = m.id AND o.send_error = 'unknown_result')
                     THEN 'unknown' ELSE m.delivery::text END AS delivery,
                CASE WHEN m.delivery = 'failed' THEN (SELECT o.send_error FROM outbox o
                         WHERE o.kind = 'send_email' AND o.message_id = m.id
                         ORDER BY o.created_at DESC, o.id DESC LIMIT 1) END AS send_error,
                m.delivery = 'failed' AND coalesce((SELECT o.send_error = 'unknown_result' AND count(*) OVER () <= $4 FROM outbox o
                         WHERE o.kind = 'send_email' AND o.message_id = m.id
                         ORDER BY o.created_at DESC, o.id DESC LIMIT 1), false) AS resendable,
                (SELECT (extract(epoch FROM o.not_before) * 1000000)::bigint FROM outbox o
                 WHERE o.kind = 'send_email' AND o.message_id = m.id AND m.delivery = 'queued'
                   AND o.attempts = 0 AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
                 ORDER BY o.created_at DESC LIMIT 1) AS cancel_until_us,
                ARRAY(SELECT a2.display_name FROM note_mentions nm JOIN agents a2 ON a2.id = nm.agent_id
                      WHERE nm.message_id = m.id ORDER BY a2.display_name, a2.id) AS mentioned
         FROM messages m
         LEFT JOIN agents a ON a.id = m.author_agent_id
         LEFT JOIN contacts ct ON ct.id = m.author_contact_id
         LEFT JOIN contacts card ON card.id = ct.merged_into
         LEFT JOIN email_meta e ON e.message_id_pk = m.id
         WHERE m.conversation_id = $1::uuid
           AND ($3::uuid IS NULL OR (m.created_at, m.id) < (SELECT b.created_at, b.id FROM messages b
                                                            WHERE b.id = $3::uuid AND b.conversation_id = $1::uuid))
         ORDER BY m.created_at DESC, m.id DESC LIMIT $2",
    )
    .bind(&head.id)
    .bind(i64::from(limits::CONVERSATION_PAGE_MAX_MESSAGES))
    .bind(&before)
    .bind(i64::from(limits::REPLY_RESEND_MAX))
    .fetch_all(&mut *conn)
    .await?;
    if before.is_some() && messages.is_empty() {
        return Ok(None);
    }
    letters(&mut *conn, &mut messages).await?;
    messages.reverse();
    let older: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM messages m JOIN messages f ON f.conversation_id = m.conversation_id
         WHERE f.id = $1::uuid AND (m.created_at, m.id) < (f.created_at, f.id)",
    )
    .bind(messages.first().map(|m| m.id.as_str()))
    .fetch_one(&mut *conn)
    .await?;
    // Événements de la même tranche (P2-T30) : de son premier message (s'il en reste avant) au repère `before`.
    let first = messages.first().filter(|_| older > 0).map(|m| m.id.as_str());
    let events = crate::timeline::read(conn, &head.id, first, before.as_deref()).await?;
    Ok(Some(ConversationPage { head, messages, older, events }))
}

/// Une autre demande de la même personne (P1-T15) : même contact, ou contact qui partage une de ses adresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherRequest {
    pub number: i64,
    pub subject: String,
    pub status: String,
    /// En cours : ouverte, en attente ou en pause.
    pub in_progress: bool,
    /// Demande d'un contact provisoire (adresse non confirmée) : rien ne prouve que c'est la même personne.
    pub unconfirmed: bool,
    pub assignee_name: Option<String>,
    /// Agent assigné (P1-T15c : confirmer l'envoi quand c'est un autre agent).
    pub assignee_id: Option<AgentId>,
    /// Une réponse y attend son envoi (`delivery = 'queued'`).
    pub reply_queued: bool,
    /// Ouverte par un message reçu après la fermeture de la demande lue : sa suite, pas un doublon.
    pub follows: bool,
    /// Réception, en microsecondes UTC.
    pub created_us: i64,
}

/// Les autres demandes de la même adresse, vues depuis une demande (SPEC F-CONV-2, F-WIDGET-4b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressRequests {
    /// Demande d'un contact provisoire (adresse non confirmée) : leur nombre seulement, rien de leur contenu.
    Hidden { total: i64 },
    /// Les `RECENT_REQUESTS_MAX` premières (confirmées en cours d'abord, puis les plus récentes), et les totaux exacts ;
    /// `in_progress` ne compte que les demandes en cours d'adresse confirmée ; `earlier` : une au moins est plus ancienne.
    Listed { created_us: i64, total: i64, in_progress: i64, earlier: bool, requests: Vec<OtherRequest> },
}

#[derive(sqlx::FromRow)]
struct AddressRow {
    provisional: bool,
    me_created_us: i64,
    total: i64,
    in_progress: i64,
    earlier: bool,
    number: Option<i64>,
    subject: Option<String>,
    status: Option<String>,
    other_in_progress: Option<bool>,
    unconfirmed: Option<bool>,
    assignee_name: Option<String>,
    assignee_id: Option<String>,
    reply_queued: Option<bool>,
    follows: Option<bool>,
    created_us: Option<i64>,
}

/// Les autres demandes de la personne de la conversation `id` : celles de son contact et de tout contact (fiche ou
/// provisoire) qui porte une de ses adresses, sans tenir compte de la casse. Un contact provisoire n'en voit que le
/// nombre. Conversation inconnue : liste vide.
pub async fn address_requests(conn: &mut PgConnection, id: &str) -> Result<AddressRequests, RepoError> {
    let rows: Vec<AddressRow> = sqlx::query_as(
        "WITH me AS (SELECT c.id, c.contact_id, c.created_at, ct.unverified_email IS NOT NULL AS provisional
                     FROM conversations c JOIN contacts ct ON ct.id = c.contact_id WHERE c.id = $1::uuid),
              addr AS (SELECT ce.email FROM contact_emails ce JOIN me ON ce.contact_id = me.contact_id
                       UNION SELECT ct.unverified_email FROM contacts ct JOIN me ON ct.id = me.contact_id
                       WHERE ct.unverified_email IS NOT NULL),
              kin AS (SELECT contact_id AS id FROM me
                      UNION SELECT ce.contact_id FROM contact_emails ce WHERE ce.email IN (SELECT email FROM addr)
                      UNION SELECT ct.id FROM contacts ct WHERE ct.unverified_email IN (SELECT email FROM addr)),
              other AS (SELECT c.id, c.number, c.subject, c.status, c.updated_at, c.created_at, c.assignee_id,
                               c.status IN ('open', 'pending', 'snoozed') AS in_progress,
                               ct.unverified_email IS NULL AS confirmed,
                               coalesce(c.previous_conversation_id = (SELECT id FROM me), false) AS follows,
                               EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = c.id AND m.delivery = 'queued') AS reply_queued
                        FROM conversations c JOIN kin ON kin.id = c.contact_id JOIN contacts ct ON ct.id = c.contact_id
                        WHERE c.id <> (SELECT id FROM me))
         SELECT me.provisional, (extract(epoch FROM me.created_at) * 1000000)::bigint AS me_created_us,
                count(o.id) OVER () AS total, count(o.id) FILTER (WHERE o.in_progress AND o.confirmed) OVER () AS in_progress,
                coalesce(bool_or((o.created_at, o.id) < (me.created_at, me.id)) OVER (), false) AS earlier,
                CASE WHEN me.provisional THEN NULL ELSE o.number END AS number, CASE WHEN me.provisional THEN NULL ELSE o.subject END AS subject,
                CASE WHEN me.provisional THEN NULL ELSE o.status::text END AS status, o.in_progress AS other_in_progress, NOT o.confirmed AS unconfirmed,
                CASE WHEN me.provisional THEN NULL ELSE a.display_name END AS assignee_name,
                CASE WHEN me.provisional THEN NULL ELSE o.assignee_id::text END AS assignee_id,
                CASE WHEN me.provisional THEN NULL ELSE o.reply_queued END AS reply_queued,
                CASE WHEN me.provisional THEN NULL ELSE o.follows END AS follows,
                CASE WHEN me.provisional THEN NULL ELSE (extract(epoch FROM o.created_at) * 1000000)::bigint END AS created_us
         FROM me LEFT JOIN other o ON true LEFT JOIN agents a ON a.id = o.assignee_id
         ORDER BY (o.in_progress AND o.confirmed) DESC NULLS LAST, (o.assignee_id IS NOT NULL OR o.reply_queued) DESC,
                  o.updated_at DESC, o.id DESC LIMIT $2",
    )
    .bind(id)
    .bind(i64::from(limits::RECENT_REQUESTS_MAX))
    .fetch_all(conn)
    .await?;
    let Some(first) = rows.first() else {
        return Ok(AddressRequests::Listed {
            created_us: 0,
            total: 0,
            in_progress: 0,
            earlier: false,
            requests: Vec::new(),
        });
    };
    if first.provisional {
        return Ok(AddressRequests::Hidden { total: first.total });
    }
    let (created_us, total) = (first.me_created_us, first.total);
    let (in_progress, earlier) = (first.in_progress, first.earlier);
    let mut requests = Vec::with_capacity(rows.len());
    for r in rows {
        let assignee_id = r.assignee_id.as_deref().map(AgentId::parse).transpose().map_err(|_| RepoError::Corrupt)?;
        let (
            Some(number),
            Some(subject),
            Some(status),
            Some(in_progress),
            Some(unconfirmed),
            Some(reply_queued),
            Some(follows),
            Some(created_us),
        ) = (
            r.number,
            r.subject,
            r.status,
            r.other_in_progress,
            r.unconfirmed,
            r.reply_queued,
            r.follows,
            r.created_us,
        )
        else {
            continue;
        };
        requests.push(OtherRequest {
            number,
            subject,
            status,
            in_progress,
            unconfirmed,
            assignee_name: r.assignee_name,
            assignee_id,
            reply_queued,
            follows,
            created_us,
        });
    }
    Ok(AddressRequests::Listed { created_us, total, in_progress, earlier, requests })
}

/// Une demande de la page d'historique (P1-T15b) ; textes tels qu'en base, à neutraliser et échapper à l'affichage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub number: i64,
    pub subject: String,
    pub status: String,
    /// Demande d'un contact provisoire (adresse non confirmée).
    pub unconfirmed: bool,
    pub assignee_name: Option<String>,
    /// Réception, UTC, `AAAA-MM-JJ`.
    pub received: String,
}

/// Historique de la même adresse, vu depuis une demande (SPEC F-CONTACT-2, F-WIDGET-4b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressHistory {
    /// Demande d'un contact provisoire : le nombre de ses autres demandes, rien de leur contenu.
    Hidden { others: i64 },
    /// Une page (au plus `limits::HISTORY_PAGE_MAX`), la plus récente d'abord ; `total` compte toutes les demandes,
    /// celle d'où l'on vient comprise ; `next` : numéro de la dernière ligne s'il en reste après.
    Listed { total: i64, rows: Vec<HistoryRow>, next: Option<i64> },
}

/// Toutes les demandes de la personne de la demande `number` (même règle que `address_requests`), par pages
/// de `limits::HISTORY_PAGE_MAX`, après la demande `before` (n'importe quelle demande, qui ne sert que de repère
/// `(created_at, id)` ; inconnue ou supprimée : page vide). Demande inconnue : `None`.
pub async fn address_history(
    conn: &mut PgConnection,
    number: ConversationNumber,
    before: Option<ConversationNumber>,
) -> Result<Option<AddressHistory>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let before = before.map(|n| i64::try_from(n.get())).transpose().map_err(|_| RepoError::Corrupt)?;
    // `kin` : même règle que `address_requests`. Curseur `(created_at, id)` ; un numéro inconnu le rend nul (page vide).
    let mut rows: Vec<HistoryLine> = sqlx::query_as(
        "WITH me AS (SELECT c.id, c.contact_id, ct.unverified_email IS NOT NULL AS provisional
                     FROM conversations c JOIN contacts ct ON ct.id = c.contact_id WHERE c.number = $1),
              addr AS (SELECT ce.email FROM contact_emails ce JOIN me ON ce.contact_id = me.contact_id
                       UNION SELECT ct.unverified_email FROM contacts ct JOIN me ON ct.id = me.contact_id
                       WHERE ct.unverified_email IS NOT NULL),
              kin AS (SELECT contact_id AS id FROM me
                      UNION SELECT ce.contact_id FROM contact_emails ce WHERE ce.email IN (SELECT email FROM addr)
                      UNION SELECT ct.id FROM contacts ct WHERE ct.unverified_email IN (SELECT email FROM addr)),
              mine AS (SELECT c.id, c.number, c.subject, c.status, c.created_at, c.assignee_id,
                              ct.unverified_email IS NOT NULL AS unconfirmed
                       FROM conversations c JOIN kin ON kin.id = c.contact_id JOIN contacts ct ON ct.id = c.contact_id),
              cursor AS (SELECT created_at, id FROM conversations WHERE number = $2),
              page AS (SELECT m.* FROM mine m
                       WHERE NOT (SELECT provisional FROM me)
                         AND ($2::bigint IS NULL OR (m.created_at, m.id) < ((SELECT k.created_at FROM cursor k), (SELECT k.id FROM cursor k)))
                       ORDER BY m.created_at DESC, m.id DESC LIMIT $3)
         SELECT me.provisional, (SELECT count(*) FROM mine) AS total, p.number, p.subject, p.status::text AS status,
                p.unconfirmed, a.display_name AS assignee_name,
                to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS received
         FROM me LEFT JOIN page p ON true LEFT JOIN agents a ON a.id = p.assignee_id
         ORDER BY p.created_at DESC NULLS LAST, p.id DESC",
    )
    .bind(number)
    .bind(before)
    .bind(i64::from(limits::HISTORY_PAGE_MAX) + 1)
    .fetch_all(conn)
    .await?;
    let Some(first) = rows.first() else { return Ok(None) };
    let (provisional, total) = (first.provisional, first.total);
    if provisional {
        return Ok(Some(AddressHistory::Hidden { others: total.saturating_sub(1) }));
    }
    let full = rows.len() > usize::from(limits::HISTORY_PAGE_MAX);
    rows.truncate(usize::from(limits::HISTORY_PAGE_MAX));
    let rows: Vec<HistoryRow> = rows
        .into_iter()
        .filter_map(|r| {
            Some(HistoryRow {
                number: r.number?,
                subject: r.subject?,
                status: r.status?,
                unconfirmed: r.unconfirmed?,
                assignee_name: r.assignee_name,
                received: r.received?,
            })
        })
        .collect();
    let next = if full { rows.last().map(|r| r.number) } else { None };
    Ok(Some(AddressHistory::Listed { total, rows, next }))
}

#[derive(sqlx::FromRow)]
struct HistoryLine {
    provisional: bool,
    total: i64,
    number: Option<i64>,
    subject: Option<String>,
    status: Option<String>,
    unconfirmed: Option<bool>,
    assignee_name: Option<String>,
    received: Option<String>,
}

/// Joint leur HTML aux emails reçus mis en page (P1-T23c), `CONVERSATION_LETTERS_MAX_KIB` au plus, les plus récents d'abord.
/// Jamais à un email qui cite un message : seul son texte sépare ce que la personne a écrit de ce qu'elle cite.
async fn letters(conn: &mut PgConnection, messages: &mut [MessageRow]) -> Result<(), RepoError> {
    let ids: Vec<&str> = messages
        .iter()
        .filter(|m| m.has_html && m.kind == "inbound" && m.new_text.is_none())
        .map(|m| m.id.as_str())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let found: Vec<(String, String)> = sqlx::query_as(
        // La somme se fait sur les tailles seules : aucun HTML n'est lu au-delà du plafond.
        "SELECT id::text, body_html_clean
         FROM (SELECT id, body_html_clean,
                      sum(octet_length(body_html_clean)) OVER (ORDER BY created_at DESC, id DESC) AS total
               FROM messages WHERE id = ANY($1::uuid[])) l
         WHERE CASE WHEN total <= $2 THEN body_html_clean ~ '<(table|h1|h2)[ >]' AND body_html_clean NOT LIKE '%<blockquote%'
                    ELSE false END",
    )
    .bind(&ids)
    .bind(i64::try_from(limits::CONVERSATION_LETTERS_MAX_KIB * 1024).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(conn)
    .await?;
    for (id, html) in found {
        if let Some(message) = messages.iter_mut().find(|m| m.id == id) {
            message.letter = Some(html);
        }
    }
    Ok(())
}

/// HTML nettoyé d'un message (P1-T6c), à nettoyer de nouveau avant l'affichage.
/// `None` : message inconnu, sans HTML, ou d'une autre conversation que `number`.
/// `message` : UUID déjà validé par l'appelant (sinon la requête échoue, sans rien lire).
pub async fn message_html(
    conn: &mut PgConnection,
    number: ConversationNumber,
    message: &str,
) -> Result<Option<String>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let found = sqlx::query_scalar(
        "SELECT m.body_html_clean
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.number = $1 AND m.id = $2::uuid AND m.body_html_clean IS NOT NULL",
    )
    .bind(number)
    .bind(message)
    .fetch_optional(conn)
    .await?;
    Ok(found)
}
