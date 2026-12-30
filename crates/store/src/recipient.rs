//! Destinataire d'une réponse (P1-T9b1) : l'adresse confirmée par le lien de suivi (P3-T3a), sinon celle de la demande (`reply_email` : d'où elle a été écrite, ou où l'on répondait avant une fusion de fiches, P1-T16b), sinon la première adresse du contact qui ne rebondit pas (`created_at`, puis
//! `email`) ; à défaut, pour une demande du formulaire, l'adresse que la personne y a tapée, jamais confirmée (P3-T1d3,
//! décision du propriétaire, 23 déc. 2026). La page de la conversation, la mise en file et l'envoi lisent ce même résultat : l'agent voit l'adresse
//! à laquelle la réponse partira. Le sous-select de la liste de l'inbox (`inbox::list`) suit la même règle, vérifiée par
//! `ac_p1_t9b_recipient_rule_shared_by_display_and_send`.

use sqlx::PgConnection;

use crate::conversation::RepoError;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Recipient {
    pub email: String,
    /// `contact_emails.status = 'verified'` (aucun code ne la pose encore ; voir aussi `proven`).
    pub verified: bool,
}

/// `None` : le contact n'a aucune adresse où répondre.
pub async fn primary(conn: &mut PgConnection, conversation_id: &str) -> Result<Option<Recipient>, RepoError> {
    Ok(sqlx::query_as(
        "SELECT coalesce(ce.email, ct.unverified_email)::text AS email, coalesce(ce.status = 'verified', false) AS verified
         FROM conversations c JOIN contacts ct ON ct.id = c.contact_id
         LEFT JOIN contact_emails ce ON ce.contact_id = c.contact_id AND ce.status <> 'bouncing'
         WHERE c.id = $1::uuid AND (ce.email IS NOT NULL OR (c.channel = 'widget' AND ct.unverified_email IS NOT NULL))
         ORDER BY ce.email = c.confirmed_email DESC NULLS LAST, ce.email = c.reply_email DESC NULLS LAST, ce.created_at, ce.email LIMIT 1",
    )
    .bind(conversation_id)
    .fetch_optional(&mut *conn)
    .await?)
}

/// `email` est prouvée dans cette demande (P1-T22i) : elle y a écrit, et tous ses emails y portent un DMARC `pass` du
/// serveur de confiance pour son domaine exact (même règle que `domain::auth::dmarc_aligned`), avec un seul expéditeur.
/// Une réponse automatique seule (« absent du bureau ») ne confirme rien : personne n'a répondu.
/// Le lien de suivi reçu à cette adresse et confirmé vaut un email d'une personne (P3-T3a).
/// Un seul email sans preuve suffit au doute : il peut venir d'un autre. DMARC prouve le domaine, pas la boîte. Sans `authserv_id` réglé, rien n'est prouvé.
pub async fn proven(conn: &mut PgConnection, conversation_id: &str, email: &str) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT coalesce(bool_and(coalesce(
                    e.auth_results->>'dmarc' = 'pass'
                    AND lower(e.auth_results->>'dmarc_from') = split_part(lower($2), '@', 2)
                    AND 'ambiguous_from' <> ALL (e.suspicion), false)), true)
                AND (coalesce(bool_or(e.category = 'human'), false)
                     OR coalesce((SELECT c.confirmed_email = $2::citext FROM conversations c WHERE c.id = $1::uuid), false))
         FROM messages m JOIN email_meta e ON e.message_id_pk = m.id
         WHERE m.conversation_id = $1::uuid AND e.from_address = $2::citext",
    )
    .bind(conversation_id)
    .bind(email)
    .fetch_one(&mut *conn)
    .await?)
}
