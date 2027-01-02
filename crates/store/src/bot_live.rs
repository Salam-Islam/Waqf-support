//! Arrêter et relancer le bot (BOT §6.6, §7, V4). La version désignée ne change pas. Tout agent arrête, avec un motif
//! en liste fermée ; relance qui a le droit D12 (administrateur, propriétaire, ou agent à qui on l'a donné), mais après un
//! arrêt pour « compte peut-être volé » seul un administrateur ou un propriétaire relance (G11). Il faut au moins deux
//! administrateurs actifs, comptés sous verrou, sauf pour qui publie seul d'après [`bot_rules`], et que la version passe de nouveau le contrôle du chargement
//! (empreintes, audit, liens du jour).
//! Pointeur, alerte aux administrateurs et audit sont écrits dans la même transaction. Arrêter un bot arrêté ou relancer
//! un bot en marche ne fait rien (double clic), sauf un arrêt pour « compte à risque » sur un bot arrêté pour un autre
//! motif : le motif est aggravé (jamais l'inverse), avec audit et alerte, pour que G11 ne se contourne pas en arrêtant
//! d'abord avec un motif bénin.
//! Arrêter exige `CanStopBot` (D9), relancer `CanResumeBot` (D12) ; la relance exige aussi la clé d'accès, signée pour
//! l'empreinte de la version désignée ([`bot_key`]).

use std::collections::BTreeMap;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::{CanFollowBot, CanResumeBot, CanSeeBot, CanStopBot};
use domain::bot::StopReason;
use domain::bot::graph::trail::VersionMark;
use domain::response::{AllowedLinks, ResponseError};
use domain::rights::Right;
use domain::{AgentId, ArticleId, ArticleImageId, Locale, Timestamp, limits};
use kb::bot_format::{self, FormatError, GraphExchange};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::audit;
use crate::bot::{BotStoreError, Live, live, live_of};
use crate::bot_approval::SecondPersonPolicy;
use crate::bot_key::{self, BotKey};
use crate::bot_review::{ContentDigest, Rules, Stored, content_of, number_u64, record_digest};
use crate::sessions::ReauthPurpose;
use crate::{bot_review, bot_rules, links, role_rights};

/// Administrateurs actifs exigés pour relancer (V4).
const ADMINS_TO_RESUME: usize = 2;

/// Arrête le bot. Sans clé d'accès, sauf un deuxième arrêt par le même compte en moins de `BOT_STOP_WITHOUT_KEY_EVERY` :
/// `KeyRequired` sans signature pour la version désignée (V4 : une session volée n'arrête pas le bot à chaque relance).
/// Aggraver le motif d'un arrêt ne coupe rien de plus : ni clé, ni compte.
pub async fn stop(
    conn: &mut PgConnection,
    agent: &CanStopBot,
    key: Option<BotKey<'_>>,
    reason: StopReason,
    now: Timestamp,
) -> Result<Live, BotStoreError> {
    let mut tx = conn.begin().await?;
    let version = match locked(&mut tx).await? {
        Live::Running { version } => {
            sign_second_stop(&mut tx, agent.agent(), key, as_i64(version)?, now).await?;
            version
        }
        Live::Stopped { version: Some(version) }
            if reason == StopReason::AccountAtRisk && stop_reason(&mut tx).await? != Some(reason) =>
        {
            version
        }
        stopped => return Ok(stopped),
    };
    change(&mut tx, "stopped", Some(reason), Some(agent.agent()), now).await?;
    let details =
        vec![("version", AuditValue::Int(as_i64(version)?)), ("reason", AuditValue::Code(code(reason.code())?))];
    let event = record(&mut tx, AuditActor::Agent(agent.agent()), "bot.stopped", details).await?;
    alert(&mut tx, "bot_stopped", event).await?;
    tx.commit().await?;
    Ok(Live::Stopped { version: Some(version) })
}

/// Ce compte a-t-il arrêté le bot il y a moins de `BOT_STOP_WITHOUT_KEY_EVERY` ? Son prochain arrêt exige alors sa clé.
/// `Denied` pour un compte désactivé.
async fn stopped_lately(conn: &mut PgConnection, agent: AgentId, now: Timestamp) -> Result<bool, BotStoreError> {
    let since = now.checked_sub(limits::BOT_STOP_WITHOUT_KEY_EVERY).map_err(|_| BotStoreError::Corrupt)?;
    sqlx::query_scalar(
        "SELECT coalesce(bot_stopped_at > to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond', false)
         FROM agents WHERE id = $1::uuid AND disabled_at IS NULL",
    )
    .bind(agent.to_string())
    .bind(since.as_unix_micros())
    .fetch_optional(conn)
    .await?
    .ok_or(BotStoreError::Denied)
}

/// Ce que l'écran dit du bot (P5-T5c2) : en marche ou arrêté, sur quelle version, et l'arrêt en cours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub live: Live,
    /// Empreinte de la version désignée : la clé d'accès signe pour elle.
    pub content: Option<ContentDigest>,
    pub reason: Option<StopReason>,
    /// `None` : arrêté par l'outil, ou jamais mis en marche.
    pub stopped_by: Option<String>,
    /// `AAAA-MM-JJ HH:MI`, UTC.
    pub stopped_at: Option<String>,
    /// Version en marche au moment de cet arrêt.
    pub last_served: Option<u64>,
    /// Dernier changement de cette ligne (microsecondes) : la relance ne vaut que pour l'arrêt montré ([`resume`]).
    pub changed: i64,
}

pub async fn status(conn: &mut PgConnection, _: &CanFollowBot) -> Result<Status, BotStoreError> {
    type Row = (Option<i64>, String, Option<Vec<u8>>, Option<String>, Option<String>, Option<String>, Option<i64>, i64);
    let (version, state, content, reason, stopped_by, stopped_at, last_served, changed): Row = sqlx::query_as(
        "SELECT l.version, l.state, v.content_digest, l.stop_reason, a.display_name,
                to_char(l.stopped_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), l.stopped_version,
                coalesce((extract(epoch FROM l.changed_at) * 1000000)::bigint, 0)
         FROM bot_live l LEFT JOIN bot_versions v ON v.number = l.version LEFT JOIN agents a ON a.id = l.stopped_by
         WHERE l.id = 1",
    )
    .fetch_one(conn)
    .await?;
    let number = |n: Option<i64>| n.map(number_u64).transpose();
    Ok(Status {
        live: live_of(number(version)?, &state)?,
        content: content.map(|bytes| ContentDigest::from_stored(&bytes)).transpose()?,
        reason: reason.map(|code| StopReason::parse(&code).ok_or(BotStoreError::Corrupt)).transpose()?,
        stopped_by,
        stopped_at,
        last_served: number(last_served)?,
        changed,
    })
}

/// Arrêté parce qu'il ne marche pas : par l'outil, qui a refusé sa version, ou par l'équipe avec ce motif (P1-T29). Rien d'autre
/// n'en sort : la page « Réglages » s'ouvre aussi à qui ne suit pas le bot.
pub async fn stopped_broken(conn: &mut PgConnection) -> Result<bool, BotStoreError> {
    let broken = "SELECT stop_reason IS NOT DISTINCT FROM $1 FROM bot_live WHERE id = 1";
    Ok(sqlx::query_scalar(broken).bind(StopReason::Broken.code()).fetch_one(conn).await?)
}

/// Le prochain arrêt par ce compte demandera-t-il sa clé d'accès ? Seulement pour l'écran : [`stop`] le revérifie.
pub async fn stop_needs_key(
    conn: &mut PgConnection,
    agent: &CanStopBot,
    now: Timestamp,
) -> Result<bool, BotStoreError> {
    stopped_lately(conn, agent.agent(), now).await
}

/// Note l'arrêt sur le compte ; s'il en a déjà fait un trop récent, exige d'abord la clé.
async fn sign_second_stop(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    key: Option<BotKey<'_>>,
    version: i64,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    // Le compte est tenu jusqu'au COMMIT : deux arrêts simultanés ne passent pas tous les deux sans clé.
    sqlx::query("SELECT id FROM agents WHERE id = $1::uuid FOR NO KEY UPDATE")
        .bind(agent.to_string())
        .execute(&mut **tx)
        .await?;
    if stopped_lately(tx, agent, now).await? {
        let content = ContentDigest::from_stored(&version_row(tx, version).await?.3)?;
        let key = key.ok_or(BotStoreError::KeyRequired)?;
        bot_key::require(tx, agent, key, (Right::StopBot, ReauthPurpose::BotStop(content)), now).await?;
    }
    sqlx::query(
        "UPDATE agents SET bot_stopped_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE id = $1::uuid",
    )
    .bind(agent.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Trop peu d'administrateurs actifs pour cette relance, et la personne n'a pas le droit de publier seule.
async fn too_few(
    tx: &mut Transaction<'_, Postgres>,
    admins: usize,
    resumer: &CanResumeBot,
    second: SecondPersonPolicy,
    now: Timestamp,
) -> Result<bool, BotStoreError> {
    Ok(admins < ADMINS_TO_RESUME && bot_rules::asks(tx, resumer.agent(), (second, true), now).await?)
}

/// La relance serait-elle refusée faute d'un deuxième administrateur ? Seulement pour l'écran, avant la page et la clé
/// d'accès : [`resume`] le revérifie sous verrou.
pub async fn resume_lacks_admins(
    conn: &mut PgConnection,
    resumer: &CanResumeBot,
    second: SecondPersonPolicy,
    now: Timestamp,
) -> Result<bool, BotStoreError> {
    let mut tx = conn.begin().await?;
    let admins: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agents WHERE role IN ('admin', 'owner') AND disabled_at IS NULL")
            .fetch_one(&mut *tx)
            .await?;
    too_few(&mut tx, usize::try_from(admins).unwrap_or(0), resumer, second, now).await
}

/// `seen` : le [`Status::changed`] que la personne a lu. Un autre arrêt, un motif aggravé ou une autre version depuis :
/// `Conflict`, la page est à relire (la clé d'accès, elle, ne signe que le contenu).
pub async fn resume(
    conn: &mut PgConnection,
    audit_reader: Option<&mut PgConnection>,
    resumer: &CanResumeBot,
    (key, seen): (BotKey<'_>, i64),
    rules: Rules<'_>,
    now: Timestamp,
) -> Result<Live, BotStoreError> {
    let mut tx = conn.begin().await?;
    let version = match locked(&mut tx).await? {
        Live::Stopped { version: Some(version) } => version,
        Live::Stopped { version: None } => return Err(BotStoreError::NoVersion),
        running => return Ok(running),
    };
    let changed: i64 = sqlx::query_scalar(
        "SELECT coalesce((extract(epoch FROM changed_at) * 1000000)::bigint, 0) FROM bot_live WHERE id = 1",
    )
    .fetch_one(&mut *tx)
    .await?;
    if changed != seen {
        return Err(BotStoreError::Conflict);
    }
    let number = as_i64(version)?;
    let actor = AuditActor::Agent(resumer.agent());
    if stop_reason(&mut tx).await? == Some(StopReason::AccountAtRisk) && !resumer.administers() {
        // Signe possible d'un compte volé : le refus est gardé à l'audit.
        let details = vec![("version", AuditValue::Int(number)), ("cause", AuditValue::Code(code("admin_only")?))];
        record(&mut tx, actor, "bot.resume.refused", details).await?;
        tx.commit().await?;
        return Err(BotStoreError::AdminOnly);
    }
    // Verrou partagé sur les administrateurs actifs et sur l'auteur, dans l'ordre des identifiants comme l'écran Équipe :
    // une désactivation ou une rétrogradation simultanée attend la fin de la relance, le compte reste juste jusqu'au COMMIT.
    let admins: Vec<bool> = sqlx::query_scalar(
        "SELECT role IN ('admin', 'owner') AND disabled_at IS NULL FROM agents
         WHERE (role IN ('admin', 'owner') AND disabled_at IS NULL) OR id = $1::uuid ORDER BY id FOR SHARE",
    )
    .bind(resumer.agent().to_string())
    .fetch_all(&mut *tx)
    .await?;
    // Qui publie seul même un changement à risque relance seul aussi : une équipe d'une personne n'a pas de deuxième.
    if too_few(&mut tx, admins.iter().filter(|admin| **admin).count(), resumer, rules.second, now).await? {
        return Err(BotStoreError::TooFewAdmins);
    }
    // Même contrôle qu'au chargement : une version refusée (réécrite en base, lien sorti de la liste, illisible) ne se
    // relance pas. Le refus est noté à l'audit ; le bot reste arrêté, motif gardé.
    let row = version_row(&mut tx, number).await?;
    // L'empreinte signée est celle de la version désignée ; `verdict` la compare ensuite au contenu et à l'audit.
    let signed = (Right::ResumeBot, ReauthPurpose::BotResume(ContentDigest::from_stored(&row.3)?));
    bot_key::require(&mut tx, resumer.agent(), key, signed, now).await?;
    let audit = match audit_reader {
        Some(reader) => Some(audited(reader, number).await?),
        None => None,
    };
    // Refus écrit à l'audit et validé : la signature a servi.
    if let Err(cause) = verdict(&row, number, rules.allowed, audit) {
        let details = vec![("version", AuditValue::Int(number)), ("cause", AuditValue::Code(code(cause.code())?))];
        record(&mut tx, actor, "bot.resume.refused", details).await?;
        tx.commit().await?;
        return Err(match cause {
            LoadCause::LinkRefused => BotStoreError::LinkRefused,
            LoadCause::Tampered | LoadCause::Unreadable => BotStoreError::Corrupt,
        });
    }
    change(&mut tx, "running", None, Some(resumer.agent()), now).await?;
    let event = record(&mut tx, actor, "bot.resumed", vec![("version", AuditValue::Int(number))]).await?;
    alert(&mut tx, "bot_resumed", event).await?;
    tx.commit().await?;
    Ok(Live::Running { version })
}

/// Ce que le contrôle de l'instance a trouvé au démarrage (X39).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instance {
    /// Première empreinte relevée : rien à comparer.
    Recorded,
    Same,
    /// Base servie par une autre instance ou restaurée à un instant passé : bot arrêté s'il tournait, audit écrit.
    Restored,
}

/// Compare l'empreinte de l'instance PostgreSQL qui sert la base (système, ligne de temps, base) à celle relevée au
/// démarrage précédent. Un écart veut dire une restauration : le bot en marche s'arrête (motif « broken », alerte), un
/// bot arrêté garde son motif ; l'audit le note dans les deux cas. Un assouplissement des protections qui attendait est
/// retiré. L'empreinte est ensuite mise à jour.
pub async fn check_instance(conn: &mut PgConnection, now: Timestamp) -> Result<Instance, BotStoreError> {
    let mut tx = conn.begin().await?;
    let state = locked(&mut tx).await?;
    let (stored, current): (Option<String>, String) = sqlx::query_as(
        "SELECT instance, format('%s/%s/%s', (pg_control_system()).system_identifier,
                (pg_control_checkpoint()).timeline_id, (SELECT oid FROM pg_database WHERE datname = current_database()))
         FROM bot_live WHERE id = 1",
    )
    .fetch_one(&mut *tx)
    .await?;
    let found = match stored {
        None => Instance::Recorded,
        Some(stored) if stored == current => Instance::Same,
        Some(_) => Instance::Restored,
    };
    if found == Instance::Same {
        tx.commit().await?;
        return Ok(found);
    }
    sqlx::query("UPDATE bot_live SET instance = $1 WHERE id = 1").bind(&current).execute(&mut *tx).await?;
    if found == Instance::Restored {
        bot_rules::forget_waiting(&mut tx).await?;
        role_rights::forget_waiting(&mut tx).await?;
        let version = match state {
            Live::Running { version } | Live::Stopped { version: Some(version) } => Some(as_i64(version)?),
            Live::Stopped { version: None } => None,
        };
        let details = version.map(|v| ("version", AuditValue::Int(v))).into_iter().collect();
        let event = record(&mut tx, AuditActor::System, "bot.restore.detected", details).await?;
        if let Live::Running { .. } = state {
            change(&mut tx, "stopped", Some(StopReason::Broken), None, now).await?;
            alert(&mut tx, "bot_restored", event).await?;
        }
    }
    tx.commit().await?;
    Ok(found)
}

/// Motif de l'arrêt en cours ; un motif hors liste rend le pointeur illisible, jamais une relance permise.
async fn stop_reason(tx: &mut Transaction<'_, Postgres>) -> Result<Option<StopReason>, BotStoreError> {
    let stored: Option<String> =
        sqlx::query_scalar("SELECT stop_reason FROM bot_live WHERE id = 1").fetch_one(&mut **tx).await?;
    stored.map(|code| StopReason::parse(&code).ok_or(BotStoreError::Corrupt)).transpose()
}

/// Le pointeur, verrouillé : deux gestes passent l'un après l'autre.
pub(crate) async fn locked(tx: &mut Transaction<'_, Postgres>) -> Result<Live, BotStoreError> {
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut **tx).await?;
    live(tx).await
}

async fn change(
    tx: &mut Transaction<'_, Postgres>,
    state: &str,
    reason: Option<StopReason>,
    by: Option<AgentId>,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    // À droite, les valeurs d'avant : un motif aggravé garde la version que le public voyait à l'arrêt.
    sqlx::query(
        "UPDATE bot_live SET state = $1, stop_reason = $2, changed_by = $3::uuid, changed_at = at.now,
                stopped_version = CASE WHEN $1 = 'running' THEN NULL WHEN state = 'running' THEN version ELSE stopped_version END,
                stopped_by = CASE WHEN $1 = 'stopped' THEN $3::uuid END,
                stopped_at = CASE WHEN $1 = 'stopped' THEN at.now END
         FROM (SELECT to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond' AS now) AS at
         WHERE id = 1",
    )
    .bind(state)
    .bind(reason.map(StopReason::code))
    .bind(by.map(|a| a.as_uuid().to_string()))
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Alerte à chaque administrateur actif, sans texte : seulement le modèle. La clé reprend le numéro de la ligne d'audit
/// du geste, unique.
pub(crate) async fn alert(tx: &mut Transaction<'_, Postgres>, template: &str, event: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $2 || ':' || id, jsonb_build_object('template', $1, 'agent_id', id::text)
         FROM agents WHERE role IN ('admin', 'owner') AND disabled_at IS NULL",
    )
    .bind(template)
    .bind(event)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    actor: AuditActor,
    action: &'static str,
    values: Vec<(&'static str, AuditValue)>,
) -> Result<i64, BotStoreError> {
    record_on(tx, actor, action, None, values).await
}

pub(crate) async fn record_on(
    tx: &mut Transaction<'_, Postgres>,
    actor: AuditActor,
    action: &'static str,
    target: Option<AuditTarget>,
    values: Vec<(&'static str, AuditValue)>,
) -> Result<i64, BotStoreError> {
    let mut details = AuditDetails::new();
    for (key, value) in values {
        details.insert(code(key)?, value).map_err(|_| BotStoreError::Corrupt)?;
    }
    let entry = AuditEntry { actor, action: code(action)?, target, ip_hash: None, details };
    audit::append(tx, &entry).await.map_err(|e| match e {
        audit::AuditStoreError::Database { sqlstate } => BotStoreError::Database { code: sqlstate },
        _ => BotStoreError::Corrupt,
    })
}

fn code(text: &'static str) -> Result<AuditCode, BotStoreError> {
    AuditCode::from_static(text).map_err(|_| BotStoreError::Corrupt)
}

fn as_i64(version: u64) -> Result<i64, BotStoreError> {
    i64::try_from(version).map_err(|_| BotStoreError::Corrupt)
}

/// Pourquoi la version désignée est refusée au chargement (X38). Code écrit à l'audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadCause {
    /// Empreintes qui ne correspondent plus au contenu, ou au journal d'audit de la mise en ligne.
    Tampered,
    /// Un lien n'est plus dans la liste du jour.
    LinkRefused,
    /// Contenu illisible ou hors des règles du jour (coordonnées comprises).
    Unreadable,
}

impl LoadCause {
    fn code(self) -> &'static str {
        match self {
            Self::Tampered => "tampered",
            Self::LinkRefused => "link_refused",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loaded {
    NoVersion,
    Fine {
        version: u64,
    },
    /// Audit écrit ; le bot en marche est arrêté (motif « broken ») avec une alerte, un bot déjà arrêté le reste tel quel.
    Refused {
        version: u64,
        cause: LoadCause,
    },
}

/// Contrôle au chargement (BOT §8, X38) de la version désignée : empreintes recalculées depuis la ligne, comparées à
/// celles du journal d'audit de sa mise en ligne quand `audit_reader` (rôle `app_ro`) est donné, et textes relus avec
/// la liste de liens du jour. Un écart arrête le bot avec une alerte ; rien n'est retiré en silence. Le pointeur qui
/// passe à une autre version pendant le contrôle le fait recommencer, un nombre borné de fois (puis `Conflict`).
pub async fn check_on_load(
    conn: &mut PgConnection,
    mut audit_reader: Option<&mut PgConnection>,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<Loaded, BotStoreError> {
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        match check_once(conn, audit_reader.as_deref_mut(), allowed, now).await {
            Err(BotStoreError::Conflict) => {}
            Ok(Checked::Sound { version, .. }) => return Ok(Loaded::Fine { version }),
            Ok(Checked::Other(loaded)) => return Ok(loaded),
            Err(error) => return Err(error),
        }
    }
    Err(BotStoreError::Conflict)
}

/// La version que l'équipe consulte (D7) : la dernière mise en ligne, que le bot soit en marche ou arrêté.
#[derive(Debug)]
pub enum Online {
    NoVersion,
    /// Elle ne passe plus les contrôles du jour : rien n'en est montré.
    Refused,
    Version {
        running: bool,
        exchange: GraphExchange,
    },
}

/// Lecture seule : les contrôles sont ceux de [`check_on_load`], qui seul arrête le bot. Sans `audit_reader` (journal non réglé), les
/// empreintes ne sont comparées qu'au texte.
pub async fn online(
    conn: &mut PgConnection,
    audit_reader: Option<&mut PgConnection>,
    _: &CanSeeBot,
    allowed: &AllowedLinks,
) -> Result<Online, BotStoreError> {
    let (version, running) = match live(conn).await? {
        Live::Running { version } => (version, true),
        Live::Stopped { version: Some(version) } => (version, false),
        Live::Stopped { version: None } => return Ok(Online::NoVersion),
    };
    let number = as_i64(version)?;
    let row = version_row(conn, number).await?;
    let audit = match audit_reader {
        Some(reader) => Some(audited(reader, number).await?),
        None => None,
    };
    Ok(verdict(&row, number, allowed, audit).map_or(Online::Refused, |exchange| Online::Version { running, exchange }))
}

/// Textes des réponses que cite la version désignée, même arrêtée, par réponse et par langue, tels que le public les lit. Rien sans
/// version, ou si elle ne peut plus être montrée (lien retiré de la liste du jour, empreintes de sa ligne qui ne correspondent
/// plus ; le journal d'audit n'est pas relu ici, seul le chargement le fait) : la bibliothèque reprend la
/// main, pour qu'une correction serve tout de suite. `server` : les liens de la configuration.
pub(crate) async fn cited_texts(
    conn: &mut PgConnection,
    server: &AllowedLinks,
) -> Result<Vec<(String, Vec<(Locale, String)>)>, BotStoreError> {
    let (Live::Running { version } | Live::Stopped { version: Some(version) }) = live(conn).await? else {
        return Ok(Vec::new());
    };
    let number = as_i64(version)?;
    let row = version_row(conn, number).await?;
    let allowed = links::in_force(conn, server).await?;
    if verdict(&row, number, &allowed, None).is_err() {
        return Ok(Vec::new());
    }
    let (_, languages, texts, ..) = row;
    let (_, _, responses, _) = bot_review::read_shown(&Stored { languages, texts })?;
    Ok(responses.into_iter().map(|(id, texts)| (id.as_uuid().to_string(), texts)).collect())
}

/// Le pointeur d'un bot en marche : change à chaque mise en ligne, retour arrière, arrêt ou relance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pointer {
    version: i64,
    changed_at: Option<String>,
}

impl Pointer {
    pub(crate) fn version(&self) -> i64 {
        self.version
    }
}

/// `None` : bot arrêté, sans version, ou base servie par une autre instance que celle du dernier démarrage (X39) : une
/// restauration ne remet jamais en ligne ce qui a été arrêté depuis.
pub async fn pointer(conn: &mut PgConnection) -> Result<Option<Pointer>, BotStoreError> {
    let row: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT version, changed_at::text FROM bot_live
         WHERE id = 1 AND state = 'running' AND version IS NOT NULL
           AND instance = format('%s/%s/%s', (pg_control_system()).system_identifier,
                (pg_control_checkpoint()).timeline_id, (SELECT oid FROM pg_database WHERE datname = current_database()))",
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|(version, changed_at)| Pointer { version, changed_at }))
}

/// Cette page du centre d'aide est-elle en ligne et montrée par la version désignée du bot, même arrêté ? Dans une langue que le
/// bot sert ; l'article est cherché par le numéro de son original, que le texte de la version porte tel quel.
pub async fn shows_article(conn: &mut PgConnection, page: ArticleId) -> Result<bool, BotStoreError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM articles a, bot_live l JOIN bot_versions v ON v.number = l.version
           WHERE a.id = $1::uuid AND a.live_version IS NOT NULL AND a.locale = ANY(v.languages)
             AND strpos(v.texts, a.translation_group::text) > 0)",
    )
    .bind(page.as_uuid().to_string())
    .fetch_one(conn)
    .await?)
}

/// Une version en marche et contrôlée, à montrer au public : ses textes copiés, jamais les changements en attente.
#[derive(Debug)]
pub struct Served {
    pub pointer: Pointer,
    pub languages: Vec<Locale>,
    pub exchange: GraphExchange,
    /// Désigne la version au public sans son numéro.
    pub mark: VersionMark,
    /// Largeur et hauteur de chaque image qu'elle montre : la page réserve leur place.
    pub sizes: BTreeMap<ArticleImageId, (i32, i32)>,
}

/// La version en marche, après le même contrôle que [`check_on_load`], journal d'audit exigé : un écart arrête le bot avec
/// une alerte. `None` : rien à montrer.
pub async fn load_running(
    conn: &mut PgConnection,
    audit_reader: &mut PgConnection,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<Option<Served>, BotStoreError> {
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        let Some(before) = pointer(conn).await? else { return Ok(None) };
        let (languages, exchange, mark) = match check_once(conn, Some(&mut *audit_reader), allowed, now).await {
            Ok(Checked::Sound { languages, exchange, mark, .. }) => (languages, exchange, mark),
            Ok(Checked::Other(_)) => return Ok(None),
            Err(BotStoreError::Conflict) => continue,
            Err(error) => return Err(error),
        };
        let sizes = sizes(conn, before.version).await?;
        // Le pointeur a bougé pendant le contrôle : la version contrôlée n'est peut-être plus celle en marche.
        if pointer(conn).await?.as_ref() == Some(&before) {
            let languages = languages.iter().map(|code| Locale::parse(code)).collect::<Result<_, _>>();
            let languages = languages.map_err(|_| BotStoreError::Corrupt)?;
            return Ok(Some(Served { pointer: before, languages, exchange, mark, sizes }));
        }
    }
    Err(BotStoreError::Conflict)
}

async fn sizes(conn: &mut PgConnection, version: i64) -> Result<BTreeMap<ArticleImageId, (i32, i32)>, BotStoreError> {
    let rows: Vec<(String, i32, i32)> = sqlx::query_as(
        "SELECT i.id::text, i.width, i.height FROM bot_version_images v JOIN article_images i ON i.id = v.image_id
         WHERE v.version = $1 AND i.state = 'ready'",
    )
    .bind(version)
    .fetch_all(conn)
    .await?;
    let one = |(id, width, height): (String, i32, i32)| Ok((ArticleImageId::parse(&id)?, (width, height)));
    rows.into_iter().map(one).collect::<Result<_, domain::IdError>>().map_err(|_| BotStoreError::Corrupt)
}

enum Checked {
    Sound { version: u64, languages: Vec<String>, exchange: GraphExchange, mark: VersionMark },
    Other(Loaded),
}

async fn check_once(
    conn: &mut PgConnection,
    audit_reader: Option<&mut PgConnection>,
    allowed: &AllowedLinks,
    now: Timestamp,
) -> Result<Checked, BotStoreError> {
    let version = match live(conn).await? {
        Live::Running { version } | Live::Stopped { version: Some(version) } => version,
        Live::Stopped { version: None } => return Ok(Checked::Other(Loaded::NoVersion)),
    };
    let number = as_i64(version)?;
    let row = version_row(conn, number).await?;
    let audit = match audit_reader {
        Some(reader) => Some(audited(reader, number).await?),
        None => None,
    };
    let cause = match verdict(&row, number, allowed, audit) {
        Ok(exchange) => {
            let mark = VersionMark::of(&row.4).ok_or(BotStoreError::Corrupt)?;
            return Ok(Checked::Sound { version, languages: row.1, exchange, mark });
        }
        Err(cause) => cause,
    };
    let mut tx = conn.begin().await?;
    // Le pointeur a pu bouger depuis la lecture (mise en ligne, arrêt) : on ne touche qu'à la version contrôlée.
    let running = match locked(&mut tx).await? {
        Live::Running { version: now_live } if now_live == version => true,
        Live::Stopped { version: Some(now_live) } if now_live == version => false,
        _ => return Err(BotStoreError::Conflict),
    };
    let details = vec![("version", AuditValue::Int(number)), ("cause", AuditValue::Code(code(cause.code())?))];
    let event = record(&mut tx, AuditActor::System, "bot.load.refused", details).await?;
    // Déjà arrêté : motif et auteur de l'arrêt gardés, pas de nouvelle alerte à chaque redémarrage (l'audit, lui, note
    // chaque contrôle refusé).
    if running {
        change(&mut tx, "stopped", Some(StopReason::Broken), None, now).await?;
        alert(&mut tx, "bot_load_refused", event).await?;
    }
    tx.commit().await?;
    Ok(Checked::Other(Loaded::Refused { version, cause }))
}

/// origine, langues, textes, empreinte du contenu, empreinte de l'enregistrement, note, auteur.
pub(crate) type VersionRow = (String, Vec<String>, String, Vec<u8>, Vec<u8>, String, Option<String>);

pub(crate) async fn version_row(conn: &mut PgConnection, number: i64) -> Result<VersionRow, BotStoreError> {
    Ok(sqlx::query_as(
        "SELECT origin, languages, texts, content_digest, record_digest, note, author_id::text
         FROM bot_versions WHERE number = $1",
    )
    .bind(number)
    .fetch_one(conn)
    .await?)
}

/// Empreintes (contenu, enregistrement) et auteur notés à l'audit de la mise en ligne de cette version, s'il y en a
/// exactement une.
pub(crate) async fn audited(
    reader: &mut PgConnection,
    number: i64,
) -> Result<Option<(String, String, Option<String>)>, BotStoreError> {
    let rows: Vec<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT details->>'content', details->>'record', actor_id::text FROM audit.audit_log
         WHERE action IN ('bot.version.first', 'bot.version.published', 'bot.version.rollback')
           AND details->>'version' = $1::bigint::text
         LIMIT 2",
    )
    .bind(number)
    .fetch_all(&mut *reader)
    .await?;
    Ok(match rows.as_slice() {
        [(Some(content), Some(record), author)] => Some((content.clone(), record.clone(), author.clone())),
        _ => None,
    })
}

/// Le contenu d'une version saine, sinon la cause du refus. `audit` : `Some(None)` quand le journal n'a pas exactement une mise en ligne lisible.
fn verdict(
    row: &VersionRow,
    number: i64,
    allowed: &AllowedLinks,
    audit: Option<Option<(String, String, Option<String>)>>,
) -> Result<GraphExchange, LoadCause> {
    intact(row, number, audit)?;
    match bot_format::read_graph_file(row.2.as_bytes(), allowed) {
        Ok(exchange) => Ok(exchange),
        Err(FormatError::Response(ResponseError::LinkNotAllowed)) => Err(LoadCause::LinkRefused),
        Err(_) => Err(LoadCause::Unreadable),
    }
}

/// Les empreintes de la ligne, recalculées, et celles du journal d'audit : `Tampered` si une ne correspond pas.
pub(crate) fn intact(
    row: &VersionRow,
    number: i64,
    audit: Option<Option<(String, String, Option<String>)>>,
) -> Result<(), LoadCause> {
    let (origin, languages, texts, content, record, note, author) = row;
    let codes: Vec<&str> = languages.iter().map(String::as_str).collect();
    let recomputed = content_of(&codes, texts.as_bytes());
    let record_now = record_digest(number, origin, &recomputed, note);
    if recomputed.as_bytes().as_slice() != content.as_slice() || record_now.as_slice() != record.as_slice() {
        return Err(LoadCause::Tampered);
    }
    if let Some(audit) = audit {
        let hex = |bytes: &[u8]| data_encoding::HEXLOWER.encode(bytes);
        let expected = (hex(content), hex(record), author.clone());
        if audit.as_ref() != Some(&expected) {
            return Err(LoadCause::Tampered);
        }
    }
    Ok(())
}
