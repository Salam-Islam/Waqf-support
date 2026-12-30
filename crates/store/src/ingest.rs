//! Écriture d'un email reçu (P1-T5b, EMAIL §2 étapes 6 à 9). Le job de réception analyse, classe et rattache l'email
//! (purs, `domain`), puis `commit_inbound` écrit **en une transaction** : contact, conversation (ouverte ou changée
//! seulement par `decide`), message, `email_meta` et l'issue dans `inbound_outcomes`. Une erreur annule tout. Rôle `app_rw`.

use domain::ack::ack_to;
use domain::auth::{AuthResults, AuthVerdict};
use domain::authz::CanIngest;
use domain::classify::{AutoReplySignal, Category, StatusEffect, effects};
use domain::conversation::DomainError;
use domain::decide::{Command, State, apply, decide, language_from_email};
use domain::language::for_request;
use domain::mailbox::MailFolder;
use domain::parsed::ParseRefusal;
use domain::parsed::{ParsedEmail, SuspicionReason};
use domain::ports::RawSha256;
use domain::quote::NewText;
use domain::routing::{Ranked, email_is_given};
use domain::threading::{
    ConversationState, KnownConversation, SenderCheck, ThreadDecision, ThreadInput, TokenCheck, attached_unverified,
    claimed_sender,
};
use domain::{ConversationId, ConversationNumber, EmailAddress, MailboxId, Timestamp, Version, limits};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row};

use crate::ack::{self, Acked, AutoAcks};
use crate::attachments::{self, StoredFile};
use crate::bounce;
use crate::conversation::{Change, RepoError, insert_events, notify, read, write_change};
use crate::routing;
use domain::audit::AuditActor;

/// Un email stocké qui n'a pas encore d'issue (file durable du job de réception).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    id: String,
    pub mailbox: MailboxId,
    pub folder: MailFolder,
    pub raw: RawSha256,
}

impl Pending {
    /// Identifiant du registre : seule donnée d'un email permise dans une alerte.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// Issue d'un email qui n'entre dans aucune conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotIngested {
    /// Brut gardé pour un humain, sans réponse automatique (P1-T3 D4).
    Refused(ParseRefusal),
    /// Échecs répétés : alerte, brut gardé.
    Failed,
}

/// Inscrit l'issue ; un email qui en a déjà une la garde. `sender` : adresse lue dans le `From`, si lisible ; la base
/// n'en garde que l'empreinte (`sender_sha256`, effacement : G7).
pub async fn record(
    pool: &PgPool,
    pending: &Pending,
    outcome: NotIngested,
    sender: Option<&str>,
) -> Result<(), RepoError> {
    let (outcome, reason) = match outcome {
        NotIngested::Refused(ParseRefusal::MimeTooDeep) => ("refused", Some("mime_too_deep")),
        NotIngested::Refused(ParseRefusal::TooManyParts) => ("refused", Some("too_many_parts")),
        NotIngested::Refused(ParseRefusal::Unparsable) => ("refused", Some("unparsable")),
        NotIngested::Failed => ("failed", None),
    };
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason, sender_sha256)
         VALUES ($1::uuid, $2, $3, sha256(convert_to(lower($4), 'UTF8'))) ON CONFLICT DO NOTHING",
    )
    .bind(&pending.id)
    .bind(outcome)
    .bind(reason)
    .bind(sender)
    .execute(pool)
    .await?;
    Ok(())
}

/// Inscrit un début de traitement de cet email, avant toute lecture de son brut (P1-T18c), et rend le nombre de débuts
/// restés sans retour, celui-ci compris. Durable : si le processus est tué pendant le traitement, le compte reste.
/// Il s'arrête à `PROCESS_MAX_STARTS + 1`, assez pour dépasser le plafond.
pub async fn count_start(pool: &PgPool, pending: &Pending) -> Result<u32, RepoError> {
    let starts: i16 = sqlx::query_scalar(
        "INSERT INTO inbound_starts (inbound_id, starts) VALUES ($1::uuid, 1)
         ON CONFLICT (inbound_id) DO UPDATE SET starts = LEAST(inbound_starts.starts + 1, $2) RETURNING starts",
    )
    .bind(&pending.id)
    .bind(i64::from(limits::PROCESS_MAX_STARTS) + 1)
    .fetch_one(pool)
    .await?;
    u32::try_from(starts).map_err(|_| RepoError::Corrupt)
}

/// Le traitement est revenu (issue inscrite, verrou ou panne) : son début ne compte plus.
pub async fn forget_start(pool: &PgPool, pending: &Pending) -> Result<(), RepoError> {
    sqlx::query("UPDATE inbound_starts SET starts = GREATEST(starts - 1, 0) WHERE inbound_id = $1::uuid")
        .bind(&pending.id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Les plus anciens emails stockés sans issue des boîtes `mailboxes` (les actives), au plus `limit` : une boîte
/// désactivée qui garde des emails en attente ne bloque jamais les autres.
pub async fn pending(conn: &mut PgConnection, mailboxes: &[MailboxId], limit: u16) -> Result<Vec<Pending>, RepoError> {
    let mailboxes: Vec<String> = mailboxes.iter().map(ToString::to_string).collect();
    let rows = sqlx::query(
        // Le lot est choisi dans la file seule (`inbound_queue`), puis lu dans le registre : ce `LIMIT` d'abord garantit
        // que PostgreSQL ne parcourt jamais tout le registre, même sans statistiques sur la file.
        "WITH next AS MATERIALIZED (SELECT inbound_id FROM inbound_queue WHERE mailbox_id = ANY($2::uuid[])
                                     ORDER BY received_at, inbound_id LIMIT $1)
         SELECT i.id::text AS id, i.mailbox_id::text AS mailbox, i.folder, i.raw_sha256
         FROM next n JOIN inbound_emails i ON i.id = n.inbound_id ORDER BY i.received_at, i.id",
    )
    .bind(i64::from(limit))
    .bind(&mailboxes)
    .fetch_all(conn)
    .await?;
    let pending = |row: &sqlx::postgres::PgRow| -> Result<Pending, RepoError> {
        let mailbox = MailboxId::parse(&row.try_get::<String, _>("mailbox")?).map_err(|_| RepoError::Corrupt)?;
        let folder = match row.try_get::<String, _>("folder")?.as_str() {
            "inbox" => MailFolder::Inbox,
            "junk" => MailFolder::Junk,
            _ => return Err(RepoError::Corrupt),
        };
        let raw: Vec<u8> = row.try_get("raw_sha256")?;
        let raw = RawSha256::from_bytes(raw.try_into().map_err(|_| RepoError::Corrupt)?);
        Ok(Pending { id: row.try_get("id")?, mailbox, folder, raw })
    };
    rows.iter().map(pending).collect()
}

/// Remet en file au plus `limit` emails stockés avant `before`, sans issue ni purge, que la file a perdus ; rend leur
/// nombre. Lit tout l'historique : jamais dans la boucle de traitement.
pub async fn requeue_lost(pool: &PgPool, before: Timestamp, limit: u16) -> Result<u64, RepoError> {
    let lost = sqlx::query(
        "INSERT INTO inbound_queue (inbound_id, mailbox_id, received_at)
         SELECT i.id, i.mailbox_id, i.received_at FROM inbound_emails i
          WHERE i.status = 'stored' AND i.received_at < 'epoch'::timestamptz + $1 * interval '1 microsecond'
            AND NOT EXISTS (SELECT 1 FROM inbound_queue q WHERE q.inbound_id = i.id)
            AND NOT EXISTS (SELECT 1 FROM inbound_outcomes o WHERE o.inbound_id = i.id)
            AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
          ORDER BY i.received_at, i.id LIMIT $2 ON CONFLICT DO NOTHING",
    );
    Ok(lost.bind(before.as_unix_micros()).bind(i64::from(limit)).execute(pool).await?.rows_affected())
}

/// Ce que la base sait des fils candidats, pour `domain::threading::resolve_thread`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLookup {
    pub input: ThreadInput,
    pub known: Vec<KnownConversation>,
}

/// `header_ids` : `In-Reply-To` puis `References` du plus récent au plus ancien (au plus 101 lus, EMAIL §3).
pub async fn thread_index(
    conn: &mut PgConnection,
    token: TokenCheck,
    header_ids: &[String],
    subject: Option<ConversationNumber>,
    sender: Option<&EmailAddress>,
) -> Result<ThreadLookup, RepoError> {
    let ids: Vec<&str> = header_ids.iter().take(limits::PARSED_MAX_REFERENCES + 1).map(String::as_str).collect();
    let rows: Vec<String> = sqlx::query_scalar(
        // Deuxième branche : nos `Message-ID` sortants, `<id de la réponse>@<reply_domain>` (EMAIL §4.1). Le `CASE`
        // garantit qu'aucun texte qui n'est pas un UUID n'est converti.
        "SELECT x.conversation_id::text FROM (
           SELECT h.ord, m.created_at, m.id, m.conversation_id FROM unnest($1::text[]) WITH ORDINALITY AS h(mid, ord)
           JOIN email_meta e ON e.rfc_message_id = h.mid JOIN messages m ON m.id = e.message_id_pk
           UNION ALL
           SELECT h.ord, m.created_at, m.id, m.conversation_id FROM unnest($1::text[]) WITH ORDINALITY AS h(mid, ord)
           JOIN messages m ON m.kind = 'public_reply' AND m.id = CASE
             WHEN h.mid ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}@[^@]+$'
             THEN split_part(h.mid, '@', 1)::uuid END
           JOIN conversations c ON c.id = m.conversation_id
           JOIN mailboxes b ON b.id = c.mailbox_id AND lower(b.reply_domain) = lower(split_part(h.mid, '@', 2))
         ) x ORDER BY x.ord, x.created_at, x.id LIMIT $2",
    )
    .bind(&ids)
    .bind(i64::try_from(ids.len()).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(&mut *conn)
    .await?;
    let parse = |text: &str| ConversationId::parse(text).map_err(|_| RepoError::Corrupt);
    let header_matches = rows.iter().map(|text| parse(text)).collect::<Result<Vec<_>, _>>()?;
    let number = subject.map(|n| i64::try_from(n.get())).transpose().map_err(|_| RepoError::Corrupt)?;
    let subject_match: Option<String> = sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1")
        .bind(number)
        .fetch_optional(&mut *conn)
        .await?;
    let subject_match = subject_match.as_deref().map(parse).transpose()?;
    let mut candidates: Vec<String> =
        header_matches.iter().chain(subject_match.iter()).map(|c| c.to_string()).collect();
    if let TokenCheck::Valid(id) = token {
        candidates.push(id.to_string());
    }
    // Une demande effacée (P2-T8b) n'est candidate à rien : l'email ouvre une demande neuve.
    let rows = sqlx::query(
        "SELECT c.id::text AS id, c.status::text AS status, EXISTS (SELECT 1 FROM contact_emails ce
                WHERE ce.contact_id = c.contact_id AND ce.email = $2::citext)
                OR (c.channel = 'widget' AND EXISTS (SELECT 1 FROM contacts k
                    WHERE k.id = c.contact_id AND k.unverified_email = $2::citext)) AS contact
         FROM conversations c WHERE c.id = ANY($1::uuid[])
           AND NOT EXISTS (SELECT 1 FROM contacts k WHERE k.id = c.contact_id AND k.erased_at IS NOT NULL)",
    )
    .bind(&candidates)
    .bind(sender.map(EmailAddress::as_str))
    .fetch_all(&mut *conn)
    .await?;
    let mut known = Vec::with_capacity(rows.len());
    for row in &rows {
        let state = conversation_state(&row.try_get::<String, _>("status")?);
        let sender = if row.try_get("contact")? { SenderCheck::Contact } else { SenderCheck::Mismatch };
        known.push(KnownConversation { id: parse(&row.try_get::<String, _>("id")?)?, state, sender });
    }
    Ok(ThreadLookup { input: ThreadInput { token, header_matches, subject_match }, known })
}

/// La plus récente suite de `previous` dont `sender` est le contact et où un message entre encore, ni fermée ni en spam
/// (P1-T17b, `domain::threading::follow_up`). Une personne effacée n'a plus d'adresse : rien n'est trouvé.
pub async fn open_follow_up(
    conn: &mut PgConnection,
    previous: ConversationId,
    sender: &EmailAddress,
) -> Result<Option<ConversationId>, RepoError> {
    let id: Option<String> = sqlx::query_scalar(
        "SELECT c.id::text FROM conversations c
         WHERE c.previous_conversation_id = $1::uuid AND c.status NOT IN ('closed', 'spam')
           AND EXISTS (SELECT 1 FROM contact_emails e WHERE e.contact_id = c.contact_id AND e.email = $2::citext)
         ORDER BY c.created_at DESC, c.id DESC LIMIT 1",
    )
    .bind(previous.to_string())
    .bind(sender.as_str())
    .fetch_optional(conn)
    .await?;
    id.as_deref().map(ConversationId::parse).transpose().map_err(|_| RepoError::Corrupt)
}

/// Ce qu'un statut lu en base change au rattachement d'un email.
pub(crate) fn conversation_state(status: &str) -> ConversationState {
    match status {
        "closed" => ConversationState::Closed,
        "spam" => ConversationState::Spam,
        _ => ConversationState::Active,
    }
}

/// Emails du même expéditeur reçus dans l'heure avant `now` (P1-T4 D4), compte borné juste au-delà du seuil de boucle.
/// `aligned` : l'email qu'on classe a un DMARC `pass` du serveur de confiance pour le domaine de son `From`. Seuls
/// comptent les emails dans le même cas : des emails usurpés ne font pas taire les emails authentifiés de l'expéditeur.
pub async fn recent_from_sender(
    conn: &mut PgConnection,
    from: &str,
    aligned: bool,
    now: Timestamp,
) -> Result<u32, RepoError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM email_meta WHERE from_address = $1::citext
            AND received_at > 'epoch'::timestamptz + $2 * interval '1 microsecond' - interval '1 hour'
            AND received_at <= 'epoch'::timestamptz + $2 * interval '1 microsecond'
            AND coalesce(auth_results->>'dmarc' = 'pass'
                         AND lower(auth_results->>'dmarc_from') = split_part(lower($1), '@', 2), false) = $4
            LIMIT $3) AS recent",
    )
    .bind(from)
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::LOOP_MAX_PER_SENDER_PER_HOUR) + 1)
    .bind(aligned)
    .fetch_one(conn)
    .await?;
    u32::try_from(count).map_err(|_| RepoError::Corrupt)
}

/// Un email analysé, classé et rattaché, prêt à écrire.
#[derive(Debug, Clone)]
pub struct Received<'a> {
    pub pending: &'a Pending,
    pub email: &'a ParsedEmail,
    pub category: Category,
    pub thread: ThreadDecision,
    pub now: Timestamp,
    /// HTML de l'email nettoyé par `mail::html::sanitize` (P1-T6b), jamais le brut ; nettoyé de nouveau à l'affichage.
    pub html_clean: Option<&'a str>,
    /// Pièces jointes déjà rangées dans le stockage (P1-T7a), dans l'ordre du message.
    pub files: &'a [StoredFile],
    /// Accuser réception d'une nouvelle demande (P1-T16a), si l'email le mérite (`domain::ack`).
    pub acks: AutoAcks,
}

/// Capacités du job de réception : une pour ouvrir la conversation, une pour son statut (spam système ou réouverture).
#[derive(Debug)]
pub struct ReceptionCaps {
    pub open: CanIngest,
    pub status: CanIngest,
    /// Langue de la demande (P1-T13c), fixée par `decide` : événement `LanguageChanged` au nom du système.
    pub language: CanIngest,
    /// Répartition (P1-T13d) : la nouvelle demande va à un agent présent, au nom du système.
    pub routing: CanIngest,
    /// Priorité posée par une règle (P2-T23), au nom du système.
    pub priority: CanIngest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ingested {
    Message {
        conversation: ConversationId,
        ack: Acked,
    },
    /// Même clé d'idempotence qu'un email déjà ingéré : gardé dans le registre, sans nouveau message (AC-MAIL-IN-2).
    Duplicate,
    /// Rien n'est écrit : cet email a déjà une issue (deux traitements du même email), ou son brut vient d'être purgé
    /// (personne effacée pendant le traitement).
    AlreadyDone,
}

pub async fn commit_inbound(pool: &PgPool, r: Received<'_>, caps: ReceptionCaps) -> Result<Ingested, RepoError> {
    let key: [u8; 32] = Sha256::digest(r.email.key.material(r.pending.raw.as_bytes())).into();
    let mut tx = pool.begin().await?;
    // Deux emails de même clé s'attendent : le second voit le premier et devient un doublon.
    sqlx::query("SELECT pg_advisory_xact_lock(('x' || encode(substr($1, 1, 8), 'hex'))::bit(64)::bigint)")
        .bind(&key[..])
        .execute(&mut *tx)
        .await?;
    let done = sqlx::query("SELECT 1 FROM inbound_outcomes WHERE inbound_id = $1::uuid").bind(&r.pending.id);
    if done.fetch_optional(&mut *tx).await?.is_some() {
        return Ok(Ingested::AlreadyDone);
    }
    if sqlx::query("SELECT 1 FROM email_meta WHERE message_id_hash = $1")
        .bind(&key[..])
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        let duplicate = "INSERT INTO inbound_outcomes (inbound_id, outcome, sender_sha256)
                         VALUES ($1::uuid, 'duplicate', sha256(convert_to(lower($2), 'UTF8')))";
        sqlx::query(duplicate).bind(&r.pending.id).bind(r.email.from.raw.as_deref()).execute(&mut *tx).await?;
        if purged(&mut tx, r.pending).await? {
            return Ok(Ingested::AlreadyDone);
        }
        tx.commit().await?;
        return Ok(Ingested::Duplicate);
    }
    let contact = contact(&mut tx, claimed_sender(r.email), r.email.from.display_name.as_deref()).await?;
    let status = effects(r.category).status;
    // Langue (P1-T13c) : celle du message est toujours gardée avec lui ; `for_request` dit s'il peut la donner à la
    // demande.
    let language = r.email.language.as_ref();
    let unproven = attached_unverified(&r.thread, &r.email.auth, r.email.from.domain().as_deref());
    // Un accusé perdu ne demande aucun geste : la demande garde sa place dans la file, et l'avis ne la retient pas (P1-T16c).
    let ack_notice = matches!(r.thread, ThreadDecision::AckBounce { .. });
    let (conversation, mismatch) = match r.thread {
        ThreadDecision::Attach { conversation, sender, .. } => {
            let id = conversation.to_string();
            // Verrou avant la lecture : un « Résoudre » en cours de validation est vu, et le message rouvre la demande.
            sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE")
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            let Some(current) = read(&mut tx, &id).await? else { return Err(RepoError::NotFound) };
            // Spam (D3 de P1-T4) et « inchangé » n'entrent qu'en message ; un fil fermé entre-temps fait recommencer.
            if status == StatusEffect::Reopen {
                let version = current.version();
                match decide(&State::Opened(Box::new(current)), Command::ReceiveMessage { cap: caps.status }, r.now) {
                    Ok(decided) => {
                        let change = Change { decided: &decided, now: r.now, outbox: &[], audit: None };
                        write_change(&mut tx, change, AuditActor::System, version).await?;
                    }
                    Err(DomainError::NoChange) => {}
                    Err(DomainError::InvalidTransition) => return Err(RepoError::StaleVersion),
                    Err(e) => return Err(e.into()),
                }
            }
            // Fixée une fois, par le premier message concluant du contact : elle ne change plus ensuite.
            if let Some(spoken) = for_request(language, r.category, sender, unproven) {
                set_language(&mut tx, &id, *spoken, caps.language, r.now).await?;
            }
            (conversation, sender == SenderCheck::Mismatch)
        }
        // L'avis entre dans la demande de la réponse qu'il cite, jamais au nom de son contact (P2-T4c2).
        ThreadDecision::Bounce { conversation, message, outcome } => {
            bounce::record(&mut tx, &conversation.to_string(), message, outcome, caps.status, r.now).await?;
            (conversation, true)
        }
        // L'accusé n'est pas revenu à son contact : l'avis entre dans la demande, qui ne change pas d'état (P1-T16c).
        ThreadDecision::AckBounce { conversation, ack, outcome } => {
            bounce::record_ack(&mut tx, &conversation.to_string(), ack, outcome, r.now).await?;
            (conversation, true)
        }
        ThreadDecision::NewLinked { previous, sender } => {
            (open(&mut tx, &r, &contact, Some(previous), caps).await?, sender == SenderCheck::Mismatch)
        }
        // Un expéditeur illisible (D4) ou dont DMARC échoue n'est le contact de personne : rien d'automatique ne lui répond.
        ThreadDecision::New => (open(&mut tx, &r, &contact, None, caps).await?, claimed_sender(r.email).is_none()),
    };
    let id = conversation.to_string();
    if !ack_notice {
        sqlx::query("UPDATE conversations SET updated_at = now() WHERE id = $1::uuid")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
    }
    // Texte nouveau (P1-T6a) : gardé seulement s'il diffère du corps complet.
    let body = r.email.text.as_deref().unwrap_or_default();
    let message: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, raw_blob_sha256, created_at,
                               body_new_text, body_html_clean, language)
         VALUES ($1::uuid, 'inbound', $2::uuid, $3, $4, 'epoch'::timestamptz + $5 * interval '1 microsecond', $6, $7,
                 $8)
         RETURNING id::text",
    )
    .bind(&id)
    .bind(&contact)
    .bind(body)
    .bind(&r.pending.raw.as_bytes()[..])
    .bind(r.now.as_unix_micros())
    .bind(match domain::quote::new_text(body) {
        NewText::Trimmed(text) => Some(text),
        NewText::Whole => None,
    })
    .bind(r.html_clean)
    .bind(language.map(domain::Locale::as_str))
    .fetch_one(&mut *tx)
    .await?;
    let from = r.email.from.address.as_ref().map(EmailAddress::as_str);
    let from = from.or(r.email.from.raw.as_deref()).unwrap_or_default();
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, in_reply_to, references_ids,
                                 from_address, to_addresses, auth_results, suspicion, sender_mismatch, category, from_junk,
                                 received_at, attached_unverified)
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8::citext[], $9::jsonb, $10, $11, $12, $13,
                 'epoch'::timestamptz + $14 * interval '1 microsecond', $15)",
    )
    .bind(&message)
    .bind(r.email.message_id.as_deref())
    .bind(&key[..])
    .bind(&r.pending.raw.as_bytes()[..])
    .bind(r.email.in_reply_to.first())
    .bind(&r.email.references)
    .bind(from.get(..from.floor_char_boundary(limits::FROM_MAX_BYTES)).unwrap_or_default())
    .bind(&r.email.recipients)
    .bind(auth_json(&r.email.auth).to_string())
    .bind(r.email.suspicion.iter().map(|s| suspicion_name(*s)).collect::<Vec<_>>())
    .bind(mismatch)
    .bind(if ack_notice { "ack_bounce" } else { category_name(r.category) })
    .bind(r.pending.folder == MailFolder::Junk)
    .bind(r.now.as_unix_micros())
    .bind(unproven)
    .execute(&mut *tx)
    .await?;
    attachments::insert(&mut tx, &message, r.files, r.now).await?;
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome, message_id) VALUES ($1::uuid, 'ingested', $2::uuid)",
    )
    .bind(&r.pending.id)
    .bind(&message)
    .execute(&mut *tx)
    .await?;
    if purged(&mut tx, r.pending).await? {
        return Ok(Ingested::AlreadyDone);
    }
    // Un email prouvé de cette adresse la remet en service (P2-T27) ; un avis de non-remise ne prouve rien.
    if r.email.dsn.is_none() {
        crate::bouncing::lift_proven(&mut tx, r.email).await?;
    }
    let to = ack_to(r.email, r.category, &r.thread, r.now);
    let ack = ack::enqueue(&mut tx, r.acks, to.as_ref(), &message, r.pending.mailbox, r.now).await?;
    notify(&mut tx, &id).await?;
    tx.commit().await?;
    Ok(Ingested::Message { conversation, ack })
}

/// Le brut a été purgé depuis que le traitement a lu la file : tout est à annuler. À appeler **après** avoir inscrit
/// l'issue : comme la purge, elle retire la ligne de la file (0093), donc attend une purge en cours, qui est alors vue
/// ici. Plus tôt, ce verrou viendrait avant ceux des demandes et des contacts, à l'inverse d'un effacement.
async fn purged(tx: &mut PgConnection, pending: &Pending) -> Result<bool, RepoError> {
    let purge = sqlx::query("SELECT 1 FROM inbound_purges WHERE inbound_id = $1::uuid").bind(&pending.id);
    Ok(purge.fetch_optional(tx).await?.is_some())
}

/// Le contact de l'adresse validée, créé avec un email non vérifié s'il est inconnu (D5) ; sans adresse lisible, un
/// contact sans email, au nom affiché (D4), de même pour un expéditeur dont DMARC échoue. Aucune fusion automatique.
async fn contact(tx: &mut PgConnection, from: Option<&EmailAddress>, name: Option<&str>) -> Result<String, RepoError> {
    let Some(address) = from.map(EmailAddress::as_str) else {
        let insert = sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ($1) RETURNING id::text");
        return Ok(insert.bind(name).fetch_one(&mut *tx).await?);
    };
    // Deux premiers emails d'un même inconnu, traités en même temps, ne créent qu'un contact.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(address).execute(&mut *tx).await?;
    let known = sqlx::query_scalar("SELECT contact_id::text FROM contact_emails WHERE email = $1::citext");
    if let Some(id) = known.bind(address).fetch_optional(&mut *tx).await? {
        return Ok(id);
    }
    let id: String = sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ($1) RETURNING id::text")
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO contact_emails (email, contact_id) VALUES ($1::citext, $2::uuid)")
        .bind(address)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    Ok(id)
}

/// Ouvre une conversation par `decide` ; une catégorie spam la passe ensuite en spam système, toujours par `decide`.
async fn open(
    tx: &mut PgConnection,
    r: &Received<'_>,
    contact: &str,
    previous: Option<ConversationId>,
    caps: ReceptionCaps,
) -> Result<ConversationId, RepoError> {
    let id: String = sqlx::query_scalar("SELECT uuidv7()::text").fetch_one(&mut *tx).await?;
    let id = ConversationId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let command = Command::Open { cap: caps.open, id };
    let opened = decide(&State::NotOpened, command, r.now)?;
    let state = apply(&State::NotOpened, opened.events())?;
    let State::Opened(conversation) = &state else { return Err(RepoError::Corrupt) };
    let version = i64::try_from(conversation.version().get()).map_err(|_| RepoError::Corrupt)?;
    sqlx::query(
        "INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since, version,
                                    previous_conversation_id, language, reply_email)
         VALUES ($1::uuid, $2::uuid, $3::uuid, 'email', $4, 'open', 'epoch'::timestamptz + $5 * interval '1 microsecond',
                 $6, $7::uuid, NULL, $8::citext)",
    )
    .bind(id.to_string())
    .bind(contact)
    .bind(r.pending.mailbox.to_string())
    .bind(&r.email.subject)
    .bind(r.now.as_unix_micros())
    .bind(version)
    .bind(previous.map(|p| p.to_string()))
    // On répond à l'adresse d'où la personne a écrit, même si sa fiche en a une plus ancienne (P1-T16b).
    .bind(claimed_sender(r.email).map(EmailAddress::as_str))
    .execute(&mut *tx)
    .await?;
    insert_events(tx, &id.to_string(), opened.events(), AuditActor::System, r.now).await?;
    if effects(r.category).status == StatusEffect::MarkSpam {
        let spam = decide(&state, Command::MarkSpamBySystem { cap: caps.status }, r.now)?;
        let change = Change { decided: &spam, now: r.now, outbox: &[], audit: None };
        write_change(tx, change, AuditActor::System, conversation.version()).await?;
    }
    // Celui qui ouvre une demande en est le contact : sa langue, s'il est une personne, est celle de la demande. Un message
    // trop court pour la dire (« Toujours pas. ») garde celle de la demande fermée qu'il suit.
    let known = match (previous, &r.email.language) {
        (Some(previous), None) => spoken_before(tx, previous, contact).await?,
        (_, read) => *read,
    };
    if let Some(spoken) = for_request(known.as_ref(), r.category, SenderCheck::Contact, false) {
        set_language(tx, &id.to_string(), *spoken, caps.language, r.now).await?;
    }
    // Un indésirable ou une réponse automatique garde la priorité normale. Un vieil email, que personne ne reçoit, a la sienne.
    if r.category == Category::Human {
        let rank = |opened, Ranked { priority, rule }| {
            let command = Command::SetPriorityBySystem { cap: caps.priority, priority, rule: Some(rule) };
            decide(&State::Opened(Box::new(opened)), command, r.now)
        };
        routing::prioritize(tx, id, r.now, rank).await?;
    }
    if email_is_given(r.category, r.email.date, r.now) {
        let route =
            |opened, to| decide(&State::Opened(Box::new(opened)), Command::Route { cap: caps.routing, to }, r.now);
        routing::give(tx, id, r.now, route).await?;
    }
    Ok(id)
}

/// Langue de la demande `previous`, si elle est du même contact : un tiers qui écrit à la suite n'a pas forcément sa langue.
pub async fn spoken_before(
    tx: &mut PgConnection,
    previous: ConversationId,
    contact: &str,
) -> Result<Option<domain::Locale>, RepoError> {
    let language: Option<Option<String>> =
        sqlx::query_scalar("SELECT language FROM conversations WHERE id = $1::uuid AND contact_id = $2::uuid")
            .bind(previous.to_string())
            .bind(contact)
            .fetch_optional(tx)
            .await?;
    language.flatten().map(|code| domain::Locale::parse(&code)).transpose().map_err(|_| RepoError::Corrupt)
}

/// Langue fixée par la réception (P1-T13c), par `decide` (`language_from_email`, testée dans `domain`) : une langue
/// déjà connue, de la réception ou d'un agent, ne change pas. La ligne est verrouillée avant d'être lue : une écriture
/// d'agent en cours fait attendre, pas échouer la réception. Rend la version (sans `Default` : le job `mutants` ne
/// peut pas remplacer le corps par un `Ok` vide, que seuls les tests de `testkit` verraient).
async fn set_language(
    tx: &mut PgConnection,
    id: &str,
    language: domain::Locale,
    cap: CanIngest,
    now: Timestamp,
) -> Result<Version, RepoError> {
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE").bind(id).execute(&mut *tx).await?;
    let current = read(tx, id).await?.ok_or(RepoError::NotFound)?;
    let version = current.version();
    match language_from_email(current, cap, language, now)? {
        Some(decided) => {
            let change = Change { decided: &decided, now, outbox: &[], audit: None };
            Ok(write_change(tx, change, AuditActor::System, version).await?.version)
        }
        None => Ok(version),
    }
}

fn category_name(category: Category) -> &'static str {
    match category {
        Category::Human => "human",
        Category::AutoReply(AutoReplySignal::Header) => "auto_reply_header",
        Category::AutoReply(AutoReplySignal::Subject) => "auto_reply_subject",
        Category::Bulk => "bulk",
        Category::Bounce => "bounce",
        Category::ReadReceipt => "read_receipt",
        Category::Spam => "spam",
        Category::Loop => "loop",
    }
}

fn suspicion_name(reason: SuspicionReason) -> &'static str {
    match reason {
        SuspicionReason::DmarcNotPass => "dmarc_not_pass",
        SuspicionReason::AmbiguousFrom => "ambiguous_from",
        SuspicionReason::DisplayNameImpersonation => "display_name_impersonation",
    }
}

/// Verdicts du serveur de confiance (noms de RFC 8601) ; `{}` si rien n'est vérifié.
fn auth_json(auth: &AuthResults) -> Value {
    let AuthResults::Trusted(verified) = auth else { return json!({}) };
    let mut map = Map::new();
    let verdicts = [("spf", verified.spf), ("dkim", verified.dkim), ("dmarc", verified.dmarc), ("arc", verified.arc)];
    for (method, verdict) in verdicts {
        if let Some(v) = verdict {
            map.insert(method.into(), json!(verdict_name(v)));
        }
    }
    if let Some(domain) = &verified.dmarc_from {
        map.insert("dmarc_from".into(), json!(domain));
    }
    Value::Object(map)
}

fn verdict_name(verdict: AuthVerdict) -> &'static str {
    match verdict {
        AuthVerdict::Pass => "pass",
        AuthVerdict::Fail => "fail",
        AuthVerdict::SoftFail => "softfail",
        AuthVerdict::Neutral => "neutral",
        AuthVerdict::None => "none",
        AuthVerdict::TempError => "temperror",
        AuthVerdict::PermError => "permerror",
        AuthVerdict::Policy => "policy",
        AuthVerdict::Unrecognized => "unrecognized",
    }
}
