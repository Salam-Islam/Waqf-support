//! P2-T42b : les réglages copiés d'une installation à une autre, sans secret. Données inventées, domaines `example.*`.

use std::collections::BTreeSet;

use domain::authz::can_change_sensitive_settings;
use domain::service_settings::ServiceSettings;
use domain::time_zone::TimeZone;
use domain::{AgentId, Role, Timestamp};
use kb::settings_file::{FileError, write};
use sqlx::PgPool;
use store::service_settings::copy::{CopyError, apply, current, mark, zone_known};
use store::service_settings::{Live, SaveError, Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const NOW: i64 = 1_800_000_000_000_001;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];

/// Une installation réglée : chaque réglage repris y est changé, et tout le reste porte un repère qu'aucun fichier ne doit montrer.
const SET: &str = "UPDATE service_settings SET tool_name = 'Aide Exemple', accent = '#7a1f5c', languages = '{fr,ar}', default_language = 'ar',
  time_zone = 'Europe/Paris', team_hours = array_fill(''::text, '{6}') || '10:00-12:00'::text, org_name = 'Association', org_address = 'Rue', org_contact = 'donnees@example.org', org_host = 'H',
  org_mail_host = 'M', org_backup_days = 30, org_outside_eu = false, privacy_updated_at = '2026-01-01', signature_fr = 'Équipe', routing_on = false, follow_up_same_person = false,
  everyday_version = 1, auto_resolve_hours = 200, reply_cancel_secs = 5, sla_low_first_hours = 1, sla_low_resolution_hours = 2,
  sla_normal_first_hours = 3, sla_normal_resolution_hours = 4, sla_high_first_hours = 5, sla_high_resolution_hours = 6,
  sla_urgent_first_hours = 7, sla_urgent_resolution_hours = 8, sla_soon_hours = 2, pause_usual_hours = 12, bot_review_days = 60,
  library_images = 2000, person_images = 50,
  lasting_version = 1, auto_close_hours = 400, raw_days = 100, sent_file_days = 400, received_file_days = 120,
  bot_list_email_months = 12, bot_list_settled_months = 24, bot_report_days = 100, article_feedback_days = 90, mailbox_archive_months = 36, anonymise_months = 48,
  signed_in_idle_hours = 8, signed_in_max_days = 2, help_version = 1, help_center = 'public', mail_version = 1,
  mail_sending = 'replies', mail_canary = true, mail_origin = 'https://repere-origine.example.org', ai_on = true,
  form_version = 1, form_sites = '{https://repere-site.example.org}', form_disposable = '{repere-jetable.example.org}'";

fn live() -> Live {
    Live::new(ServiceSettings::default())
}

async fn installation(set: Option<&'static str>) -> R<(PgPool, impl Sized)> {
    let (pool, db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role, security_changed_at)
         VALUES ($1::uuid, 'o@example.org', 'O', 'owner', to_timestamp(0))",
    )
    .bind(OWNER)
    .execute(&pool)
    .await?;
    if let Some(set) = set {
        sqlx::query(set).execute(&pool).await?;
    }
    Ok((pool, db))
}

async fn file(pool: &PgPool) -> R<String> {
    Ok(write(&current(&mut *pool.acquire().await?, &live()).await?)?)
}

async fn shown(pool: &PgPool) -> R<String> {
    Ok(mark(&current(&mut *pool.acquire().await?, &live()).await?)?)
}

/// Le propriétaire signe pour `purpose`, puis reprend `file` sous le rôle SQL de l'application.
async fn taken(pool: &PgPool, purpose: ReauthPurpose, file: &str, seen: &str) -> R<Result<Saved, CopyError>> {
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    testkit::bot::signed(pool, OWNER, session.as_bytes(), ReauthTokenHash::of(&TOKEN, purpose).as_bytes(), NOW).await?;
    // `signed` ouvre une heure ; une vraie connexion dure sept jours, que la durée réglée raccourcit.
    sqlx::query("UPDATE sessions SET expires_at = created_at + interval '7 days'").execute(pool).await?;
    let cap = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let reauth = SettingsReauth { session: &session, token: &token };
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = apply(&mut conn, &cap, reauth, &live(), (file, seen), Timestamp::from_unix_micros(NOW)?).await;
    sqlx::query("SELECT 1").execute(&mut *conn).await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn journal(pool: &PgPool) -> R<BTreeSet<String>> {
    let lines = "SELECT details->>'setting' FROM audit.audit_log WHERE action = 'settings.changed'";
    Ok(sqlx::query_scalar(lines).fetch_all(pool).await?.into_iter().collect())
}

/// Le fichier ne porte ni secret, ni ce qui ouvre au public, envoie des emails, ou ne vaut que pour cette base.
#[tokio::test]
async fn ac_p2_t42_settings_file_has_no_secret() -> R {
    let (pool, _db) = installation(Some(SET)).await?;
    let text = file(&pool).await?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    let keys: BTreeSet<&str> = json.as_object().ok_or("objet")?.keys().map(String::as_str).collect();
    let expected = "kind format tool_name accent languages time_zone team_hours organisation signatures routing everyday reminders pauses \
                    bot_review_days images lasting sessions follow_ups";
    assert_eq!(keys, expected.split_whitespace().collect());
    for hidden in [
        "repere",
        "mail_sending",
        "help_center",
        "public_bot",
        "ai_",
        "second_person",
        "lockout",
        "form_mailbox",
        "secret",
    ] {
        assert!(!text.contains(hidden), "{hidden} : {text}");
    }
    // La seule adresse est celle que la politique de confidentialité publie.
    assert_eq!((text.matches('@').count(), text.contains("donnees@example.org")), (1, true), "{text}");
    Ok(())
}

/// Chaque colonne des réglages est dans le fichier, ou laissée dehors pour une raison écrite ici : une colonne neuve oblige à choisir.
#[tokio::test]
async fn ac_p2_t42_settings_file_every_column_placed() -> R {
    let (pool, _db) = installation(None).await?;
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = 'service_settings' AND column_name NOT LIKE '%\\_version'",
    )
    .fetch_all(&pool)
    .await?;
    // Ouverture au public, liens permis et envoi ; boîte et adresses de cette base ; IA ; protections du bot ; mises à jour de ce serveur ; état de cette installation ; logo, une image.
    let left_out =
        "singleton allowed_links help_center public_bot form_on form_sites form_disposable form_mailbox mail_sending mail_canary mail_origin
        ai_on ai_calls_a_day ai_fresh_days ai_topics ai_uses bot_lockout_on bot_lockout_hours bot_second_person bot_next_lockout_on
        bot_next_lockout_hours bot_next_second_person
        bot_next_at privacy_updated_at updates_mode updates_hour updates_checked_at updates_found updates_security
        updates_by_hand setup_passed setup_ended setup_profile logo";
    let left_out: BTreeSet<&str> = left_out.split_whitespace().collect();
    // Réglages rangés autrement dans le fichier.
    let renamed = "languages default_language org_name org_address org_contact org_host org_mail_host org_backup_days
        org_outside_eu signature_fr signature_ar signature_en routing_on follow_up_same_person";
    let renamed: BTreeSet<&str> = renamed.split_whitespace().collect();
    let text = file(&pool).await?;
    let unplaced: Vec<_> = columns
        .iter()
        .map(String::as_str)
        .filter(|name| !left_out.contains(name) && !renamed.contains(name) && !text.contains(&format!("\"{name}\"")))
        .collect();
    assert!(unplaced.is_empty(), "à mettre dans le fichier ou dans la liste : {unplaced:?}");
    Ok(())
}

/// Le fichier d'une installation donne ses réglages à une autre ; ce qui n'y est pas ne bouge pas. Tout est au journal.
#[tokio::test]
async fn ac_p2_t42_settings_file_taken_by_another_installation() -> R {
    let (from, _from) = installation(Some(SET)).await?;
    let (to, _to) = installation(None).await?;
    let text = file(&from).await?;
    let done = taken(&to, ReauthPurpose::SensitiveSettings, &text, &shown(&to).await?).await?;
    assert_eq!(done?, Saved::Changed);
    assert_eq!(file(&to).await?, text);
    let untouched = "SELECT help_center IS NULL AND NOT form_on AND form_mailbox IS NULL AND mail_sending IS NULL AND mail_origin IS NULL
                     AND NOT ai_on AND bot_second_person IS NULL FROM service_settings";
    assert!(sqlx::query_scalar::<_, bool>(untouched).fetch_one(&to).await?);
    let said = journal(&to).await?;
    for name in [
        "tool_name",
        "accent",
        "languages",
        "time_zone",
        "team_hours",
        "organisation",
        "signature_fr",
        "routing",
        "follow_ups",
        "reply_cancel_secs",
        "sla_soon_hours",
        "pause_usual_hours",
        "bot_review_days",
        "library_images",
        "person_images",
        "raw_days",
        "signed_in_max_days",
    ] {
        assert!(said.contains(name), "{name} : {said:?}");
    }
    assert!(!said.contains("article_review_days"), "inchangé : {said:?}");
    // La date de la politique suit les durées et l'association.
    let dated = "SELECT privacy_updated_at = to_timestamp($1::bigint / 1000000.0) FROM service_settings";
    assert!(sqlx::query_scalar::<_, bool>(dated).bind(NOW).fetch_one(&to).await?);
    // Repris une deuxième fois : rien à écrire.
    let lines = "SELECT count(*) FROM audit.audit_log";
    let before: i64 = sqlx::query_scalar(lines).fetch_one(&to).await?;
    let again = taken(&to, ReauthPurpose::SensitiveSettings, &text, &shown(&to).await?).await?;
    assert_eq!((again?, sqlx::query_scalar::<_, i64>(lines).fetch_one(&to).await?), (Saved::Unchanged, before));
    Ok(())
}

/// Un seul réglage du fichier : lui seul est écrit. Un groupe jamais enregistré cesse alors de suivre le serveur, en entier.
#[tokio::test]
async fn ac_p2_t42_settings_file_writes_only_changes() -> R {
    for (part, names, version) in [
        (r#""tool_name":"Autre""#, vec!["tool_name"], "tool_version"),
        (r#""languages":{"offered":["ar"],"default":"ar"}"#, vec!["languages"], "languages_version"),
        (r#""time_zone":"Africa/Tunis""#, vec!["time_zone"], "zone_version"),
        (r#""team_hours":{"sunday":"09:00-12:00"}"#, vec!["team_hours"], "hours_version"),
        (r#""signatures":{"en":"Team"}"#, vec!["signature_en"], "signature_version"),
        (r#""routing":"off""#, vec!["routing"], "0"),
        (r#""follow_ups":"as_new""#, vec!["follow_ups"], "0"),
        (r#""reminders":{"sla_soon_hours":9}"#, vec!["sla_soon_hours"], "reminders_version"),
        (r#""pauses":{"pause_usual_hours":9}"#, vec!["pause_usual_hours"], "pauses_version"),
        (r#""bot_review_days":9"#, vec!["bot_review_days"], "0"),
        (r#""images":{"person_images":20}"#, vec!["person_images"], "images_version"),
        (r#""sessions":{"signed_in_max_days":3}"#, vec!["signed_in_max_days"], "signed_in_version"),
        (
            r#""lasting":{"raw_days":300}"#,
            domain::service_settings::Lasting::FIELDS.iter().map(|field| field.name).collect(),
            "lasting_version",
        ),
        (
            r#""everyday":{"reply_cancel_secs":9}"#,
            domain::service_settings::Everyday::FIELDS.iter().map(|field| field.name).collect(),
            "everyday_version",
        ),
    ] {
        let (pool, _db) = installation(None).await?;
        let text = format!(r#"{{"kind":"waqf-settings","format":1,{part}}}"#);
        let done = taken(&pool, ReauthPurpose::SensitiveSettings, &text, &shown(&pool).await?).await?;
        assert_eq!(done?, Saved::Changed, "{part}");
        assert_eq!(journal(&pool).await?, names.iter().map(|name| (*name).to_owned()).collect(), "{part}");
        let sql = format!("SELECT ({version})::bigint FROM service_settings");
        let now: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(&pool).await?;
        assert_eq!(now, i64::from(version != "0"), "{part}");
    }
    // Déjà enregistré : seul le réglage changé est au journal.
    let (pool, _db) = installation(Some(SET)).await?;
    let text = r#"{"kind":"waqf-settings","format":1,"lasting":{"raw_days":300},"everyday":{"reply_cancel_secs":9}}"#;
    taken(&pool, ReauthPurpose::SensitiveSettings, text, &shown(&pool).await?).await??;
    assert_eq!(journal(&pool).await?, ["raw_days", "reply_cancel_secs"].map(str::to_owned).into());
    Ok(())
}

/// Sans la bonne signature, sur une page périmée, ou avec un fuseau que la base ne connaît pas : rien n'est écrit.
#[tokio::test]
async fn ac_p2_t42_settings_file_refused_writes_nothing() -> R {
    use ReauthPurpose::{RemovePasskey, SensitiveSettings};
    let (pool, _db) = installation(None).await?;
    let (before, seen) = (file(&pool).await?, shown(&pool).await?);
    let text = r#"{"kind":"waqf-settings","format":1,"tool_name":"Autre","time_zone":"Europe/Nulle"}"#;
    let wrong_key = taken(&pool, RemovePasskey, text, &seen).await?;
    assert!(matches!(wrong_key, Err(CopyError::Save(SaveError::Reauth))), "{wrong_key:?}");
    let zone = taken(&pool, SensitiveSettings, text, &seen).await?;
    assert!(matches!(zone, Err(CopyError::Save(SaveError::Zone))), "{zone:?}");
    let other = taken(&pool, SensitiveSettings, "{}", &seen).await?;
    assert!(matches!(other, Err(CopyError::File(FileError::Unreadable { .. }))), "{other:?}");
    assert_eq!((file(&pool).await?, journal(&pool).await?.len()), (before, 0));
    // Un collègue change un réglage après l'affichage.
    sqlx::query("UPDATE service_settings SET routing_on = false").execute(&pool).await?;
    let stale = taken(&pool, SensitiveSettings, r#"{"kind":"waqf-settings","format":1,"tool_name":"Autre"}"#, &seen);
    let stale = stale.await?;
    assert!(matches!(stale, Err(CopyError::Save(SaveError::Stale))), "{stale:?}");
    assert!(journal(&pool).await?.is_empty());
    for (zone, known) in [("Africa/Tunis", true), ("Europe/Nulle", false)] {
        assert_eq!(zone_known(&pool, &TimeZone::parse(zone)?).await?, known, "{zone}");
    }
    Ok(())
}
