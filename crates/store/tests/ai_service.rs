//! P6-T11e1 : le service d'IA extérieur et sa clé chiffrée (migration 0197, ADR 0031). Clés inventées, domaines `example.*`.

use domain::ai_service::{ApiKey, ModelName, ServiceAddress};
use domain::authz::{CanChangeSensitiveSettings, can_change_sensitive_settings};
use domain::{AgentId, Role, Timestamp, limits};
use sqlx::PgPool;
use store::ai_service::{
    self, Service, ServiceKey, ServiceKeyError, ServiceSaveError, Trial, TrialError, Wanted, end_trial, start_trial,
};
use store::bot_rules::RulesError;
use store::service_settings::{Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const NOW: i64 = 1_800_000_000_000_001;
const MINUTE: i64 = 60_000_000;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];
const API_KEY: &str = "sk-essai-0123456789-abcdef";

struct Bench {
    pool: PgPool,
    _db: testkit::db::TestDb,
    sealing: ServiceKey,
}

fn at(us: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(us)?)
}

fn cap() -> R<CanChangeSensitiveSettings> {
    Ok(can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?)
}

fn wanted(address: &str, key: Option<&str>) -> R<Wanted> {
    Ok(Wanted {
        address: ServiceAddress::parse(address)?,
        model: ModelName::parse("modele-1")?,
        key: key.map(ApiKey::parse).transpose()?,
        contract: false,
        register: false,
    })
}

async fn bench() -> R<Bench> {
    let (pool, _db) = testkit::db::fresh().await?;
    for (id, role) in [(OWNER, "owner"), ("00000000-0000-0000-0000-0000000000a2", "admin")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'Awa', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(&pool)
        .await?;
    }
    Ok(Bench { pool, _db, sealing: ServiceKey::derive_from_hex(&"21".repeat(32))? })
}

impl Bench {
    /// Le propriétaire touche sa clé pour `purpose`.
    async fn signed(&self, purpose: ReauthPurpose) -> R {
        let session = SessionHash::of_token(&SESSION);
        sqlx::query("DELETE FROM sessions").execute(&self.pool).await?;
        let token = ReauthTokenHash::of(&TOKEN, purpose);
        Ok(testkit::bot::signed(&self.pool, OWNER, session.as_bytes(), token.as_bytes(), NOW).await?)
    }

    /// Puis enregistre, sous le rôle SQL de l'application ; `None` : oublie le service.
    async fn save_at(&self, wanted: Option<&Wanted>, seen: &str, now: i64) -> R<Result<Saved, ServiceSaveError>> {
        let (session, token) =
            (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
        let reauth = SettingsReauth { session: &session, token: &token };
        let mut conn = self.pool.acquire().await?;
        sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
        let done = match wanted {
            Some(wanted) => ai_service::save(&mut conn, &cap()?, reauth, (&self.sealing, wanted), seen, at(now)?).await,
            None => ai_service::forget(&mut conn, &cap()?, reauth, seen, at(now)?).await.map_err(Into::into),
        };
        sqlx::query("RESET ROLE").execute(&mut *conn).await?;
        Ok(done)
    }

    async fn save(&self, wanted: &Wanted) -> R<Service> {
        self.signed(ReauthPurpose::SensitiveSettings).await?;
        let seen = self.stored().await?.map_or(String::new(), |s| s.revision);
        self.save_at(Some(wanted), &seen, NOW).await??;
        Ok(self.stored().await?.ok_or("service enregistré")?)
    }

    async fn stored(&self) -> R<Option<Service>> {
        Ok(ai_service::load(&mut *self.pool.acquire().await?).await?)
    }

    async fn trial(&self, now: i64) -> R<Result<Trial, TrialError>> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
        let started = start_trial(&mut conn, &cap()?, &self.sealing, at(now)?).await;
        sqlx::query("RESET ROLE").execute(&mut *conn).await?;
        Ok(started)
    }

    async fn passed(&self, revision: &str) -> R<bool> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
        let kept = end_trial(&mut conn, revision, true, at(NOW)?).await;
        sqlx::query("RESET ROLE").execute(&mut *conn).await?;
        Ok(kept?)
    }

    async fn lines(&self) -> R<Vec<serde_json::Value>> {
        let sql = "SELECT details FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq";
        Ok(sqlx::query_scalar(sql).fetch_all(&self.pool).await?)
    }

    async fn told(&self) -> R<i64> {
        let sql =
            "SELECT count(*) FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = 'ai_service_changed'";
        Ok(sqlx::query_scalar(sql).fetch_one(&self.pool).await?)
    }
}

/// La clé ne se lit ni en base, ni au journal, ni dans les annonces, ni dans l'export ; elle s'ouvre pour l'essai.
#[tokio::test]
async fn ac_p6_t11_key_never_shown_nor_exported() -> R {
    let b = bench().await?;
    assert_eq!(b.stored().await?, None);
    assert!(matches!(b.trial(NOW).await?, Err(TrialError::None)));
    let saved = b.save(&wanted("https://ia.example.org/v1", Some(API_KEY))?).await?;
    assert_eq!((saved.address.to_string().as_str(), saved.model.as_str()), ("https://ia.example.org/v1", "modele-1"));
    assert_eq!((saved.key_saved_at, saved.tested_at), (at(NOW)?, None));
    assert_eq!((saved.contract, saved.register), (None, None));
    let everything: String = sqlx::query_scalar(
        "SELECT concat((SELECT to_jsonb(s) || jsonb_build_object('sealed', encode(key_sealed, 'escape')) FROM ai_service s)::text,
                       (SELECT jsonb_agg(details) FROM audit.audit_log)::text, (SELECT jsonb_agg(payload) FROM outbox)::text)",
    )
    .fetch_one(&b.pool)
    .await?;
    assert!(everything.contains("ia.example.org") && !everything.contains("sk-essai"), "{everything}");
    assert_eq!(
        b.lines().await?,
        [
            serde_json::json!({"setting": "ai_service", "from": "not_set", "to": "set", "address": "changed", "model": "changed",
                            "api_key": "changed"})
        ]
    );
    assert_eq!(b.told().await?, 2);
    let left = |name: &str| store::full_export::LEFT_OUT.iter().any(|(table, _)| *table == name);
    assert!(left("ai_service") && store::full_export::TABLES.iter().all(|t| t.name != "ai_service"));
    for role in ["app_ro"] {
        let may: bool = sqlx::query_scalar("SELECT has_table_privilege($1, 'public.ai_service', 'SELECT')")
            .bind(role)
            .fetch_one(&b.pool)
            .await?;
        assert!(!may, "{role}");
    }
    let trial = b.trial(NOW).await??;
    assert_eq!((trial.key.expose(), trial.revision.as_str()), (API_KEY, saved.revision.as_str()));
    assert!(!format!("{trial:?} {:?}", b.sealing).contains("sk-essai"));
    Ok(())
}

/// Une clé ne suit jamais vers une autre adresse : elle se ressaisit, et tout ce qui était acquis repart de zéro.
#[tokio::test]
async fn ac_p6_t11_new_address_forgets_the_key() -> R {
    let b = bench().await?;
    let first = b.save(&wanted("https://ia.example.org/v1", Some(API_KEY))?).await?;
    assert!(b.passed(&first.revision).await?);
    let all = |address, key| {
        Ok::<_, Box<dyn std::error::Error>>(Wanted { contract: true, register: true, ..wanted(address, key)? })
    };
    let ready = b.save(&all("https://ia.example.org/v1", None)?).await?;
    let by = |declared: &Option<ai_service::Declared>| declared.as_ref().map(|d| (d.by.clone(), d.at));
    assert_eq!(
        (by(&ready.contract), by(&ready.register)),
        (Some(("Awa".to_owned(), at(NOW)?)), Some(("Awa".to_owned(), at(NOW)?)))
    );
    assert_eq!(ready.tested_at, Some(at(NOW)?), "un essai survit à une condition cochée");
    for moved in ["https://ia.example.org/v2", "https://autre.example.org/v1"] {
        b.signed(ReauthPurpose::SensitiveSettings).await?;
        let refused = b.save_at(Some(&all(moved, None)?), &ready.revision, NOW).await?;
        assert!(matches!(refused, Err(ServiceSaveError::KeyNeeded)), "{moved} : {refused:?}");
    }
    assert_eq!(b.stored().await?.as_ref(), Some(&ready));
    let moved = b.save(&all("https://ia.example.org/v2", Some("autre-cle"))?).await?;
    assert_eq!((moved.tested_at, moved.contract, moved.register), (None, None, None));
    assert_eq!(b.trial(NOW).await??.key.expose(), "autre-cle");
    let lines = b.lines().await?;
    assert_eq!(
        lines.get(1..).ok_or("lignes")?,
        [
            serde_json::json!({"setting": "ai_service", "from": "set", "to": "set", "contract": "changed", "register": "changed"}),
            serde_json::json!({"setting": "ai_service", "from": "set", "to": "set", "address": "changed", "api_key": "changed",
                               "contract": "changed", "register": "changed"}),
        ]
    );
    Ok(())
}

/// Une clé déplacée dans la base, vers une autre adresse ou un autre service, ne s'ouvre pas ; ni avec un autre secret.
#[tokio::test]
async fn ac_p6_t11_moved_key_does_not_open() -> R {
    let mut b = bench().await?;
    for change in [
        "address = 'https://pirate.example.org/v1'",
        "address = 'https://ia.example.org/v2'",
        "id = gen_random_uuid()",
        "key_sealed = key_sealed || '\\x00'",
        "key_nonce = '\\x000000000000000000000000'",
    ] {
        b.save(&wanted("https://ia.example.org/v1", Some(API_KEY))?).await?;
        assert!(b.trial(NOW).await?.is_ok());
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE ai_service SET {change}"))).execute(&b.pool).await?;
        assert!(matches!(b.trial(NOW).await?, Err(TrialError::KeyLost)), "{change}");
        sqlx::query("DELETE FROM ai_service").execute(&b.pool).await?;
    }
    b.save(&wanted("https://ia.example.org/v1", Some(API_KEY))?).await?;
    b.sealing = ServiceKey::derive_from_hex(&"22".repeat(32))?;
    sqlx::query("UPDATE ai_service SET tested_at = now()").execute(&b.pool).await?;
    assert!(matches!(b.trial(NOW).await?, Err(TrialError::KeyLost)));
    assert_eq!(b.stored().await?.and_then(|s| s.tested_at), None, "la réussite d'avant ne vaut plus");
    for bad in ["", "zz", &"21".repeat(31)] {
        assert_eq!(ServiceKey::derive_from_hex(bad).err(), Some(ServiceKeyError));
    }
    assert_eq!(format!("{:?}", b.sealing), "ServiceKey(***)");
    // Deux enregistrements de la même clé ne se ressemblent pas.
    let sealed =
        async || sqlx::query_scalar::<_, Vec<u8>>("SELECT key_sealed FROM ai_service").fetch_one(&b.pool).await;
    let before = sealed().await?;
    b.save(&wanted("https://ia.example.org/v1", Some(API_KEY))?).await?;
    assert_ne!(sealed().await?, before);
    Ok(())
}

/// D20 : la confirmation du bon geste, une fois, et une page à jour ; une page sans changement n'écrit rien.
#[tokio::test]
async fn ac_p6_t11_service_saved_with_the_key_once() -> R {
    let b = bench().await?;
    let new = wanted("https://ia.example.org/v1", Some(API_KEY))?;
    b.signed(ReauthPurpose::RemovePasskey).await?;
    let refused =
        |done: &Result<Saved, ServiceSaveError>| matches!(done, Err(ServiceSaveError::Rules(RulesError::Reauth)));
    assert!(refused(&b.save_at(Some(&new), "", NOW).await?), "confirmation d'un autre geste");
    b.signed(ReauthPurpose::SensitiveSettings).await?;
    let stale =
        |done: &Result<Saved, ServiceSaveError>| matches!(done, Err(ServiceSaveError::Rules(RulesError::Stale)));
    assert!(stale(&b.save_at(Some(&new), "autre", NOW).await?));
    assert_eq!(b.save_at(Some(&new), "", NOW).await??, Saved::Changed);
    let first = b.stored().await?.ok_or("service")?;
    assert!(refused(&b.save_at(Some(&new), &first.revision, NOW).await?), "usage unique");
    b.signed(ReauthPurpose::SensitiveSettings).await?;
    assert!(stale(&b.save_at(Some(&new), "", NOW).await?), "un service existe déjà");
    let same = Wanted { key: None, ..new };
    assert_eq!(b.save_at(Some(&same), &first.revision, NOW).await??, Saved::Unchanged);
    assert_eq!((b.stored().await?.ok_or("service")?, b.lines().await?.len()), (first.clone(), 1));
    // Oublier : la clé disparaît de la base ; recommencer sans service ne dit rien.
    b.signed(ReauthPurpose::SensitiveSettings).await?;
    assert_eq!(b.save_at(None, &first.revision, NOW).await??, Saved::Changed);
    assert_eq!(b.stored().await?, None);
    b.signed(ReauthPurpose::SensitiveSettings).await?;
    assert_eq!(b.save_at(None, "", NOW).await??, Saved::Unchanged);
    assert_eq!(
        b.lines().await?.get(1..),
        Some(&[serde_json::json!({"setting": "ai_service", "from": "set", "to": "not_set"})][..])
    );
    assert_eq!(b.told().await?, 4);
    Ok(())
}

/// Un essai réussi ne vaut que pour ces réglages, et un échec le retire ; les essais sont comptés par quart d'heure.
#[tokio::test]
async fn ac_p6_t11_trial_only_counts_for_these_settings() -> R {
    let b = bench().await?;
    let new = wanted("https://ia.example.org/v1", Some(API_KEY))?;
    let first = b.save(&new).await?;
    assert!(b.passed(&first.revision).await?);
    let other = b.save(&Wanted { model: ModelName::parse("modele-2")?, key: None, ..new.clone() }).await?;
    assert_eq!(other.tested_at, None, "autre modèle");
    assert!(!b.passed(&first.revision).await?, "essai des réglages d'avant");
    assert_eq!(b.stored().await?.ok_or("service")?.tested_at, None);
    assert!(b.passed(&other.revision).await?);
    assert_eq!(b.stored().await?.ok_or("service")?.tested_at, Some(at(NOW)?));
    assert!(end_trial(&mut *b.pool.acquire().await?, &other.revision, false, at(NOW)?).await?);
    assert_eq!(b.stored().await?.ok_or("service")?.tested_at, None, "échec");
    assert!(b.passed(&other.revision).await?);
    let rekeyed = b.save(&Wanted { model: ModelName::parse("modele-2")?, ..new }).await?;
    assert_eq!(rekeyed.tested_at, None, "autre clé");
    for n in 1..=limits::AI_TESTS_MAX {
        assert!(b.trial(NOW).await?.is_ok(), "{n}");
    }
    assert!(matches!(b.trial(NOW + 14 * MINUTE).await?, Err(TrialError::TooMany)));
    assert!(b.trial(NOW + 15 * MINUTE).await?.is_ok(), "nouveau quart d'heure");
    let tries: i32 = sqlx::query_scalar("SELECT tries FROM ai_service").fetch_one(&b.pool).await?;
    assert_eq!(tries, 1);
    Ok(())
}

/// P6-T12b : le service ne s'ouvre que choisi, essayé et déclaré, et `still` voit tout changement. Le remplacer ou l'oublier rend
/// l'écriture au modèle du serveur, au journal, et la politique change de date.
#[tokio::test]
async fn ac_p6_t12_service_opens_only_with_every_condition() -> R {
    let b = bench().await?;
    let mut one = wanted("https://ia.example.org/v1", Some(API_KEY))?;
    b.save(&one).await?;
    (one.key, one.contract, one.register) = (None, true, true);
    let saved = b.save(&one).await?;
    let open = async || -> R<Option<ai_service::Open>> {
        let mut conn = b.pool.acquire().await?;
        sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
        let open = ai_service::open(&mut conn, &b.sealing).await;
        let writer = ai_service::writer(&mut conn).await;
        sqlx::query("RESET ROLE").execute(&mut *conn).await?;
        let chosen: bool = sqlx::query_scalar(
            "SELECT 'drafts:service' = ANY (ai_uses) AND EXISTS (SELECT 1 FROM ai_service) FROM service_settings",
        )
        .fetch_one(&mut *conn)
        .await?;
        assert_eq!(writer?.is_some(), chosen);
        Ok(open?)
    };
    assert!(open().await?.is_none(), "ni choisi, ni essayé");
    assert!(b.passed(&saved.revision).await?);
    assert!(open().await?.is_none(), "pas choisi");
    let choose =
        "UPDATE service_settings SET ai_on = true, ai_uses = '{drafts:service}', privacy_updated_at = to_timestamp(0)";
    sqlx::query(choose).execute(&b.pool).await?;
    let first = open().await?.ok_or("toutes les conditions")?;
    assert_eq!(
        (first.address.host(), first.model.as_str(), first.key.expose()),
        ("ia.example.org", "modele-1", API_KEY)
    );
    let still = async || -> R<bool> { Ok(ai_service::still(&mut *b.pool.acquire().await?, &first).await?) };
    assert!(still().await?);
    one.contract = false;
    b.save(&one).await?;
    assert!(open().await?.is_none() && !still().await?, "déclaration retirée");
    one.contract = true;
    b.save(&one).await?;
    assert!(open().await?.is_some() && !still().await?, "les réglages ont changé depuis");

    let mut elsewhere = wanted("https://autre.example.org/v1", Some(API_KEY))?;
    elsewhere.contract = true;
    b.save(&elsewhere).await?;
    let read = "SELECT cardinality(ai_uses), ai_version, privacy_updated_at > to_timestamp(0) FROM service_settings";
    let after: (i32, i64, bool) = sqlx::query_as(read).fetch_one(&b.pool).await?;
    assert_eq!(after, (0, 2, true), "un accord ne passe pas d'un service à l'autre");
    let back = serde_json::json!({"setting": "ai_use_drafts", "from": "service", "to": "server"});
    assert_eq!(b.lines().await?.iter().filter(|line| **line == back).count(), 1);

    sqlx::query("UPDATE service_settings SET ai_on = false, ai_uses = '{drafts:service,summary:off}', privacy_updated_at = to_timestamp(0)")
        .execute(&b.pool)
        .await?;
    let seen = b.stored().await?.ok_or("service")?.revision;
    b.signed(ReauthPurpose::SensitiveSettings).await?;
    b.save_at(None, &seen, NOW).await??;
    let left: (Vec<String>, bool) =
        sqlx::query_as("SELECT ai_uses, privacy_updated_at = to_timestamp(0) FROM service_settings")
            .fetch_one(&b.pool)
            .await?;
    assert_eq!(left, (vec!["summary:off".to_owned()], true), "éteinte, l'IA ne change pas la politique");
    // Pas encore choisi : une confirmation ouverte avant le changement ne vaut plus, elle nommait l'ancien service.
    let version =
        async || sqlx::query_scalar::<_, i64>("SELECT ai_version FROM service_settings").fetch_one(&b.pool).await;
    b.save(&wanted("https://ia.example.org/v1", Some(API_KEY))?).await?;
    let before = version().await?;
    b.save(&wanted("https://autre.example.org/v1", Some(API_KEY))?).await?;
    assert_eq!(version().await?, before + 1);
    assert_eq!(b.lines().await?.iter().filter(|line| **line == back).count(), 2);
    Ok(())
}
