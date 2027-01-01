//! Effacement d'un contact (P2-T8b, SPEC F-CONTACT-4, DATA_MODEL « Liste d'effacement RGPD »). La fonction SQL
//! `erase_contact` (migration 0091) traite toute la liste dans la transaction de l'appel, qui écrit aussi la ligne
//! d'audit (identifiant du contact seulement, INV-11). Un effacement exige `CanErasePerson` (D3, ou le rejeu de la
//! liste) ; la base n'ouvre ses droits à l'application que pour un contact effacé.
//!
//! Hors de la transaction, la tâche `effacement` (`jobs::erasure`) copie chaque identifiant effacé dans une liste hors
//! base (`unlisted`, `mark_listed`), rejoue cette liste après une restauration (`not_erased`, puis `erase` avec la
//! capacité de rejeu) et supprime du stockage les contenus qui ne servent plus (`due_blobs`, `clean_blob`).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::{CanErasePerson, Eraser};
use domain::ports::RawSha256;
use domain::{ContactId, ConversationNumber, Timestamp, limits};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use sqlx::{Connection, PgConnection, PgPool};

use crate::attachments::{lock, sha_of};
use crate::audit;
use crate::conversation::RepoError;
use crate::sessions::{self, ReauthPurpose, ReauthTokenHash, SessionError, SessionHash};

#[derive(Debug, thiserror::Error)]
pub enum ErasureError {
    #[error("contact inconnu")]
    NotFound,
    /// Une réponse au contact est encore en file, un email reçu attend son traitement, ou un conflit de verrou passager
    /// (interblocage, sérialisation, attente trop longue) : rien n'a changé, réessayer plus tard.
    #[error("réponse en file ou email pas encore traité")]
    Busy,
    /// D3 « clé » : la ré-authentification pour ce geste manque, a servi, a expiré ou ne correspond pas. Rien n'a changé.
    #[error("ré-authentification requise")]
    Reauth,
    /// Une autre fiche annonce une adresse de ce contact, sans qu'on sache si c'est la même personne (elle a aussi une
    /// adresse vérifiée, ou des messages sous d'autres adresses), et l'agent ne l'a pas vue (`ErasureReauth::apart`) : rien n'est effacé.
    #[error("autres fiches liées à ce contact")]
    Linked(Vec<ContactId>),
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

impl From<sqlx::Error> for ErasureError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        match error.as_database_error().and_then(|e| e.code()).as_deref() {
            Some("P0002") => Self::NotFound,
            Some(code) if code == "55006" || code == "55P03" || code.starts_with("40") => Self::Busy,
            _ => Self::Store(error.into()),
        }
    }
}

/// Issue d'un effacement : fait maintenant, ou déjà fait avant (rien n'a changé, aucune ligne d'audit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Erased {
    Now(Links),
    Already,
}

/// Les autres fiches que l'effacement a trouvées : des nombres seulement, pour l'écran et l'audit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Links {
    /// Fiches « ombres » notées, que la tâche `effacement` efface à la suite.
    pub following: usize,
    /// Fiches laissées intactes : elles portent une adresse que ce contact annonçait sans l'avoir prouvée.
    pub kept: usize,
}

/// Preuve de la ré-authentification récente d'un agent (session complète et jeton pour `ReauthPurpose::ErasePerson` de cette personne),
/// exigée et consommée par un effacement fait par un agent.
#[derive(Clone, Copy)]
pub struct ErasureReauth<'a> {
    pub session: &'a SessionHash,
    /// Jeton brut : `erase` le hache lui-même avec la personne qu'il efface, une clé donnée pour une autre ne vaut donc rien.
    pub token: &'a [u8; 32],
    /// Fiches liées que l'écran a montrées à l'agent : elles restent entières, à effacer à part si c'est la même personne.
    pub apart: &'a [ContactId],
    /// Fiches rangées dans la sienne quand l'écran a compté ses données (`Preview::merged`).
    pub merged: &'a [ContactId],
}

/// Ce que l'écran montre avant un effacement (P2-T8b2). Lecture seule : `erase` relit tout sous verrou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub contact: ContactId,
    pub erased: bool,
    pub name: Option<String>,
    /// Toutes ses adresses, y compris celles qu'annoncent ses messages ; vrai : prouvée (`status`, ou un DMARC `pass`
    /// aligné sur tous les emails de cette fiche, règle DMARC de `recipient::proven`). Sinon, n'importe qui a pu écrire sous cette adresse.
    pub addresses: Vec<(String, bool)>,
    pub conversations: i64,
    pub messages: i64,
    /// Parmi `messages`, ceux d'autres contacts dans ses demandes, et les siens dans la demande de quelqu'un d'autre.
    pub by_others: i64,
    pub elsewhere: i64,
    pub files: i64,
    /// Fiches « ombres », effacées à la suite.
    pub following: usize,
    /// Fiches rangées dans la sienne (P1-T16b) : effacées à la suite, déjà comptées avec elle.
    pub merged: Vec<ContactId>,
    /// Fiches qui resteront (`others`), et leur dernière demande s'il y en a une : la même personne, ou une autre.
    pub apart: Vec<(ContactId, Option<i64>)>,
}

/// La personne de la demande `number` ; `None` : demande inconnue.
pub async fn preview(
    conn: &mut PgConnection,
    _cap: &CanErasePerson,
    number: ConversationNumber,
) -> Result<Option<Preview>, ErasureError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    type Row = (String, bool, Option<String>, i64, i64, i64, i64, i64);
    let row: Option<Row> = sqlx::query_as(
        // `same` : elle, et les fiches rangées dans la sienne (P1-T16b), dont les messages sont les siens.
        "WITH same AS MATERIALIZED (SELECT k.id FROM contacts k JOIN conversations v ON k.id = v.contact_id OR k.merged_into = v.contact_id
                                    WHERE v.number = $1)
         SELECT c.id::text, c.erased_at IS NOT NULL, c.display_name,
                (SELECT count(*) FROM conversations WHERE contact_id = c.id), m.messages, m.by_others, m.elsewhere,
                m.files + (SELECT count(*) FROM reply_files r JOIN conversations o ON o.id = r.conversation_id
                            WHERE o.contact_id = c.id AND r.purged_at IS NULL)
         FROM conversations v JOIN contacts c ON c.id = v.contact_id, LATERAL (
           SELECT count(*) AS messages, count(*) FILTER (WHERE m.author_contact_id NOT IN (SELECT same.id FROM same)) AS by_others,
                  count(*) FILTER (WHERE o.contact_id <> c.id) AS elsewhere,
                  coalesce(sum((SELECT count(*) FROM attachments a WHERE a.message_id = m.id AND a.purged_at IS NULL)), 0)::bigint AS files
             FROM messages m JOIN conversations o ON o.id = m.conversation_id
            WHERE o.contact_id = c.id OR m.author_contact_id IN (SELECT same.id FROM same)) AS m
         WHERE v.number = $1",
    )
    .bind(number)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, erased, name, conversations, messages, by_others, elsewhere, files)) = row else { return Ok(None) };
    let contact = ContactId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let addresses: Vec<(String, bool)> = sqlx::query_as(
        "WITH written AS (
           SELECT e.from_address AS address, bool_and(coalesce(
                    e.auth_results->>'dmarc' = 'pass'
                    AND lower(e.auth_results->>'dmarc_from') = split_part(lower(e.from_address::text), '@', 2)
                    AND 'ambiguous_from' <> ALL (e.suspicion), false)) AS proven
             FROM messages m JOIN email_meta e ON e.message_id_pk = m.id
            WHERE m.author_contact_id IN (SELECT id FROM contacts WHERE id = $1::uuid OR merged_into = $1::uuid)
              AND e.from_address::text <> '' GROUP BY e.from_address)
         SELECT min(address::text), bool_or(proven) FROM (
           SELECT address, proven FROM written
           UNION ALL SELECT email, status = 'verified' FROM contact_emails WHERE contact_id = $1::uuid
           UNION ALL SELECT unverified_email, false FROM contacts WHERE id = $1::uuid AND unverified_email IS NOT NULL) AS a
         GROUP BY address ORDER BY 1",
    )
    .bind(&id)
    .fetch_all(&mut *conn)
    .await?;
    let linked = if erased { Vec::new() } else { linked(conn, contact).await? };
    let mut apart: Vec<ContactId> = linked.iter().filter(|(_, shadow)| !shadow).map(|(id, _)| *id).collect();
    let merged = merged_into(conn, contact).await?;
    let following = linked.iter().filter(|(id, shadow)| *shadow && !merged.contains(id)).count();
    if !erased {
        apart = others(conn, contact, &apart).await?;
    }
    let last: Vec<Option<i64>> = sqlx::query_scalar(
        "SELECT (SELECT max(number) FROM conversations WHERE contact_id = o.id)
           FROM unnest($1::uuid[]) WITH ORDINALITY AS o(id, rank) ORDER BY rank",
    )
    .bind(texts(&apart))
    .fetch_all(conn)
    .await?;
    let apart = apart.into_iter().zip(last).collect();
    Ok(Some(Preview {
        contact,
        erased,
        name,
        addresses,
        conversations,
        messages,
        by_others,
        elsewhere,
        files,
        following,
        merged,
        apart,
    }))
}

/// Les fiches rangées dans celle-ci.
pub(crate) async fn merged_into(conn: &mut PgConnection, contact: ContactId) -> Result<Vec<ContactId>, RepoError> {
    let ids = sqlx::query_scalar("SELECT id::text FROM contacts WHERE merged_into = $1::uuid ORDER BY id")
        .bind(contact.to_string())
        .fetch_all(conn)
        .await?;
    contact_ids(ids)
}

/// Efface le contact : ré-authentification consommée (agent), toute la liste, le registre et la ligne d'audit, dans une
/// transaction, ou rien. Ses fiches « ombres » (`linked_contacts`, 0094) sont notées dans la même transaction et effacées à
/// la suite par la tâche `effacement`, sans autre ré-authentification : leur nombre dépend de qui envoie. Le rejeu de la
/// liste (`Eraser::Replay`) n'a pas de session : `reauth` n'y sert pas.
pub async fn erase(
    conn: &mut PgConnection,
    cap: &CanErasePerson,
    reauth: Option<ErasureReauth<'_>>,
    contact: ContactId,
    now: Timestamp,
) -> Result<Erased, ErasureError> {
    let mut tx = conn.begin().await?;
    // Le rejeu refait un effacement déjà décidé : il laisse, lui aussi, les autres fiches entières.
    let apart = reauth.map(|reauth| reauth.apart);
    let by = match cap.by() {
        Eraser::Agent(agent) => {
            let Some(reauth) = reauth else { return Err(ErasureError::Reauth) };
            let token = ReauthTokenHash::of(reauth.token, ReauthPurpose::ErasePerson(contact));
            if !sessions::consume_reauth_only(&mut tx, reauth.session, agent, &token, now).await? {
                return Err(ErasureError::Reauth);
            }
            (AuditActor::Agent(agent), "contact.erased")
        }
        Eraser::Replay => (AuditActor::System, "contact.erasure.replayed"),
        // L'âge seul ne décide pas d'un effacement complet : `store::anonymise` relit la règle.
        Eraser::Age => return Err(ErasureError::Reauth),
    };
    lock_contact(&mut tx, contact).await?;
    // La file avant les liens : un email validé entre les deux lectures a déjà sa fiche, lue juste après.
    if matches!(cap.by(), Eraser::Agent(_)) && mail_waiting(&mut tx).await? {
        return Err(ErasureError::Busy);
    }
    // Une fusion (P1-T16b) faite depuis la page change ce qui partirait : rien n'est effacé sans avoir été montré.
    if let Some(reauth) = reauth {
        let hidden: bool = sqlx::query_scalar(
            "SELECT coalesce(bool_or(merged_into IS NOT NULL), false) FROM contacts WHERE id = $1::uuid",
        )
        .bind(contact.to_string())
        .fetch_one(&mut *tx)
        .await?;
        if hidden || merged_into(&mut tx, contact).await? != reauth.merged {
            return Err(ErasureError::Linked(Vec::new()));
        }
    }
    let linked = linked(&mut tx, contact).await?;
    let separate: Vec<ContactId> = linked.iter().filter(|(_, shadow)| !shadow).map(|(id, _)| *id).collect();
    // Une fiche annoncée « elle reste » et devenue une ombre depuis fait refuser aussi : la page ne dit plus vrai.
    if apart.is_some_and(|apart| linked.iter().any(|(id, shadow)| apart.contains(id) == *shadow)) {
        return Err(ErasureError::Linked(separate));
    }
    let shadows: Vec<ContactId> = linked.into_iter().filter(|(_, shadow)| *shadow).map(|(id, _)| id).collect();
    let kept = others(&mut tx, contact, &separate).await?.len();
    let links = Links { following: shadows.len(), kept };
    sqlx::query(
        "INSERT INTO erasure_followups (contact_id, queued_at)
         SELECT s, 'epoch'::timestamptz + $2 * interval '1 microsecond' FROM unnest($1::uuid[]) AS s
         ON CONFLICT (contact_id) DO NOTHING",
    )
    .bind(texts(&shadows))
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    if !erase_one(&mut tx, by, contact, links, now).await? {
        return Ok(Erased::Already);
    }
    tx.commit().await?;
    Ok(Erased::Now(links))
}

/// Fiches « ombres » à effacer à la suite, la plus ancienne d'abord, au plus `ERASURE_FOLLOWUPS_MAX`.
pub async fn followups(pool: &PgPool) -> Result<Vec<ContactId>, RepoError> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT contact_id::text FROM erasure_followups ORDER BY queued_at, contact_id LIMIT $1")
            .bind(i64::from(limits::ERASURE_FOLLOWUPS_MAX))
            .fetch_all(pool)
            .await?;
    contact_ids(ids)
}

/// Efface une fiche de `followups`, avec la capacité de la tâche `effacement` seulement (un agent passe par `erase`). Relue
/// sous verrou : déjà effacée, ou une adresse vérifiée à elle depuis, elle ne change pas (`Already`) et n'attend plus.
pub async fn erase_followup(
    conn: &mut PgConnection,
    cap: &CanErasePerson,
    contact: ContactId,
    now: Timestamp,
) -> Result<Erased, ErasureError> {
    if cap.by() != Eraser::Replay {
        return Err(ErasureError::Reauth);
    }
    let mut tx = conn.begin().await?;
    lock_contact(&mut tx, contact).await?;
    let proven: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM contact_emails WHERE contact_id = $1::uuid)")
        .bind(contact.to_string())
        .fetch_one(&mut *tx)
        .await?;
    let by = (AuditActor::System, "contact.erasure.followup");
    let erased = !proven && erase_one(&mut tx, by, contact, Links::default(), now).await?;
    sqlx::query("DELETE FROM erasure_followups WHERE contact_id = $1::uuid")
        .bind(contact.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(if erased { Erased::Now(Links::default()) } else { Erased::Already })
}

/// Une fiche qui résiste passe derrière les autres.
pub async fn postpone(pool: &PgPool, contact: ContactId, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE erasure_followups SET queued_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         WHERE contact_id = $1::uuid",
    )
    .bind(contact.to_string())
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Un email attend son traitement dans une boîte activée, quelle qu'elle soit : il est peut-être de la personne, et
/// traité après l'effacement il la ferait revenir. Une boîte désactivée n'est pas traitée et un email en échec définitif
/// a son issue : ni l'un ni l'autre ne bloque pour toujours. Le rejeu de la liste ne pose pas la question : le
/// traitement l'attend. `erase_contact` refuse en plus, pour tous, sur les boîtes des demandes du contact.
pub(crate) async fn mail_waiting(tx: &mut PgConnection) -> Result<bool, ErasureError> {
    let waiting = "SELECT EXISTS (SELECT 1 FROM inbound_queue q JOIN mailboxes b ON b.id = q.mailbox_id WHERE b.enabled
                     AND NOT EXISTS (SELECT 1 FROM inbound_outcomes o WHERE o.inbound_id = q.inbound_id))";
    Ok(sqlx::query_scalar(waiting).fetch_one(tx).await?)
}

/// Fiches liées au contact ; vrai pour une « ombre », effacée avec lui.
async fn linked(tx: &mut PgConnection, contact: ContactId) -> Result<Vec<(ContactId, bool)>, ErasureError> {
    let rows: Vec<(String, bool)> = sqlx::query_as("SELECT id::text, shadow FROM linked_contacts($1::uuid)")
        .bind(contact.to_string())
        .fetch_all(tx)
        .await?;
    let parse = |(id, shadow): (String, bool)| Ok((ContactId::parse(&id).map_err(|_| RepoError::Corrupt)?, shadow));
    rows.into_iter().map(parse).collect()
}

/// Les autres fiches qui restent : celles qui portent une adresse que ce contact annonce sans l'avoir prouvée (écartées
/// par `linked_contacts`), et les fiches liées `apart`.
async fn others(
    tx: &mut PgConnection,
    contact: ContactId,
    apart: &[ContactId],
) -> Result<Vec<ContactId>, ErasureError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT contact_id::text FROM (SELECT o.contact_id FROM contact_emails o JOIN (
           SELECT unverified_email AS address FROM contacts WHERE id = $1::uuid
           UNION SELECT e.from_address FROM messages m JOIN email_meta e ON e.message_id_pk = m.id
                  WHERE m.author_contact_id IN (SELECT id FROM contacts WHERE id = $1::uuid OR merged_into = $1::uuid)) AS a ON a.address = o.email
          WHERE o.contact_id <> $1::uuid UNION SELECT unnest($2::uuid[])) AS others ORDER BY contact_id",
    )
    .bind(contact.to_string())
    .bind(texts(apart))
    .fetch_all(tx)
    .await?;
    Ok(contact_ids(ids)?)
}

/// Verrouille une fiche dans l'ordre de `erase_contact` : ses demandes, puis elle.
pub(crate) async fn lock_contact(tx: &mut PgConnection, contact: ContactId) -> Result<(), ErasureError> {
    for lock in [
        "SELECT 1 FROM conversations WHERE contact_id = $1::uuid ORDER BY id FOR UPDATE",
        "SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE",
    ] {
        sqlx::query(lock).bind(contact.to_string()).execute(&mut *tx).await?;
    }
    Ok(())
}

/// Une fiche et sa ligne d'audit ; faux si elle était déjà effacée.
pub(crate) async fn erase_one(
    tx: &mut PgConnection,
    (actor, action): (AuditActor, &'static str),
    id: ContactId,
    links: Links,
    now: Timestamp,
) -> Result<bool, ErasureError> {
    // L'adresse annoncée d'une fiche qui n'en a aucune vaut adresse non vérifiée : `erase_contact` purge alors aussi les
    // bruts refusés ou en double de cette adresse, sauf si elle est à une autre fiche (`ON CONFLICT` de `erase_contact`).
    sqlx::query(
        "UPDATE contacts c SET unverified_email = e.from_address FROM messages m JOIN email_meta e ON e.message_id_pk = m.id
         WHERE c.id = $1::uuid AND c.erased_at IS NULL AND c.unverified_email IS NULL AND m.author_contact_id = c.id
           AND e.from_address::text LIKE '%@%' AND NOT EXISTS (SELECT 1 FROM contact_emails o WHERE o.contact_id = c.id)",
    )
    .bind(id.to_string())
    .execute(&mut *tx)
    .await?;
    // Un accusé de réception encore en file (P1-T16a) est annulé : il ne doit pas faire attendre l'effacement. La copie
    // d'une réponse pas encore déposée dans « Envoyés » (P1-T9b3) aussi, même au bail échu : elle n'ira plus dans la boîte.
    sqlx::query(
        "UPDATE outbox o SET cancelled_at = 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE m.id = o.message_id AND (c.contact_id = $1::uuid OR m.author_contact_id = $1::uuid) AND o.kind IN ('ack_email', 'sent_copy')
           AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
           AND (o.lease_until IS NULL
                OR (o.kind = 'sent_copy' AND o.lease_until <= 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'))",
    )
    .bind(id.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let done: bool =
        sqlx::query_scalar("SELECT erase_contact($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond')")
            .bind(id.to_string())
            .bind(now.as_unix_micros())
            .fetch_one(&mut *tx)
            .await?;
    if !done {
        return Ok(false);
    }
    let mut details = AuditDetails::new();
    for (key, count) in [("linked", links.following), ("kept", links.kept)] {
        if count > 0 {
            let key = AuditCode::from_static(key).map_err(|_| RepoError::Corrupt)?;
            let count = i64::try_from(count).map_err(|_| RepoError::Corrupt)?;
            details.insert(key, AuditValue::Int(count)).map_err(|_| RepoError::Corrupt)?;
        }
    }
    let entry = AuditEntry {
        actor,
        action: AuditCode::from_static(action).map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("contact", id.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details,
    };
    audit::append(tx, &entry).await?;
    Ok(true)
}

pub(crate) fn contact_ids(ids: Vec<String>) -> Result<Vec<ContactId>, RepoError> {
    ids.iter().map(|id| ContactId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

pub(crate) fn texts(ids: &[ContactId]) -> Vec<String> {
    ids.iter().map(ContactId::to_string).collect()
}

/// Les plus anciens effacés pas encore copiés dans la liste hors base, au plus `ERASURE_BATCH_MAX`.
pub async fn unlisted(pool: &PgPool) -> Result<Vec<ContactId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT contact_id::text FROM contact_erasures WHERE listed_at IS NULL ORDER BY erased_at, contact_id LIMIT $1",
    )
    .bind(i64::from(limits::ERASURE_BATCH_MAX))
    .fetch_all(pool)
    .await?;
    contact_ids(ids)
}

/// Note que ces identifiants sont écrits dans la liste hors base (après l'écriture et sa synchronisation sur le disque),
/// toujours après l'effacement : la même date veut dire « rendu anonyme, jamais dans la liste » (`anonymise`).
pub async fn mark_listed(pool: &PgPool, ids: &[ContactId], now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE contact_erasures
            SET listed_at = greatest('epoch'::timestamptz + $2 * interval '1 microsecond', erased_at + interval '1 microsecond')
         WHERE contact_id = ANY($1::uuid[]) AND listed_at IS NULL",
    )
    .bind(texts(ids))
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Ce que la base croit écrit dans la liste hors base et qui n'y est pas (liste perdue, coupée ou remplacée) redevient à
/// écrire ; rend le nombre d'entrées. Les empreintes ne se distinguent de celles des personnes rendues anonymes que s'il
/// n'y en a aucune : sinon elles sont laissées, la liste est bornée.
pub async fn relist(pool: &PgPool, ids: &[ContactId], shas: &[RawSha256]) -> Result<usize, RepoError> {
    // Ensemble ou rien : une moitié faite puis un échec laisserait la perte sans alerte.
    let mut tx = pool.begin().await?;
    let contacts = sqlx::query(
        "UPDATE contact_erasures e SET listed_at = NULL WHERE e.listed_at > e.erased_at
            AND NOT EXISTS (SELECT 1 FROM unnest($1::uuid[]) AS l(id) WHERE l.id = e.contact_id)",
    )
    .bind(texts(ids))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let raws = sqlx::query(
        "UPDATE erased_raws r SET listed_at = NULL WHERE r.listed_at IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM unnest($1::bytea[]) AS l(sha) WHERE l.sha = r.raw_sha256)
            AND NOT EXISTS (SELECT 1 FROM contact_erasures WHERE listed_at = erased_at)",
    )
    .bind(shas.iter().map(|sha| sha.as_bytes().to_vec()).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    usize::try_from(contacts.saturating_add(raws)).map_err(|_| RepoError::Corrupt)
}

/// Parmi ces identifiants de la liste, ceux d'un contact présent et pas effacé, dans l'ordre de la liste (les plus
/// anciens d'abord) et sans doublon : après une restauration, à effacer de nouveau. Un identifiant inconnu (contact créé
/// après la sauvegarde restaurée) n'a rien à effacer. Borné par la liste (`ERASURE_LIST_MAX_BYTES`).
pub async fn not_erased(pool: &PgPool, ids: &[ContactId]) -> Result<Vec<ContactId>, RepoError> {
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT c.id::text FROM unnest($1::uuid[]) WITH ORDINALITY AS l(id, ord) JOIN contacts c ON c.id = l.id
         WHERE c.erased_at IS NULL GROUP BY c.id ORDER BY min(l.ord)",
    )
    .bind(texts(ids))
    .fetch_all(pool)
    .await?;
    contact_ids(found)
}

/// Contenus à supprimer du stockage, les plus anciens d'abord, au plus `ERASURE_BATCH_MAX`.
pub async fn due_blobs(pool: &PgPool) -> Result<Vec<RawSha256>, RepoError> {
    let rows: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT blob_sha256 FROM erasure_blobs ORDER BY queued_at, blob_sha256 LIMIT $1")
            .bind(i64::from(limits::ERASURE_BATCH_MAX))
            .fetch_all(pool)
            .await?;
    rows.into_iter().map(sha_of).collect()
}

/// Sous le verrou de l'empreinte (celui des pièces jointes et des fichiers joints) : `delete` supprime le contenu s'il
/// ne sert plus à rien, puis la ligne part. Sert encore : une pièce jointe ou une copie non purgée, un fichier joint à
/// une réponse, le brut d'un email reçu qui n'est pas purgé, ou celui d'un message absent du registre (comme `raw_in_use`,
/// mais le message d'une personne effacée ne retient rien). `delete` échoue ⇒ la ligne reste (nouvel essai).
pub async fn clean_blob<F, E>(pool: &PgPool, sha: RawSha256, delete: F) -> Result<(), E>
where
    F: AsyncFnOnce(RawSha256) -> Result<(), E>,
    E: From<RepoError>,
{
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    lock(&mut tx, sha.as_bytes()).await?;
    let needed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM attachments WHERE (blob_sha256 = $1 OR rendered_sha256 = $1) AND purged_at IS NULL)
             OR EXISTS (SELECT 1 FROM reply_files WHERE blob_sha256 = $1 AND purged_at IS NULL)
             OR EXISTS (SELECT 1 FROM inbound_emails i WHERE i.raw_sha256 = $1
                         AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id))
             OR (EXISTS (SELECT 1 FROM messages m WHERE m.raw_blob_sha256 = $1 AND NOT message_of_erased(m.id))
                 AND NOT EXISTS (SELECT 1 FROM inbound_emails WHERE raw_sha256 = $1))",
    )
    .bind(&sha.as_bytes()[..])
    .fetch_one(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    if !needed {
        delete(sha).await?;
    }
    sqlx::query("DELETE FROM erasure_blobs WHERE blob_sha256 = $1")
        .bind(&sha.as_bytes()[..])
        .execute(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(())
}

/// Empreintes des bruts effacés pas encore copiées dans la liste hors base, au plus `ERASURE_BATCH_MAX`.
pub async fn unlisted_raws(pool: &PgPool) -> Result<Vec<RawSha256>, RepoError> {
    let rows: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT raw_sha256 FROM erased_raws WHERE listed_at IS NULL ORDER BY raw_sha256 LIMIT $1")
            .bind(i64::from(limits::ERASURE_BATCH_MAX))
            .fetch_all(pool)
            .await?;
    rows.into_iter().map(sha_of).collect()
}

fn sha_bytes(shas: &[RawSha256]) -> Vec<Vec<u8>> {
    shas.iter().map(|sha| sha.as_bytes().to_vec()).collect()
}

/// Note que ces empreintes sont écrites dans la liste hors base.
pub async fn mark_raws_listed(pool: &PgPool, shas: &[RawSha256], now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE erased_raws SET listed_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         WHERE raw_sha256 = ANY($1) AND listed_at IS NULL",
    )
    .bind(sha_bytes(shas))
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Après une restauration : remet les empreintes de la liste qui manquent en base (déjà listées), sauf celle du message
/// d'un contact en service (la base la refuse : elle ouvrirait la purge de son brut ; `revived` la compte). Rend le
/// nombre d'empreintes remises.
pub async fn restore_raws(pool: &PgPool, shas: &[RawSha256], now: Timestamp) -> Result<usize, RepoError> {
    let restored = sqlx::query(
        "INSERT INTO erased_raws (raw_sha256, listed_at)
         SELECT DISTINCT r, 'epoch'::timestamptz + $2 * interval '1 microsecond' FROM unnest($1::bytea[]) AS r
          WHERE NOT EXISTS (SELECT 1 FROM erased_raws e WHERE e.raw_sha256 = r)
            AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.raw_blob_sha256 = r AND NOT message_of_erased(m.id))
         ON CONFLICT (raw_sha256) DO NOTHING",
    )
    .bind(sha_bytes(shas))
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?
    .rows_affected();
    usize::try_from(restored).map_err(|_| RepoError::Corrupt)
}

/// Purge chaque brut enregistré dont l'empreinte est effacée et qui ne l'est pas encore : empreinte arrivée après lui
/// (liste rejouée), ou en même temps. Marqué au même instant par la rétention : attendu, puis laissé tel quel. Son fichier
/// est mis de côté pour `due_blobs` dans tous les cas.
pub async fn sweep_raws(pool: &PgPool, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "WITH late AS (
           SELECT i.id, i.raw_sha256 FROM erased_raws r JOIN inbound_emails i ON i.raw_sha256 = r.raw_sha256
            WHERE NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
         ), purged AS (
           INSERT INTO inbound_purges (inbound_id, reason) SELECT id, 'erasure' FROM late
           ON CONFLICT (inbound_id) DO NOTHING
         )
         INSERT INTO erasure_blobs (blob_sha256, queued_at)
           SELECT raw_sha256, 'epoch'::timestamptz + $1 * interval '1 microsecond' FROM late
         ON CONFLICT (blob_sha256) DO NOTHING",
    )
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Messages d'un contact en service venus d'un brut effacé (empreintes de la base et de la liste) : l'email a été traité
/// avant que son empreinte arrive, une personne effacée est peut-être revenue. Rien ne l'efface d'office.
pub async fn revived(pool: &PgPool, shas: &[RawSha256]) -> Result<u32, RepoError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT unnest($1::bytea[]) AS sha UNION SELECT raw_sha256 FROM erased_raws) s
         JOIN messages m ON m.raw_blob_sha256 = s.sha
         JOIN conversations v ON v.id = m.conversation_id JOIN contacts o ON o.id = v.contact_id
         LEFT JOIN contacts a ON a.id = m.author_contact_id
         WHERE o.erased_at IS NULL AND a.erased_at IS NULL",
    )
    .bind(sha_bytes(shas))
    .fetch_one(pool)
    .await?;
    u32::try_from(count).map_err(|_| RepoError::Corrupt)
}

/// Une ligne de la liste hors base : un contact effacé, ou l'empreinte d'un brut effacé (boîte IMAP relue après une
/// restauration, P2-T8b1-suite).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEntry {
    Contact(ContactId),
    Raw(RawSha256),
}

/// Clé qui signe chaque ligne de la liste hors base : sous-clé dérivée d'un secret de l'application (au moins 256
/// bits), jamais du dossier où vit la liste. Une ligne sans signature valide est ignorée. Jamais affichée.
#[derive(Clone)]
pub struct ListKey(Hmac<Sha256>);

#[derive(Debug, thiserror::Error)]
#[error("clé de la liste des effacements illisible ou trop courte")]
pub struct ListKeyError;

/// Contexte de la dérivation : une autre utilisation du même secret ne donne jamais cette sous-clé.
const LIST_KEY_CONTEXT: &[u8] = b"waqf:erasure-list:v1";
const LIST_KEY_MIN_BYTES: usize = 32;

impl ListKey {
    /// Depuis le secret en hexadécimal (`ip_hash_key`).
    pub fn derive_from_hex(hex: &str) -> Result<Self, ListKeyError> {
        let secret = data_encoding::HEXLOWER_PERMISSIVE.decode(hex.trim().as_bytes()).map_err(|_| ListKeyError)?;
        if secret.len() < LIST_KEY_MIN_BYTES {
            return Err(ListKeyError);
        }
        let mut parent = <Hmac<Sha256> as KeyInit>::new_from_slice(&secret).map_err(|_| ListKeyError)?;
        parent.update(LIST_KEY_CONTEXT);
        let subkey = parent.finalize().into_bytes();
        <Hmac<Sha256> as KeyInit>::new_from_slice(&subkey).map(Self).map_err(|_| ListKeyError)
    }

    /// La ligne signée d'une entrée : `contact <uuid> <signature>` ou `raw <empreinte> <signature>` (hexadécimal).
    #[must_use]
    pub fn seal(&self, entry: ListEntry) -> String {
        let body = match entry {
            ListEntry::Contact(id) => format!("contact {id}"),
            ListEntry::Raw(sha) => format!("raw {}", sha.to_hex()),
        };
        let signature = self.sign(&body);
        format!("{body} {signature}")
    }

    /// L'entrée d'une ligne, si sa signature est bonne et son contenu lisible ; sinon rien.
    #[must_use]
    pub fn open(&self, line: &str) -> Option<ListEntry> {
        let (body, signature) = line.rsplit_once(' ')?;
        if !self.verify(body, signature) {
            return None;
        }
        match body.split_once(' ')? {
            ("contact", id) => ContactId::parse(id).ok().map(ListEntry::Contact),
            ("raw", hex) => {
                let bytes = data_encoding::HEXLOWER.decode(hex.as_bytes()).ok()?;
                <[u8; 32]>::try_from(bytes).ok().map(|bytes| ListEntry::Raw(RawSha256::from_bytes(bytes)))
            }
            _ => None,
        }
    }

    fn sign(&self, line: &str) -> String {
        let mut mac = self.0.clone();
        mac.update(line.as_bytes());
        data_encoding::HEXLOWER.encode(&mac.finalize().into_bytes())
    }

    /// Signature vérifiée en temps constant.
    fn verify(&self, line: &str, signature: &str) -> bool {
        let Ok(bytes) = data_encoding::HEXLOWER.decode(signature.as_bytes()) else { return false };
        let mut mac = self.0.clone();
        mac.update(line.as_bytes());
        mac.verify_slice(&bytes).is_ok()
    }
}

impl std::fmt::Debug for ListKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ListKey(<masquée>)")
    }
}
