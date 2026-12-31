//! Le service d'IA extérieur (P6-T11e1, ADR 0031) : adresse, modèle, clé d'API chiffrée, essai réussi, conditions déclarées. Changé par
//! un propriétaire avec sa clé d'accès ; chaque changement laisse une ligne au journal, sans l'adresse ni la clé, et prévient par
//! email chaque administrateur et propriétaire. Rien ici n'allume l'IA ni n'appelle le service.

use std::fmt;

use aws_lc_rs::aead::{AES_256_GCM, Aad, Nonce, RandomizedNonceKey};
use aws_lc_rs::hkdf::{HKDF_SHA256, Salt};
use domain::ai_service::{ApiKey, ModelName, ServiceAddress};
use domain::ai_use::{AiUse, AiUses, UseModel};
use domain::audit::{AuditActor, AuditCode, AuditValue};
use domain::authz::CanChangeSensitiveSettings;
use domain::{AgentId, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::bot::BotStoreError;
use crate::bot_key;
use crate::bot_live::{alert, record};
use crate::bot_rules::{RulesError, owner_confirmed};
use crate::conversation::RepoError;
use crate::service_settings::{Saved, SettingsReauth};

/// Contexte de la dérivation : une autre utilisation du même secret ne donne jamais cette sous-clé.
const KEY_CONTEXT: &[u8] = b"waqf:ai-service-key:v1";
const KEY_VERSION: i16 = 1;
const SECRET_MIN_BYTES: usize = 32;

/// Sous-clé qui chiffre la clé d'API en base : sans le secret du serveur, une copie de la base ne la donne pas.
pub struct ServiceKey(RandomizedNonceKey);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("clé de chiffrement du service d'IA illisible ou trop courte")]
pub struct ServiceKeyError;

impl fmt::Debug for ServiceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServiceKey(***)")
    }
}

impl ServiceKey {
    /// Depuis le secret en hexadécimal (`ip_hash_key`).
    pub fn derive_from_hex(hex: &str) -> Result<Self, ServiceKeyError> {
        let secret = data_encoding::HEXLOWER_PERMISSIVE.decode(hex.trim().as_bytes()).map_err(|_| ServiceKeyError)?;
        if secret.len() < SECRET_MIN_BYTES {
            return Err(ServiceKeyError);
        }
        let mut subkey = [0_u8; 32];
        let parent = Salt::new(HKDF_SHA256, b"").extract(&secret);
        let derived = parent.expand(&[KEY_CONTEXT], HKDF_SHA256).and_then(|okm| okm.fill(&mut subkey));
        derived.map_err(|_| ServiceKeyError)?;
        RandomizedNonceKey::new(&AES_256_GCM, &subkey).map(Self).map_err(|_| ServiceKeyError)
    }

    fn seal(&self, id: &str, address: &ServiceAddress, key: &ApiKey) -> Result<Sealed, BotStoreError> {
        let mut bytes = key.expose().as_bytes().to_vec();
        let nonce =
            self.0.seal_in_place_append_tag(bound(id, address), &mut bytes).map_err(|_| BotStoreError::Corrupt)?;
        Ok(Sealed { nonce: nonce.as_ref().to_vec(), bytes })
    }

    /// `None` : secret du serveur changé, ou ligne modifiée à la main.
    fn open(&self, id: &str, address: &ServiceAddress, sealed: &mut Sealed) -> Option<ApiKey> {
        let nonce = Nonce::try_assume_unique_for_key(&sealed.nonce).ok()?;
        let clear = self.0.open_in_place(nonce, bound(id, address), &mut sealed.bytes).ok()?;
        ApiKey::parse(std::str::from_utf8(clear).ok()?).ok()
    }
}

struct Sealed {
    nonce: Vec<u8>,
    bytes: Vec<u8>,
}

/// Ce à quoi le chiffré est lié : la clé d'un service ne s'ouvre ni pour un autre, ni pour une autre adresse.
fn bound(id: &str, address: &ServiceAddress) -> Aad<String> {
    Aad::from(format!("{id} {address}"))
}

/// Une condition déclarée remplie : quand, et par qui.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    pub at: Timestamp,
    pub by: String,
}

/// Le service enregistré, sans sa clé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub address: ServiceAddress,
    pub model: ModelName,
    pub key_saved_at: Timestamp,
    /// Dernier essai réussi avec ces réglages exacts.
    pub tested_at: Option<Timestamp>,
    pub contract: Option<Declared>,
    pub register: Option<Declared>,
    /// Change à chaque enregistrement.
    pub revision: String,
}

#[derive(sqlx::FromRow)]
struct Row {
    address: String,
    model: String,
    key_saved_us: i64,
    tested_us: Option<i64>,
    contract_us: Option<i64>,
    contract_name: Option<String>,
    register_us: Option<i64>,
    register_name: Option<String>,
    revision: String,
}

pub async fn load(conn: &mut PgConnection) -> Result<Option<Service>, BotStoreError> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT s.address, s.model, (extract(epoch FROM s.key_saved_at) * 1000000)::bigint AS key_saved_us,
                (extract(epoch FROM s.tested_at) * 1000000)::bigint AS tested_us,
                (extract(epoch FROM s.contract_at) * 1000000)::bigint AS contract_us, c.display_name AS contract_name,
                (extract(epoch FROM s.register_at) * 1000000)::bigint AS register_us, r.display_name AS register_name,
                s.revision::text AS revision
         FROM ai_service s LEFT JOIN agents c ON c.id = s.contract_by LEFT JOIN agents r ON r.id = s.register_by",
    )
    .fetch_optional(conn)
    .await?;
    row.map(service).transpose()
}

fn service(row: Row) -> Result<Service, BotStoreError> {
    let at = |us: i64| Timestamp::from_unix_micros(us).map_err(|_| BotStoreError::Corrupt);
    let declared = |us: Option<i64>, by: Option<String>| {
        us.zip(by).map(|(us, by)| Ok::<_, BotStoreError>(Declared { at: at(us)?, by })).transpose()
    };
    Ok(Service {
        address: ServiceAddress::parse(&row.address).map_err(|_| BotStoreError::Corrupt)?,
        model: ModelName::parse(&row.model).map_err(|_| BotStoreError::Corrupt)?,
        key_saved_at: at(row.key_saved_us)?,
        tested_at: row.tested_us.map(at).transpose()?,
        contract: declared(row.contract_us, row.contract_name)?,
        register: declared(row.register_us, row.register_name)?,
        revision: row.revision,
    })
}

/// Ce que le propriétaire enregistre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub address: ServiceAddress,
    pub model: ModelName,
    /// `None` : garder la clé enregistrée. Impossible si l'adresse change.
    pub key: Option<ApiKey>,
    /// Contrat lu, registre et analyse d'impact faits. Ne comptent que pour le service déjà enregistré : un autre repart de zéro.
    pub contract: bool,
    pub register: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ServiceSaveError {
    /// Nouveau service ou nouvelle adresse : la clé doit être saisie, elle ne part jamais ailleurs.
    #[error("clé d'API à saisir")]
    KeyNeeded,
    #[error(transparent)]
    Rules(#[from] RulesError),
}

impl From<sqlx::Error> for ServiceSaveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Rules(error.into())
    }
}

impl From<BotStoreError> for ServiceSaveError {
    fn from(error: BotStoreError) -> Self {
        Self::Rules(error.into())
    }
}

/// Enregistre le service (D20), si la page montrait encore celui en vigueur (`seen`, vide : aucun).
pub async fn save(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    (sealing, wanted): (&ServiceKey, &Wanted),
    seen: &str,
    now: Timestamp,
) -> Result<Saved, ServiceSaveError> {
    let mut tx = conn.begin().await?;
    let old = confirmed(&mut tx, cap, reauth, seen, now).await?;
    if bot_key::locked_until(&mut tx, cap.agent(), now).await?.is_some() {
        return Err(RulesError::Locked.into());
    }
    let same = old.as_ref().filter(|old| old.address == wanted.address);
    let key = match (&wanted.key, same) {
        (Some(key), _) => Some(key),
        (None, Some(_)) => None,
        (None, None) => return Err(ServiceSaveError::KeyNeeded),
    };
    // Une condition vaut pour le service affiché : jamais emportée vers une autre adresse.
    let (contract, register) = (same.is_some() && wanted.contract, same.is_some() && wanted.register);
    let mut changed = Vec::new();
    if same.is_none() {
        changed.push("address");
    }
    if old.as_ref().is_none_or(|old| old.model != wanted.model) {
        changed.push("model");
    }
    if key.is_some() {
        changed.push("api_key");
    }
    let had = |declared: fn(&Service) -> bool| old.as_ref().is_some_and(declared);
    if had(|old| old.contract.is_some()) != contract {
        changed.push("contract");
    }
    if had(|old| old.register.is_some()) != register {
        changed.push("register");
    }
    if changed.is_empty() {
        // Le geste a été confirmé : sa ré-authentification est consommée quand même.
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    if same.is_none() {
        sqlx::query("DELETE FROM ai_service").execute(&mut *tx).await?;
        back_to_server(&mut tx, cap.agent(), now).await?;
    }
    if let Some(key) = key {
        let id: String = sqlx::query_scalar("SELECT coalesce((SELECT id FROM ai_service), gen_random_uuid())::text")
            .fetch_one(&mut *tx)
            .await?;
        let sealed = sealing.seal(&id, &wanted.address, key)?;
        sqlx::query(
            "INSERT INTO ai_service (id, address, model, key_version, key_nonce, key_sealed, key_saved_at)
             VALUES ($1::uuid, $2, $3, $4, $5, $6, 'epoch'::timestamptz + $7 * interval '1 microsecond')
             ON CONFLICT (singleton) DO UPDATE SET key_version = excluded.key_version, key_nonce = excluded.key_nonce,
               key_sealed = excluded.key_sealed, key_saved_at = excluded.key_saved_at",
        )
        .bind(&id)
        .bind(wanted.address.to_string())
        .bind(wanted.model.as_str())
        .bind(KEY_VERSION)
        .bind(&sealed.nonce)
        .bind(&sealed.bytes)
        .bind(now.as_unix_micros())
        .execute(&mut *tx)
        .await?;
    }
    // Un essai ne vaut que pour ce modèle et cette clé ; une condition gardée garde sa date et son auteur.
    sqlx::query(
        "UPDATE ai_service SET revision = gen_random_uuid(), tested_at = CASE WHEN model = $1 AND NOT $2 THEN tested_at END, model = $1,
           contract_at = CASE WHEN $3 THEN coalesce(contract_at, t.at) END, contract_by = CASE WHEN $3 THEN coalesce(contract_by, $5::uuid) END,
           register_at = CASE WHEN $4 THEN coalesce(register_at, t.at) END, register_by = CASE WHEN $4 THEN coalesce(register_by, $5::uuid) END
         FROM (SELECT 'epoch'::timestamptz + $6 * interval '1 microsecond' AS at) t",
    )
    .bind(wanted.model.as_str())
    .bind(key.is_some())
    .bind(contract)
    .bind(register)
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    trace(&mut tx, cap.agent(), [state(old.is_some()), "set"], &changed).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

/// Oublie le service et sa clé (D20), même pendant le délai de sécurité d'un compte, car retirer protège : il ne reste que le modèle du serveur.
pub async fn forget(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    seen: &str,
    now: Timestamp,
) -> Result<Saved, RulesError> {
    let mut tx = conn.begin().await?;
    if confirmed(&mut tx, cap, reauth, seen, now).await?.is_none() {
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    sqlx::query("DELETE FROM ai_service").execute(&mut *tx).await?;
    back_to_server(&mut tx, cap.agent(), now).await?;
    trace(&mut tx, cap.agent(), [state(true), state(false)], &[]).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

const fn state(known: bool) -> &'static str {
    if known { "set" } else { "not_set" }
}

/// Consomme la confirmation, puis rend le service en vigueur, verrouillé avec les réglages.
async fn confirmed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    seen: &str,
    now: Timestamp,
) -> Result<Option<Service>, RulesError> {
    owner_confirmed(tx, cap, reauth, now).await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut **tx).await?;
    let old = load(tx).await?;
    if old.as_ref().map_or("", |old| &old.revision) != seen {
        return Err(RulesError::Stale);
    }
    Ok(old)
}

async fn trace(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: AgentId,
    [from, to]: [&'static str; 2],
    changed: &[&'static str],
) -> Result<(), RulesError> {
    let states = [("setting", "ai_service"), ("from", from), ("to", to)];
    let mut details = Vec::new();
    for (key, value) in states.into_iter().chain(changed.iter().map(|name| (*name, "changed"))) {
        details.push((key, AuditValue::Code(AuditCode::from_static(value)?)));
    }
    let event = record(tx, AuditActor::Agent(agent), "settings.changed", details).await?;
    Ok(alert(tx, "ai_service_changed", event).await?)
}

/// Le service retiré ou remplacé, ce qui s'en servait revient au modèle du serveur : un accord donné pour l'un ne vaut pas pour
/// l'autre (ADR 0031 §4). La politique de confidentialité change de lieu, donc de date.
async fn back_to_server(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: AgentId,
    now: Timestamp,
) -> Result<(), RulesError> {
    let lines: Vec<String> = sqlx::query_scalar("SELECT ai_uses FROM service_settings").fetch_one(&mut **tx).await?;
    let uses = AiUses::parse(&lines).map_err(|_| BotStoreError::Corrupt)?;
    if uses.get(AiUse::Drafts) != UseModel::Service {
        // Une confirmation ouverte avant nommait l'ancien service : elle ne vaut plus.
        sqlx::query("UPDATE service_settings SET ai_version = ai_version + 1").execute(&mut **tx).await?;
        return Ok(());
    }
    sqlx::query(
        "UPDATE service_settings SET ai_version = ai_version + 1, ai_uses = $1,
           privacy_updated_at = CASE WHEN ai_on THEN to_timestamp($2::bigint / 1000000.0) ELSE privacy_updated_at END",
    )
    .bind(uses.with(AiUse::Drafts, UseModel::Server).lines())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    let states =
        [("setting", AiUse::Drafts.setting()), ("from", UseModel::Service.code()), ("to", UseModel::Server.code())];
    let mut details = Vec::new();
    for (key, value) in states {
        details.push((key, AuditValue::Code(AuditCode::from_static(value)?)));
    }
    record(tx, AuditActor::Agent(agent), "settings.changed", details).await?;
    Ok(())
}

/// Le service prêt à servir, clé ouverte. Pas de `Debug` : la clé y est.
pub struct Open {
    pub address: ServiceAddress,
    pub model: ModelName,
    pub key: ApiKey,
    revision: String,
}

/// Le service, s'il est choisi pour écrire les réponses, essayé et déclaré (ADR 0031 §4) **maintenant** ; sinon `None`, et rien ne doit
/// partir.
pub async fn open(conn: &mut PgConnection, sealing: &ServiceKey) -> Result<Option<Open>, BotStoreError> {
    type Row = (String, String, String, Vec<u8>, Vec<u8>, String);
    let row: Option<Row> = sqlx::query_as(
        "SELECT s.id::text, s.address, s.model, s.key_nonce, s.key_sealed, s.revision::text
         FROM ai_service s, service_settings r
         WHERE 'drafts:service' = ANY (r.ai_uses)
           AND s.tested_at IS NOT NULL AND s.contract_at IS NOT NULL AND s.register_at IS NOT NULL",
    )
    .fetch_optional(conn)
    .await?;
    let Some((id, address, model, nonce, bytes, revision)) = row else { return Ok(None) };
    let address = ServiceAddress::parse(&address).map_err(|_| BotStoreError::Corrupt)?;
    let model = ModelName::parse(&model).map_err(|_| BotStoreError::Corrupt)?;
    let key = sealing.open(&id, &address, &mut Sealed { nonce, bytes });
    Ok(key.map(|key| Open { address, model, key, revision }))
}

/// Le service choisi pour écrire les réponses, que ses conditions soient réunies ou non : ce que l'écran et la politique nomment.
pub async fn writer(conn: &mut PgConnection) -> Result<Option<ServiceAddress>, RepoError> {
    let query = "SELECT s.address FROM ai_service s, service_settings r WHERE 'drafts:service' = ANY (r.ai_uses)";
    let address: Option<String> = sqlx::query_scalar(query).fetch_optional(conn).await?;
    address.map(|address| ServiceAddress::parse(&address).map_err(|_| RepoError::Corrupt)).transpose()
}

/// Rien n'a changé depuis [`open`] : même service, mêmes réglages, toujours choisi. À vérifier juste avant **chaque** envoi.
pub async fn still(conn: &mut PgConnection, open: &Open) -> Result<bool, BotStoreError> {
    let query = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ai_service s, service_settings r
           WHERE s.revision::text = $1 AND 'drafts:service' = ANY (r.ai_uses)
             AND s.tested_at IS NOT NULL AND s.contract_at IS NOT NULL AND s.register_at IS NOT NULL)",
    );
    Ok(query.bind(&open.revision).fetch_one(conn).await?)
}

/// De quoi essayer le service enregistré.
#[derive(Debug)]
pub struct Trial {
    pub address: ServiceAddress,
    pub model: ModelName,
    pub key: ApiKey,
    pub revision: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TrialError {
    #[error("aucun service enregistré")]
    None,
    #[error("trop d'essais en un quart d'heure")]
    TooMany,
    /// Le secret du serveur a changé : la clé est à saisir de nouveau.
    #[error("clé d'API illisible")]
    KeyLost,
    #[error(transparent)]
    Store(#[from] BotStoreError),
}

/// Compte un essai et ouvre la clé. Compté avant l'appel : un essai coupé compte aussi.
pub async fn start_trial(
    conn: &mut PgConnection,
    _: &CanChangeSensitiveSettings,
    sealing: &ServiceKey,
    now: Timestamp,
) -> Result<Trial, TrialError> {
    type Row = (i32, String, String, String, Vec<u8>, Vec<u8>, String);
    let window = i64::try_from(limits::AI_TESTS_WINDOW.as_micros()).map_err(|_| BotStoreError::Corrupt)?;
    let row: Option<Row> = sqlx::query_as(
        "UPDATE ai_service SET
           tries = CASE WHEN tries_since > t.now - $2 * interval '1 microsecond' THEN least(tries + 1, $3 + 1) ELSE 1 END,
           tries_since = CASE WHEN tries_since > t.now - $2 * interval '1 microsecond' THEN tries_since ELSE t.now END
         FROM (SELECT 'epoch'::timestamptz + $1 * interval '1 microsecond' AS now) t
         RETURNING tries, id::text, address, model, key_nonce, key_sealed, revision::text",
    )
    .bind(now.as_unix_micros())
    .bind(window)
    .bind(limits::AI_TESTS_MAX)
    .fetch_optional(&mut *conn)
    .await
    .map_err(BotStoreError::from)?;
    let Some((tries, id, address, model, nonce, bytes, revision)) = row else { return Err(TrialError::None) };
    if tries > limits::AI_TESTS_MAX {
        return Err(TrialError::TooMany);
    }
    let address = ServiceAddress::parse(&address).map_err(|_| BotStoreError::Corrupt)?;
    let model = ModelName::parse(&model).map_err(|_| BotStoreError::Corrupt)?;
    let Some(key) = sealing.open(&id, &address, &mut Sealed { nonce, bytes }) else {
        // Une réussite d'avant ne vaut plus : la clé ne s'ouvre pas.
        end_trial(conn, &revision, false, now).await?;
        return Err(TrialError::KeyLost);
    };
    Ok(Trial { address, model, key, revision })
}

/// Garde le résultat d'un essai, s'il porte encore sur les réglages en vigueur. Un échec retire la réussite d'avant.
pub async fn end_trial(
    conn: &mut PgConnection,
    revision: &str,
    passed: bool,
    now: Timestamp,
) -> Result<bool, BotStoreError> {
    let done = sqlx::query(
        "UPDATE ai_service SET tested_at = CASE WHEN $2 THEN 'epoch'::timestamptz + $3 * interval '1 microsecond' END
         WHERE revision::text = $1",
    )
    .bind(revision)
    .bind(passed)
    .bind(now.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}
