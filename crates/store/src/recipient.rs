//! Destinataire d'une réponse (P1-T9b1) : la première adresse du contact qui ne rebondit pas (`created_at`, puis
//! `email`). La page de la conversation, la mise en file et l'envoi lisent ce même résultat : l'agent voit l'adresse
//! à laquelle la réponse partira. Le sous-select de la liste de l'inbox (`inbox::list`) suit la même règle, vérifiée par
//! `ac_p1_t9b_recipient_rule_shared_by_display_and_send`.

use sqlx::PgConnection;

use crate::conversation::RepoError;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Recipient {
    pub email: String,
    /// `contact_emails.status = 'verified'` (aucun code ne la pose encore : l'écran avertit).
    pub verified: bool,
}

/// `None` : le contact n'a aucune adresse qui ne rebondit pas.
pub async fn primary(conn: &mut PgConnection, conversation_id: &str) -> Result<Option<Recipient>, RepoError> {
    Ok(sqlx::query_as(
        "SELECT ce.email::text AS email, ce.status = 'verified' AS verified
         FROM conversations c JOIN contact_emails ce ON ce.contact_id = c.contact_id
         WHERE c.id = $1::uuid AND ce.status <> 'bouncing'
         ORDER BY ce.created_at, ce.email LIMIT 1",
    )
    .bind(conversation_id)
    .fetch_optional(&mut *conn)
    .await?)
}
