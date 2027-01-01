//! P2-T8a (F-ADMIN-1) : réglages gardés en base (migration 0110), changés par qui en a le droit, au journal.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::accent::Accent;
use domain::authz::{
    CanChangeSensitiveSettings, CanChangeSettings, can_change_sensitive_settings, can_change_settings,
};
use domain::organisation::{Organisation, Typed};
use domain::outgoing::{Ground, Outgoing, Sending};
use domain::public_site::{FormSettings, FormState, HelpCenter};
use domain::retention::{RetentionMode, RetentionPolicy};
use domain::routing::Routing;
use domain::service_settings::{Everyday, Lasting, ServiceSettings};
use domain::signature::Signatures;
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::tool_name::ToolName;
use domain::{AgentId, EmailAddress, Role, Timestamp};
use sqlx::PgPool;
use store::routing;
use store::service_settings::team_hours::{save_team_hours, team_hours};
use store::service_settings::{self, Live, Overview, Privacy, SaveError, Saved, ServerForm, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];
const DAY: [u32; 10] = [48, 5, 20, 80, 10, 40, 5, 30, 2, 8];

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_800_000_000_000_000)?)
}

fn everyday_cap() -> R<CanChangeSettings> {
    Ok(can_change_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Admin)?)?)
}

fn lasting_cap() -> R<CanChangeSensitiveSettings> {
    Ok(can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?)
}

async fn owner(pool: &PgPool) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'o@example.org', 'O', 'owner')")
        .bind(OWNER)
        .execute(pool)
        .await?;
    Ok(())
}

/// La propriétaire vient de se ré-authentifier pour ce geste.
async fn reauthenticated(pool: &PgPool) -> R {
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind, reauth_at, reauth_token_hash)
         SELECT sha256($1), $2::uuid, t, t, t + interval '1 day', 'full', t, sha256('waqf:reauth:sensitive_settings:'::bytea || $3)
         FROM (SELECT 'epoch'::timestamptz + $4 * interval '1 microsecond' AS t) AS now
         ON CONFLICT (id_hash) DO UPDATE SET reauth_at = EXCLUDED.reauth_at, reauth_token_hash = EXCLUDED.reauth_token_hash",
    )
    .bind(SESSION.as_slice())
    .bind(OWNER)
    .bind(TOKEN.as_slice())
    .bind(now()?.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Lignes du journal : réglage, ancienne valeur, nouvelle, auteur.
async fn logged(pool: &PgPool) -> R<Vec<(String, i64, i64, String)>> {
    Ok(sqlx::query_as(
        "SELECT details->>'setting', (details->>'from')::bigint, (details->>'to')::bigint, actor_id::text
         FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(pool)
    .await?)
}

/// Jamais enregistrés : les réglages du serveur. Enregistrés : ceux de la base, chaque changement au journal avec son
/// ancienne valeur ; les mêmes valeurs n'écrivent rien.
#[tokio::test]
async fn ac_p2_t8a_saved_settings_win_and_are_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    assert_eq!(live.reload(&pool).await?.settings, ServiceSettings::default());
    let mut conn = pool.acquire().await?;
    let same = live.get().everyday();
    // Première fois, mêmes valeurs : écrites et au journal, le groupe ne suit plus la configuration du serveur.
    assert_eq!(service_settings::save_everyday(&mut conn, &everyday_cap()?, &live, same, 0).await?, Saved::Changed);
    let fixed: Vec<_> = logged(&pool).await?.into_iter().map(|(name, from, to, _)| (name, from == to)).collect();
    assert_eq!(fixed, Everyday::FIELDS.map(|field| (field.name.to_owned(), true)));
    assert_eq!(service_settings::save_everyday(&mut conn, &everyday_cap()?, &live, same, 1).await?, Saved::Unchanged);
    assert_eq!(logged(&pool).await?.len(), Everyday::FIELDS.len());

    let mut values = same.values();
    (values[0], values[9]) = (48, 36);
    let new = Everyday::from_values(values)?;
    assert_eq!(service_settings::save_everyday(&mut conn, &everyday_cap()?, &live, new, 1).await?, Saved::Changed);
    assert_eq!(live.get().everyday(), new, "servi tout de suite, sans redémarrer");
    let line = |name: &str, from, to| (name.to_owned(), from, to, OWNER.to_owned());
    assert_eq!(
        logged(&pool).await?.split_off(Everyday::FIELDS.len()),
        [line("auto_resolve_hours", 168, 48), line("sla_urgent_resolution_hours", 72, 36)]
    );
    let restarted = Live::new(ServiceSettings::default());
    let read = restarted.reload(&pool).await?;
    assert_eq!((read.settings.everyday(), read.versions), (new, (2, 0)));
    assert_eq!(restarted.get(), live.get());
    Ok(())
}

/// Clôture, brut et fichiers envoyés ; les autres durées, celles sans réglage.
fn kept(first: [u32; 3]) -> [u32; 10] {
    let mut values = Lasting::FIELDS.map(|field| field.proposed);
    values[..3].copy_from_slice(&first);
    values
}

/// Page restée ouverte pendant qu'un collègue enregistrait : refus, rien d'écrit.
#[tokio::test]
async fn ac_p2_t8a_stale_settings_page_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    reauthenticated(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let mut conn = pool.acquire().await?;
    let (first, second) = (Everyday::from_values(DAY)?, ServiceSettings::default().everyday());
    service_settings::save_everyday(&mut conn, &everyday_cap()?, &live, first, 0).await?;
    let stale = service_settings::save_everyday(&mut conn, &everyday_cap()?, &live, second, 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let reauth = SettingsReauth { session: &session, token: &token };
    let lasting = Lasting::from_values(kept([336, 90, 365]))?;
    let stale = service_settings::save_lasting(&mut conn, &lasting_cap()?, reauth, &live, lasting, 1, now()?).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    // L'autre groupe a sa propre version ; un refus ne consomme pas la ré-authentification.
    assert_eq!(
        service_settings::save_lasting(&mut conn, &lasting_cap()?, reauth, &live, lasting, 0, now()?).await?,
        Saved::Changed
    );
    assert_eq!(
        (live.get().everyday(), live.get().lasting(), live.reload(&pool).await?.versions),
        (first, lasting, (1, 1))
    );
    Ok(())
}

/// Ce qui ferme ou supprime pour toujours exige une ré-authentification récente pour ce geste, consommée par lui.
#[tokio::test]
async fn ac_p2_t8a_sensitive_settings_require_reauth() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    reauthenticated(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let mut conn = pool.acquire().await?;
    // Avec les seuls droits de l'application.
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let session = SessionHash::of_token(&SESSION);
    let lasting = Lasting::from_values(kept([336, 90, 365]))?;
    let other = ReauthTokenHash::of(&TOKEN, ReauthPurpose::ManageTeam);
    let reauth = SettingsReauth { session: &session, token: &other };
    let refused = service_settings::save_lasting(&mut conn, &lasting_cap()?, reauth, &live, lasting, 0, now()?).await;
    assert!(matches!(refused, Err(SaveError::Reauth)), "{refused:?}");
    assert_eq!(live.reload(&pool).await?.settings, ServiceSettings::default());
    let token = ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings);
    let reauth = SettingsReauth { session: &session, token: &token };
    let old = service_settings::load(&pool, &ServiceSettings::default()).await?;
    service_settings::save_lasting(&mut conn, &lasting_cap()?, reauth, &live, lasting, 0, now()?).await?;
    live.publish(old);
    assert_eq!(live.get().lasting(), lasting, "une lecture finie après ne remet pas les anciennes durées");
    let logged = logged(&pool).await?;
    let names: Vec<(&str, i64, i64)> = logged.iter().map(|(n, from, to, _)| (n.as_str(), *from, *to)).collect();
    assert_eq!(
        names,
        [
            ("auto_close_hours", 0, 336),
            ("raw_days", 0, 90),
            ("sent_file_days", 0, 365),
            ("received_file_days", 90, 90),
            ("bot_list_email_months", 24, 24),
            ("bot_list_settled_months", 36, 36),
            ("bot_report_days", 366, 366),
            ("article_feedback_days", 180, 180),
            ("mailbox_archive_months", 24, 24),
            ("anonymise_months", 0, 0),
        ]
    );
    let again = service_settings::save_lasting(
        &mut conn,
        &lasting_cap()?,
        reauth,
        &live,
        Lasting::from_values(kept([0; 3]))?,
        1,
        now()?,
    )
    .await;
    assert!(matches!(again, Err(SaveError::Reauth)), "une ré-authentification ne sert qu'une fois : {again:?}");
    Ok(())
}

/// « Jamais » choisi quand le serveur est à l'essai (montré comme 0) : enregistré quand même, il tient si le serveur passe
/// ensuite à la suppression. Sans changement, la ré-authentification est consommée aussi ; un propriétaire retiré
/// n'enregistre plus rien.
#[tokio::test]
async fn ac_p2_t8a_never_is_kept_even_when_already_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let server = |mode| -> R<ServiceSettings> {
        let retention = Some(RetentionPolicy::from_days(mode, Some(90), Some(365))?);
        Ok(ServiceSettings { retention, ..ServiceSettings::default() })
    };
    let live = Live::new(server(RetentionMode::Count)?);
    let never = Lasting::from_values(kept([0; 3]))?;
    assert_eq!(live.get().lasting(), never);
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let reauth = SettingsReauth { session: &session, token: &token };
    let cap = lasting_cap()?;
    let at = now()?;
    // Une connexion par enregistrement : un refus rend ses verrous avec elle.
    let save = async |new, seen| {
        let mut conn = pool.acquire().await?;
        service_settings::save_lasting(&mut conn, &cap, reauth, &live, new, seen, at).await
    };
    for (seen, expected) in [(0, Saved::Changed), (1, Saved::Unchanged)] {
        reauthenticated(&pool).await?;
        let saved = save(never, seen).await?;
        assert_eq!(saved, expected);
        let again = save(never, 1).await;
        assert!(matches!(again, Err(SaveError::Reauth)), "{again:?}");
    }
    assert_eq!(logged(&pool).await?.len(), 10);
    let later = Live::new(server(RetentionMode::Delete)?).reload(&pool).await?.settings;
    assert_eq!((later.retention, later.lasting()), (None, never));

    reauthenticated(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'admin'").execute(&pool).await?;
    let delete = Lasting::from_values(kept([168, 45, 90]))?;
    let removed = save(delete, 1).await;
    assert!(matches!(removed, Err(SaveError::Reauth)), "{removed:?}");
    Ok(())
}

/// Une lecture commencée avant un enregistrement et finie après ne remet pas les anciennes valeurs en service.
#[tokio::test]
async fn ac_p2_t8a_late_reading_never_undoes_a_change() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let mut conn = pool.acquire().await?;
    let old = service_settings::load(&pool, &ServiceSettings::default()).await?;
    let new = Everyday::from_values(DAY)?;
    service_settings::save_everyday(&mut conn, &everyday_cap()?, &live, new, 0).await?;
    live.publish(old);
    assert_eq!(live.get().everyday(), new);
    Ok(())
}

/// La base tient les mêmes bornes que le domaine, et l'application ne peut ni ajouter ni effacer la ligne.
#[tokio::test]
async fn ac_p2_t8a_database_keeps_the_limits() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    for sql in ["INSERT INTO service_settings DEFAULT VALUES", "DELETE FROM service_settings"] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE), "{sql}");
    }
    let write = |day: Option<Vec<i32>>, lasting: Option<Vec<i32>>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE service_settings SET (auto_resolve_hours, reply_cancel_secs, sla_low_first_hours,
                   sla_low_resolution_hours, sla_normal_first_hours, sla_normal_resolution_hours, sla_high_first_hours,
                   sla_high_resolution_hours, sla_urgent_first_hours, sla_urgent_resolution_hours)
                   = (($1::int[])[1], ($1::int[])[2], ($1::int[])[3], ($1::int[])[4], ($1::int[])[5], ($1::int[])[6],
                      ($1::int[])[7], ($1::int[])[8], ($1::int[])[9], ($1::int[])[10]),
                   (auto_close_hours, raw_days, sent_file_days) = (($2::int[])[1], ($2::int[])[2], ($2::int[])[3]),
                   received_file_days = coalesce(($2::int[])[4], 90), bot_list_email_months = coalesce(($2::int[])[5], 24),
                   bot_list_settled_months = coalesce(($2::int[])[6], 36), bot_report_days = coalesce(($2::int[])[7], 366),
                   article_feedback_days = coalesce(($2::int[])[8], 180),
                   mailbox_archive_months = coalesce(($2::int[])[9], 24),
                   anonymise_months = coalesce(($2::int[])[10], 0)",
            )
            .bind(day)
            .bind(lasting)
            .execute(&pool)
            .await
        }
    };
    let write = async |day, lasting| -> R<bool> {
        let state = sqlstate(write(day, lasting).await)?;
        assert!(state.is_none() || state.as_deref() == Some(CHECK_VIOLATION), "{state:?}");
        Ok(state.is_none())
    };
    let ints = |values: &[u32]| values.iter().map(|v| i32::try_from(*v)).collect::<Result<Vec<_>, _>>();
    assert!(write(None, None).await?);
    for (i, field) in Everyday::FIELDS.iter().enumerate() {
        // Les autres valeurs laissent toute la place à celle-ci (première réponse à 1 h, résolution au plus haut).
        let mut values = [24, 0, 1, 8_760, 1, 8_760, 1, 8_760, 1, 8_760];
        for (value, ok) in [(field.min, true), (field.max, true), (field.max + 1, false)] {
            values[i] = value;
            assert_eq!(Everyday::from_values(values).is_ok(), ok, "{} {value}", field.name);
            assert_eq!(write(Some(ints(&values)?), None).await?, ok, "{} {value}", field.name);
        }
        let mut below = ints(&values.map(|v| v.min(8_760)))?;
        below[i] = i32::try_from(field.min)? - 1;
        assert!(!write(Some(below), None).await?, "{} sous son minimum", field.name);
    }
    for i in [2, 4, 6, 8] {
        let mut values = DAY;
        values[i] = values[i + 1] + 1;
        assert!(!write(Some(ints(&values)?), None).await?, "première réponse après la résolution");
    }
    for (i, field) in Lasting::FIELDS.iter().enumerate() {
        for (value, ok) in
            [(0, field.never), (field.min, true), (field.max, true), (field.min - 1, false), (field.max + 1, false)]
        {
            let mut values = kept([0; 3]);
            values[i] = value;
            assert_eq!(write(None, Some(ints(&values)?)).await?, ok, "{} {value}", field.name);
        }
    }
    // Un groupe est entier ou absent.
    assert!(sqlx::query("UPDATE service_settings SET raw_days = NULL").execute(&pool).await.is_err());
    assert!(sqlx::query("UPDATE service_settings SET auto_resolve_hours = 48").execute(&pool).await.is_err());
    Ok(())
}

async fn stored(pool: &PgPool) -> R<(i64, Option<String>, Option<String>, Option<String>)> {
    Ok(sqlx::query_as("SELECT signature_version, signature_fr, signature_ar, signature_en FROM service_settings")
        .fetch_one(pool)
        .await?)
}

/// La signature : sa propre version, une ligne de journal par langue changée, sans son texte.
#[tokio::test]
async fn ac_p2_t32_signatures_saved_stale_and_audited_without_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let new = Signatures::parse(["Support du Waqf", "دعم الوقف", ""]).map_err(|e| format!("{e:?}"))?;
    let saved = service_settings::save_signatures(&mut conn, &everyday_cap()?, &new, 0).await?;
    assert_eq!(saved, Saved::Changed);
    assert_eq!(service_settings::signatures(&mut conn).await?, (new.clone(), 1));
    assert_eq!(stored(&pool).await?, (1, Some("Support du Waqf".into()), Some("دعم الوقف".into()), None));
    assert_eq!(service_settings::save_signatures(&mut conn, &everyday_cap()?, &new, 1).await?, Saved::Unchanged);
    let stale = service_settings::save_signatures(&mut conn, &everyday_cap()?, &Signatures::default(), 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    assert_eq!(entries.len(), 2, "{entries:?}");
    for ((action, details), setting) in entries.iter().zip(["signature_fr", "signature_ar"]) {
        assert_eq!(action, "settings.changed");
        assert_eq!(details, &format!("{{\"setting\": \"{setting}\"}}"));
    }
    // Vidée : la colonne redevient NULL.
    service_settings::save_signatures(&mut conn, &everyday_cap()?, &Signatures::default(), 1).await?;
    assert_eq!(stored(&pool).await?, (2, None, None, None));
    // Les autres groupes ne bougent pas.
    let versions = Live::new(ServiceSettings::default()).reload(&pool).await?.versions;
    assert_eq!(versions, (0, 0));
    Ok(())
}

/// La base tient les mêmes règles que le domaine.
#[tokio::test]
async fn ac_p2_t32_database_refuses_bad_signatures() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let update = async |value: String| {
        sqlx::query("UPDATE service_settings SET signature_fr = $1").bind(value).execute(&pool).await
    };
    for good in ["a\nb\nc\nd".to_owned(), "é".repeat(300), "a b\n<b>".to_owned()] {
        update(good.clone()).await.map_err(|e| format!("{good:?} : {e}"))?;
    }
    for bad in [
        "",
        " a",
        "a ",
        "a\n b",
        "a \nb",
        "a\n",
        "\na",
        "a\n\nb",
        "a\nb\nc\nd\ne",
        "a\tb",
        "a\rb",
        "a\u{85}b",
        "a\u{2028}b",
        "a\u{202E}b",
        "a\u{2066}b",
        "\u{a0}a",
        "a\u{3000}",
    ]
    .map(str::to_owned)
    .into_iter()
    .chain(["é".repeat(301)])
    {
        assert_eq!(sqlstate(update(bad.clone()).await)?.as_deref(), Some(CHECK_VIOLATION), "{bad:?}");
    }
    Ok(())
}

fn association(name: &str) -> R<Organisation> {
    let typed = Typed {
        name: name.into(),
        address: "1 rue des Exemples\n75000 Paris, France".into(),
        contact: "donnees@example.org".into(),
        host: "Hébergeur Exemple, France".into(),
        mail_host: "Courrier Exemple, Suisse".into(),
        backup_days: "35".into(),
        outside_eu: true,
    };
    Ok(Organisation::parse(&typed).map_err(|e| format!("{e:?}"))?.ok_or("association absente")?)
}

/// P2-T34 : l'association s'enregistre et se retire entière, avec sa propre version ; au journal, sans ses textes.
#[tokio::test]
async fn ac_p2_t34_organisation_saved_stale_removed_and_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let (cap, new) = (everyday_cap()?, association("Association Exemple")?);
    let empty = service_settings::organisation(&mut conn).await?;
    assert_eq!((empty.organisation, empty.version, empty.updated), (None, 0, None));
    let saved = service_settings::save_organisation(&mut conn, &cap, (Some(&new), &no_form()), 0, now()?).await?;
    assert_eq!(saved, Saved::Changed);
    let stored = service_settings::organisation(&mut conn).await?;
    assert_eq!((stored.organisation, stored.version), (Some(new.clone()), 1));
    assert_eq!(stored.updated.as_deref(), Some("2027-01-15"));
    let same = service_settings::save_organisation(&mut conn, &cap, (Some(&new), &no_form()), 1, now()?).await?;
    assert_eq!(same, Saved::Unchanged);
    let stale = service_settings::save_organisation(&mut conn, &cap, (None, &no_form()), 0, now()?).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    assert_eq!(
        service_settings::save_organisation(&mut conn, &cap, (None, &no_form()), 1, now()?).await?,
        Saved::Changed
    );
    assert_eq!(service_settings::organisation(&mut conn).await?.organisation, None);
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    let entry = ("settings.changed".to_owned(), "{\"setting\": \"organisation\"}".to_owned());
    assert_eq!(entries, [entry.clone(), entry]);
    Ok(())
}

/// Une durée de conservation changée date aussi la politique, et `privacy` rend les durées en vigueur.
#[tokio::test]
async fn ac_p2_t34_retention_change_dates_the_policy() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    reauthenticated(&pool).await?;
    let mut conn = pool.acquire().await?;
    let before = now()?.checked_sub(std::time::Duration::from_secs(10 * 86_400))?;
    service_settings::save_organisation(&mut conn, &everyday_cap()?, (Some(&association("A")?), &no_form()), 0, before)
        .await?;
    let live = Live::new(ServiceSettings::default());
    let Privacy { organisation: stored, settings, .. } = service_settings::privacy(&mut conn, &live).await?;
    assert_eq!((stored.updated.as_deref(), settings.lasting().values()), (Some("2027-01-05"), kept([0; 3])));
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let reauth = SettingsReauth { session: &session, token: &token };
    let lasting = Lasting::from_values(kept([720, 90, 365]))?;
    service_settings::save_lasting(&mut conn, &lasting_cap()?, reauth, &live, lasting, 0, now()?).await?;
    let Privacy { organisation: stored, settings, .. } = service_settings::privacy(&mut conn, &live).await?;
    assert_eq!((stored.updated.as_deref(), settings.lasting().values()), (Some("2027-01-15"), kept([720, 90, 365])));
    Ok(())
}

/// La base refuse une association incomplète ou hors bornes.
#[tokio::test]
async fn ac_p2_t34_database_refuses_a_partial_organisation() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    service_settings::save_organisation(&mut conn, &everyday_cap()?, (Some(&association("A")?), &no_form()), 0, now()?)
        .await?;
    for bad in [
        "org_name = NULL",
        "org_outside_eu = NULL",
        "org_name = repeat('é', 121)",
        "org_host = E'a\\nb'",
        "org_mail_host = ' a'",
        "org_contact = 'a'",
        "org_backup_days = 0",
        "org_backup_days = 3651",
        "privacy_updated_at = NULL",
    ] {
        let sql = format!("UPDATE service_settings SET {bad}");
        let refused = sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await;
        assert_eq!(sqlstate(refused)?.as_deref(), Some(CHECK_VIOLATION), "{bad}");
    }
    sqlx::query("UPDATE service_settings SET org_name = repeat('é', 120)").execute(&pool).await?;
    Ok(())
}

/// Répartition coupée puis rallumée (P1-T13d) : chaque changement au journal, le même choix n'écrit rien.
#[tokio::test]
async fn ac_p1_t13d_routing_off_gives_nothing_and_is_journaled() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(routing::state(&mut conn).await?, Routing::On, "allumée par défaut");
    for (to, saved) in [
        (Routing::On, Saved::Unchanged),
        (Routing::Off, Saved::Changed),
        (Routing::Off, Saved::Unchanged),
        (Routing::On, Saved::Changed),
    ] {
        assert_eq!(service_settings::save_routing(&mut conn, &everyday_cap()?, to).await?, saved, "{to:?}");
        assert_eq!(routing::state(&mut conn).await?, to);
    }
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'setting', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["routing off", "routing on"]);
    Ok(())
}

/// Un serveur dont le fichier laisse le formulaire fermé.
fn no_form() -> ServerForm {
    let form = FormSettings { state: FormState::Closed(None), sites: Vec::new(), disposable: Vec::new() };
    ServerForm { form, our_policy: true }
}

/// P2-T35a : le nom de l'outil a sa propre version, une ligne de journal sans le nom, et vaut tout de suite ici, puis à la
/// relecture dans un autre processus.
#[tokio::test]
async fn ac_p2_t35_name_saved_stale_and_audited_without_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let (live, other) = (Live::new(ServiceSettings::default()), Live::new(ServiceSettings::default()));
    let name = ToolName::parse("Aide Exemple")?;
    let cap = everyday_cap()?;
    assert_eq!(service_settings::save_tool_name(&mut conn, &cap, &live, name.clone(), 0).await?, Saved::Changed);
    assert_eq!(service_settings::tool_name(&mut *conn).await?, (name.clone(), 1));
    assert_eq!((live.tool(), other.tool()), (name.clone(), ToolName::default()));
    other.reload(&pool).await?;
    assert_eq!(other.tool(), name);
    assert_eq!(service_settings::save_tool_name(&mut conn, &cap, &live, name.clone(), 1).await?, Saved::Unchanged);
    let stale = service_settings::save_tool_name(&mut conn, &cap, &live, ToolName::default(), 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    assert_eq!(live.tool(), name);
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    assert_eq!(entries, [("settings.changed".to_owned(), r#"{"setting": "tool_name"}"#.to_owned())]);
    // Vidé : la colonne redevient NULL, le nom d'origine revient.
    service_settings::save_tool_name(&mut conn, &cap, &live, ToolName::default(), 1).await?;
    let stored: (i64, Option<String>) =
        sqlx::query_as("SELECT tool_version, tool_name::text FROM service_settings").fetch_one(&pool).await?;
    assert_eq!((stored, live.tool()), ((2, None), ToolName::default()));
    Ok(())
}

/// AC-ADMIN-3-2 : la couleur s'enregistre une fois, une page périmée est refusée, le journal dit le changement sans la valeur.
#[tokio::test]
async fn ac_p2_t35_accent_saved_stale_and_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let (live, other) = (Live::new(ServiceSettings::default()), Live::new(ServiceSettings::default()));
    let (cap, plum) = (everyday_cap()?, Some(Accent::parse("#7a1f5c")?));
    assert_eq!(service_settings::accent(&mut *conn).await?, (None, 0));
    assert_eq!(service_settings::save_accent(&mut conn, &cap, &live, plum, 0).await?, Saved::Changed);
    assert_eq!(service_settings::accent(&mut *conn).await?, (plum, 1));
    assert_eq!((live.accent(), other.accent()), (plum, None));
    other.reload(&pool).await?;
    assert_eq!(other.accent(), plum);
    assert_eq!(service_settings::save_accent(&mut conn, &cap, &live, plum, 1).await?, Saved::Unchanged);
    let stale = service_settings::save_accent(&mut conn, &cap, &live, None, 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    assert_eq!(entries, [("settings.changed".to_owned(), r#"{"setting": "accent"}"#.to_owned())]);
    service_settings::save_accent(&mut conn, &cap, &live, None, 1).await?;
    assert_eq!((service_settings::accent(&mut *conn).await?, live.accent()), ((None, 2), None));

    for bad in ["7a1f5c", "#7A1F5C", "#7a1f5c0", "red", ""] {
        let written = sqlx::query("UPDATE service_settings SET accent = $1").bind(bad).execute(&pool).await;
        assert_eq!(sqlstate(written)?.as_deref(), Some(CHECK_VIOLATION), "{bad:?}");
    }
    // Bien écrite mais illisible (règle durcie depuis) : la couleur d'origine, pas une page en panne.
    sqlx::query("UPDATE service_settings SET accent = '#ffd400'").execute(&pool).await?;
    assert_eq!(service_settings::accent(&pool).await?.0, None);
    let (_, seen) = service_settings::accent(&pool).await?;
    assert_eq!(service_settings::save_accent(&mut conn, &cap, &live, None, seen).await?, Saved::Changed);
    let left: Option<String> = sqlx::query_scalar("SELECT accent FROM service_settings").fetch_one(&pool).await?;
    assert_eq!(left, None);
    assert_eq!(service_settings::save_accent(&mut conn, &cap, &live, None, seen + 1).await?, Saved::Unchanged);
    Ok(())
}

/// La base tient les mêmes règles que le domaine.
#[tokio::test]
async fn ac_p2_t35_database_refuses_bad_names() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let update = async |value: String| {
        sqlx::query("UPDATE service_settings SET tool_name = $1").bind(value).execute(&pool).await
    };
    update("é".repeat(40)).await?;
    for bad in ["".to_owned(), " a".to_owned(), "a\nb".to_owned(), "a\tb".to_owned(), "é".repeat(41)] {
        assert_eq!(sqlstate(update(bad.clone()).await)?.as_deref(), Some(CHECK_VIOLATION), "{bad:?}");
    }
    Ok(())
}

/// P2-T36a : l'état lu d'un coup pour la page « Réglages » ; ce qui est désactivé, archivé, coupé ou retiré ne compte pas.
#[tokio::test]
async fn ac_p2_t36_overview_counts_what_is_in_use() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let empty = service_settings::overview(&pool).await?;
    let mut expected =
        Overview { routing: Routing::On, policy: false, signatures: 0, people: 0, rules: 0, tags: 0, catalogue: 0 };
    // Les entrées livrées par une migration, s'il y en a, comptent dès le départ.
    (expected.tags, expected.catalogue) = (empty.tags, empty.catalogue);
    assert_eq!(empty, expected);
    for write in [
        "INSERT INTO agents (email, display_name, role, disabled_at) VALUES
         ('a@example.org', 'A', 'owner', NULL), ('b@example.org', 'B', 'agent', NULL), ('c@example.org', 'C', 'agent', now())",
        "INSERT INTO tags (slug, label, color, archived_at) VALUES
         ('t-un', '{\"fr\":\"U\",\"ar\":\"U\",\"en\":\"U\"}', '#2e7d32', NULL),
         ('t-deux', '{\"fr\":\"U\",\"ar\":\"U\",\"en\":\"U\"}', '#2e7d32', now())",
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired) VALUES
         ('product', 'p-un', 'U', 'U', 'U', 1, false), ('product', 'p-deux', 'U', 'U', 'U', 2, true)",
        "INSERT INTO routing_rules (name, position, enabled) VALUES ('R1', 1, true), ('R2', 2, true), ('R3', 3, false)",
        "UPDATE service_settings SET routing_on = false, signature_fr = 'S', signature_en = 'S'",
    ] {
        sqlx::query(write).execute(&pool).await.map_err(|error| format!("{write} : {error}"))?;
    }
    let expected = Overview {
        routing: Routing::Off,
        signatures: 2,
        people: 2,
        rules: 2,
        tags: expected.tags + 1,
        catalogue: expected.catalogue + 1,
        ..expected
    };
    assert_eq!(service_settings::overview(&pool).await?, expected);
    Ok(())
}

/// P2-T37a : la base refuse un formulaire ouvert sans boîte ou jamais enregistré, un état inconnu, et ce qui ne peut pas être
/// un site ou un domaine (la liste des sites va dans un en-tête de sécurité).
#[tokio::test]
async fn ac_p2_t37_database_refuses_bad_switches() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let update = async |set: &str| {
        let query = format!("UPDATE service_settings SET {set}");
        sqlx::query(sqlx::AssertSqlSafe(query)).execute(&pool).await
    };
    for good in [
        "help_version = 1, help_center = 'preview'",
        "form_version = 1, form_sites = ARRAY['https://a.example.org', 'http://localhost:8095']",
        "form_disposable = ARRAY['a.example.org', 'b.example.org']",
        "form_sites = '{}', form_disposable = '{}'",
    ] {
        update(good).await.map_err(|error| format!("{good} : {error}"))?;
    }
    for bad in [
        "help_center = 'ouvert'",
        "help_center = NULL",
        "form_on = true",
        "form_sites = ARRAY['https://a.example.org; script-src *']",
        "form_sites = ARRAY['https://*.example.org']",
        "form_sites = ARRAY['a.example.org']",
        "form_sites = ARRAY['https://a.example.org https://b.example.org']",
        "form_sites = ARRAY[NULL]",
        "form_sites = array_fill('https://a.example.org'::text, ARRAY[21])",
        "form_disposable = ARRAY['a b']",
        "form_disposable = ARRAY['']",
        "form_disposable = array_fill('a.example'::text, ARRAY[10001])",
    ] {
        assert_eq!(sqlstate(update(bad).await)?.as_deref(), Some(CHECK_VIOLATION), "{bad}");
    }
    Ok(())
}

/// P2-T37a : le formulaire ouvert et la politique à laquelle il mène ne vont pas l'un sans l'autre, que l'état vienne du
/// fichier ou de la base ; une politique publiée ailleurs lève les deux refus.
#[tokio::test]
async fn ac_p2_t37_open_form_and_policy_go_together() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, plus_addressing,
                                enabled, send_mode)
         VALUES ('aide@example.org', 'r.example.org', 'i.example.org', 993, 's.example.org', 587, 'mailbox-a', true, true, 'live')",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let (cap, owner, live) = (everyday_cap()?, lasting_cap()?, Live::new(ServiceSettings::default()));
    let form = |open: bool| -> R<FormSettings> {
        let mailbox = EmailAddress::parse("aide@example.org")?;
        let state = if open { FormState::Open(mailbox) } else { FormState::Closed(Some(mailbox)) };
        Ok(FormSettings { state, ..no_form().form })
    };
    let elsewhere = ServerForm { our_policy: false, ..no_form() };
    let file_open = ServerForm { form: form(true)?, our_policy: true };
    let (caps, policy) = ((&cap, Some(&owner)), association("A")?);

    let refused = service_settings::save_contact_form(&mut conn, caps, &live, (&no_form(), form(true)?), 0).await;
    assert!(matches!(refused, Err(SaveError::Policy)), "{refused:?}");
    service_settings::save_organisation(&mut conn, &cap, (Some(&policy), &file_open), 0, now()?).await?;
    let refused = service_settings::save_organisation(&mut conn, &cap, (None, &file_open), 1, now()?).await;
    assert!(matches!(refused, Err(SaveError::Policy)), "ouvert par le fichier : {refused:?}");
    service_settings::save_contact_form(&mut conn, caps, &live, (&no_form(), form(true)?), 0).await?;
    let refused = service_settings::save_organisation(&mut conn, &cap, (None, &no_form()), 1, now()?).await;
    assert!(matches!(refused, Err(SaveError::Policy)), "ouvert à l'écran : {refused:?}");

    let gone = service_settings::save_organisation(&mut conn, &cap, (None, &elsewhere), 1, now()?).await?;
    assert_eq!(gone, Saved::Changed);
    service_settings::save_contact_form(&mut conn, caps, &live, (&elsewhere, form(false)?), 1).await?;
    let open = service_settings::save_contact_form(&mut conn, caps, &live, (&elsewhere, form(true)?), 2).await?;
    assert_eq!(open, Saved::Changed);
    Ok(())
}

/// P2-T37b : la base refuse un état d'envoi inconnu, ou décidé sans dire pour quelle installation.
#[tokio::test]
async fn ac_p2_t37_database_refuses_bad_sending() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let update = async |set: &str| {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE service_settings SET {set}"))).execute(&pool).await
    };
    for bad in [
        "mail_canary = true",
        "mail_version = 1",
        "mail_version = 1, mail_sending = 'replies'",
        "mail_version = 1, mail_origin = 'https://a.example.org'",
        "mail_version = 1, mail_sending = 'on', mail_origin = 'https://a.example.org'",
        "mail_version = 1, mail_sending = 'off', mail_origin = ''",
    ] {
        assert_eq!(sqlstate(update(bad).await)?.as_deref(), Some(CHECK_VIOLATION), "{bad}");
    }
    update(
        "mail_version = 1, mail_sending = 'replies_acks', mail_canary = true, mail_origin = 'https://a.example.org'",
    )
    .await?;
    Ok(())
}

/// P2-T37b : base muette au démarrage, rien ne part avant la première lecture, même si le fichier envoie ; et un processus qui
/// ne sait rien du serveur n'envoie rien.
#[tokio::test]
async fn ac_p2_t37_nothing_leaves_before_the_first_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let start = Outgoing { sending: Sending::RepliesAndAcks, canary: true };
    let ground = Ground { start, lock: None, origin: "https://a.example.org".to_owned() };
    let live = Live::new(ServiceSettings::default()).with_ground(ground);
    assert_eq!(live.outgoing(), start);
    live.hold();
    assert_eq!(live.outgoing(), Outgoing::default());
    // Enregistrer « Site public » ne lit pas l'envoi : il attend toujours.
    let mut conn = pool.acquire().await?;
    owner(&pool).await?;
    let cap = everyday_cap()?;
    let modes = (HelpCenter::Off, HelpCenter::Preview);
    service_settings::save_help_center(&mut conn, (&cap, None), &live, modes, 0).await?;
    assert_eq!(live.outgoing(), Outgoing::default());
    assert!(live.is_held() && !live.serves_team());
    live.reload(&pool).await?;
    assert_eq!(live.outgoing(), start);
    assert_eq!(Live::new(ServiceSettings::default()).outgoing(), Outgoing::default());
    Ok(())
}

/// P6-T5b2b : une base neuve garde l'IA éteinte, avec les valeurs conseillées ; les bornes de la base sont celles du domaine.
#[tokio::test]
async fn ac_p6_t5_drafts_off_until_someone_turns_them_on() -> R {
    use domain::service_settings::AiDrafts;
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(service_settings::ai_drafts(&mut conn).await?, (AiDrafts::default(), 0));
    for (calls, days, admitted) in [
        (2, 0, true),
        (2_000, 3_650, true),
        (2, 30, true),
        (1, 30, false),
        (2_001, 30, false),
        (2, 29, false),
        (2, 3_651, false),
    ] {
        let written = sqlx::query("UPDATE service_settings SET ai_on = true, ai_calls_a_day = $1, ai_fresh_days = $2")
            .bind(calls)
            .bind(days)
            .execute(&mut *conn)
            .await;
        let values = [u32::try_from(calls)?, u32::try_from(days)?];
        assert_eq!((written.is_ok(), AiDrafts::new(true, values).is_ok()), (admitted, admitted), "{values:?}");
        if admitted {
            assert_eq!(service_settings::ai_drafts(&mut conn).await?.0, AiDrafts::new(true, values)?);
        }
    }
    Ok(())
}

/// P2-T40a : la base tient les bornes du domaine ; un changement est servi tout de suite, versionné et journalisé ; une page
/// périmée est refusée ; les autres groupes n'y touchent pas.
#[tokio::test]
async fn ac_p2_t40_reminders_saved_stale_and_audited() -> R {
    use domain::service_settings::Reminders;
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let mut conn = pool.acquire().await?;
    let read = live.reload(&pool).await?;
    assert_eq!((read.settings.reminders, read.reminders_version), (Reminders::default(), 0));
    let cap = everyday_cap()?;
    let same = Reminders::default();
    assert_eq!(service_settings::save_reminders(&mut conn, &cap, &live, same, 0).await?, Saved::Unchanged);
    let new = Reminders::from_values([10, 0, 90, 14, 72])?;
    let stale = service_settings::save_reminders(&mut conn, &cap, &live, new, 1).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    assert_eq!(service_settings::save_reminders(&mut conn, &cap, &live, new, 0).await?, Saved::Changed);
    live.publish(read);
    assert_eq!(live.get().reminders, new, "servi tout de suite, et une lecture finie après ne l'annule pas");
    let line = |name: &str, from, to| (name.to_owned(), from, to, OWNER.to_owned());
    let lines = [
        line("sla_soon_hours", 4, 10),
        line("article_review_days", 182, 0),
        line("answer_review_days", 182, 90),
        line("notice_keep_hours", 0, 72),
    ];
    assert_eq!(logged(&pool).await?, lines);
    // Le quotidien s'enregistre sans toucher aux rappels.
    let day = Everyday::from_values(DAY)?;
    assert_eq!(service_settings::save_everyday(&mut conn, &cap, &live, day, 0).await?, Saved::Changed);
    assert_eq!((live.get().everyday(), live.get().reminders), (day, new));
    let read = Live::new(ServiceSettings::default()).reload(&pool).await?;
    assert_eq!((read.settings.reminders, read.versions, read.reminders_version), (new, (1, 0), 1));

    let columns =
        ["sla_soon_hours", "article_review_days", "answer_review_days", "translation_late_days", "notice_keep_hours"];
    for ((i, field), column) in Reminders::FIELDS.iter().enumerate().zip(columns) {
        assert_eq!(field.name, column);
        for value in [0, 1, field.min - 1, field.min, field.max, field.max + 1] {
            let mut values = same.values();
            values[i] = value;
            let mut sql = sqlx::QueryBuilder::new("UPDATE service_settings SET ");
            sql.push(column).push(" = ").push_bind(i32::try_from(value)?);
            let kept = sql.build().execute(&pool).await.is_ok();
            assert_eq!(kept, Reminders::from_values(values).is_ok(), "{column} {value}");
        }
    }
    Ok(())
}

/// P2-T40a : comme les rappels, pour les durées de pause.
#[tokio::test]
async fn ac_p2_t40_pauses_saved_stale_and_audited() -> R {
    use domain::pause::Pauses;
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let mut conn = pool.acquire().await?;
    let read = live.reload(&pool).await?;
    let same = Pauses::default();
    assert_eq!((read.settings.pauses, read.pauses_version), (same, 0));
    let cap = everyday_cap()?;
    assert_eq!(service_settings::save_pauses(&mut conn, &cap, &live, same, 0).await?, Saved::Unchanged);
    let new = Pauses::from_values([48, 2, 0, 72, 336])?;
    let stale = service_settings::save_pauses(&mut conn, &cap, &live, new, 1).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    assert_eq!(service_settings::save_pauses(&mut conn, &cap, &live, new, 0).await?, Saved::Changed);
    live.publish(read);
    assert_eq!(live.get().pauses, new, "servi tout de suite, et une lecture finie après ne l'annule pas");
    let line = |name: &str, from, to| (name.to_owned(), from, to, OWNER.to_owned());
    let lines = [
        line("pause_usual_hours", 24, 48),
        line("pause_2_hours", 1, 2),
        line("pause_3_hours", 4, 0),
        line("pause_5_hours", 168, 336),
    ];
    assert_eq!(logged(&pool).await?, lines);
    let read = Live::new(ServiceSettings::default()).reload(&pool).await?;
    assert_eq!((read.settings.pauses, read.versions, read.reminders_version, read.pauses_version), (new, (0, 0), 0, 1));

    let columns = ["pause_usual_hours", "pause_2_hours", "pause_3_hours", "pause_4_hours", "pause_5_hours"];
    for ((i, field), column) in Pauses::FIELDS.iter().enumerate().zip(columns) {
        assert_eq!(field.name, column);
        for value in [0, 1, field.max, field.max + 1] {
            let mut values = same.values();
            values[i] = value;
            let mut sql = sqlx::QueryBuilder::new("UPDATE service_settings SET ");
            sql.push(column).push(" = ").push_bind(i32::try_from(value)?);
            let kept = sql.build().execute(&pool).await.is_ok();
            assert_eq!(kept, Pauses::from_values(values).is_ok(), "{column} {value}");
        }
    }
    Ok(())
}

/// P6-T5b2d : les réglages de l'IA s'enregistrent avec la clé d'un propriétaire, une ligne au journal par réglage changé ;
/// l'allumer ou l'éteindre date la politique de confidentialité, changer une limite non.
#[tokio::test]
async fn ac_p6_t5_ai_settings_audited_and_policy_dated() -> R {
    use domain::service_settings::AiDrafts;
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let reauth = SettingsReauth { session: &session, token: &token };
    let (cap, at) = (lasting_cap()?, now()?);
    let save = async |on, values, seen| {
        reauthenticated(&pool).await.map_err(|_| SaveError::Locked)?;
        let new = AiDrafts::new(on, values).map_err(|_| SaveError::Locked)?;
        service_settings::save_ai_drafts(&mut *pool.acquire().await?, &cap, reauth, new, seen, at).await
    };
    let dated = async || -> R<bool> {
        let sql = "WITH old AS (SELECT privacy_updated_at FROM service_settings), new AS (UPDATE service_settings SET privacy_updated_at = NULL)
                   SELECT privacy_updated_at = to_timestamp($1::bigint / 1000000) FROM old";
        Ok(sqlx::query_scalar::<_, Option<bool>>(sql)
            .bind(at.as_unix_micros())
            .fetch_one(&pool)
            .await?
            .unwrap_or(false))
    };
    assert_eq!(save(false, [100, 365], 0).await?, Saved::Unchanged);
    assert_eq!(save(true, [40, 365], 0).await?, Saved::Changed);
    assert!(dated().await?, "allumée");
    assert_eq!(save(true, [40, 0], 1).await?, Saved::Changed);
    assert!(!dated().await?, "la politique ne parle pas des limites");
    assert!(matches!(save(true, [50, 0], 1).await, Err(SaveError::Stale)));
    assert_eq!(save(false, [40, 0], 2).await?, Saved::Changed);
    assert!(dated().await?, "éteinte");
    let read = service_settings::ai_drafts(&mut *pool.acquire().await?).await?;
    assert_eq!(read, (AiDrafts::new(false, [40, 0])?, 3));
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["ai_drafts|off|on", "ai_calls_a_day|100|40", "ai_fresh_days|365|0", "ai_drafts|on|off"]);
    let new = AiDrafts::new(true, [40, 0])?;
    reauthenticated(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'admin'").execute(&pool).await?;
    let removed = service_settings::save_ai_drafts(&mut *pool.acquire().await?, &cap, reauth, new, 3, at).await;
    assert!(matches!(removed, Err(SaveError::Reauth)), "propriétaire retiré entre-temps : {removed:?}");
    Ok(())
}

/// P6-T12a : le modèle d'une fonction s'enregistre avec les autres réglages de l'IA, une ligne au journal par fonction changée ;
/// la base refuse une ligne mal formée, et une ligne qu'elle garde sans que le code la comprenne éteint sa fonction.
#[tokio::test]
async fn ac_p6_t12_uses_saved_and_audited() -> R {
    use domain::ai_use::{AiUse, AiUses, UseModel};
    use domain::service_settings::AiDrafts;
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let reauth = SettingsReauth { session: &session, token: &token };
    let (cap, at) = (lasting_cap()?, now()?);
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let uses = AiUses::default().with(AiUse::Summary, UseModel::Off).with(AiUse::Drafts, UseModel::Off);
    let drafts = |model| uses.with(AiUse::Drafts, model);
    for (seen, uses, emails) in [(0, uses, 0), (1, drafts(UseModel::Server), 0), (2, drafts(UseModel::Service), 1)] {
        reauthenticated(&pool).await?;
        let new = AiDrafts::default().with_uses(uses);
        assert_eq!(service_settings::save_ai_drafts(&mut conn, &cap, reauth, new, seen, at).await?, Saved::Changed);
        assert_eq!(service_settings::ai_drafts(&mut conn).await?, (new, seen + 1));
        // Les responsables ne sont prévenus que si un service extérieur se met à écrire.
        let told = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'ai_service_changed'";
        assert_eq!(sqlx::query_scalar::<_, i64>(told).fetch_one(&pool).await?, emails, "{seen}");
    }
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        journal,
        [
            "ai_use_drafts|server|off",
            "ai_use_summary|server|off",
            "ai_use_drafts|off|server",
            "ai_use_drafts|server|service"
        ]
    );
    let set = async |line: &str| {
        sqlx::query("UPDATE service_settings SET ai_uses = ARRAY[$1]").bind(line).execute(&pool).await
    };
    for bad in ["", "drafts", "drafts:off,", "Drafts:off", "drafts:off\n"] {
        assert!(set(bad).await.is_err(), "{bad}");
    }
    set("drafts:elsewhere").await?;
    let (read, _) = service_settings::ai_drafts(&mut conn).await?;
    assert_eq!(read.uses().get(AiUse::Drafts), UseModel::Off, "jamais lu comme allumé");
    Ok(())
}

/// AC-ADMIN-1-7 : le fuseau a sa propre version et une ligne de journal ; un nom que la base ne connaît pas est refusé.
#[tokio::test]
async fn ac_p2_t40_zone_saved_stale_and_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let cap = everyday_cap()?;
    let live = Live::new(ServiceSettings::default());
    let (paris, nowhere) = (TimeZone::parse("Europe/Paris")?, TimeZone::parse("Mars/Olympus")?);
    assert_eq!(service_settings::time_zone(&mut *conn).await?, (TimeZone::default(), 0));
    let unknown = service_settings::save_time_zone(&mut conn, &cap, &live, &nowhere, 0).await;
    assert!(matches!(unknown, Err(SaveError::Zone)), "{unknown:?}");
    assert_eq!(service_settings::save_time_zone(&mut conn, &cap, &live, &paris, 0).await?, Saved::Changed);
    assert_eq!(service_settings::save_time_zone(&mut conn, &cap, &live, &paris, 1).await?, Saved::Unchanged);
    let stale = service_settings::save_time_zone(&mut conn, &cap, &live, &TimeZone::default(), 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    assert_eq!(service_settings::time_zone(&mut *conn).await?, (paris, 1));
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    assert_eq!(entries, [("settings.changed".to_owned(), r#"{"setting": "time_zone"}"#.to_owned())]);
    let bad = sqlx::query("UPDATE service_settings SET time_zone = 'a b'").execute(&pool).await;
    assert!(bad.is_err(), "la base tient la même forme que le domaine");
    Ok(())
}

/// P2-T40c : une durée raccourcie arrête tout de suite les connexions déjà ouvertes, comptée depuis la vraie connexion même après
/// une ré-authentification ; rallongée ensuite, elle n'en rouvre aucune ; une session de secours garde ses 15 minutes.
#[tokio::test]
async fn ac_p2_t40_session_rule_applies_at_once_and_never_reopens() -> R {
    use domain::service_settings::SessionRule;
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    reauthenticated(&pool).await?;
    sqlx::query("UPDATE sessions SET expires_at = created_at + interval '7 days'").execute(&pool).await?;
    // Nom, heures depuis l'ouverture de la ligne, minutes depuis la dernière activité, heures avant l'échéance.
    for (name, opened, seen, left, kind) in [
        ("vive", 2, 5, 166, "full"),
        ("inactive", 5, 180, 163, "full"),
        ("ancienne", 72, 5, 96, "full"),
        ("ancienne, signée depuis", 1, 5, 96, "full"),
        ("bornes", 48, 119, 120, "full"),
        ("secours", 0, 0, 0, "recovery"),
    ] {
        sqlx::query(
            "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
             SELECT sha256($1::text::bytea), $2::uuid, n - $3 * interval '1 hour', n - $4 * interval '1 minute',
                    n + CASE WHEN $6 = 'full' THEN $5 * interval '1 hour' ELSE interval '10 minutes' END, $6
             FROM (SELECT 'epoch'::timestamptz + $7 * interval '1 microsecond' AS n)",
        )
        .bind(name)
        .bind(OWNER)
        .bind(opened)
        .bind(seen)
        .bind(left)
        .bind(kind)
        .bind(now()?.as_unix_micros())
        .execute(&pool)
        .await?;
    }
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let (cap, at) = (lasting_cap()?, now()?);
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let usable = async || -> R<Vec<String>> {
        let names = ["vive", "inactive", "ancienne", "ancienne, signée depuis", "bornes", "secours"];
        let sql = "SELECT n FROM unnest($1::text[]) WITH ORDINALITY AS u(n, i) JOIN sessions s ON s.id_hash = sha256(n::bytea)
                   WHERE session_usable(s, 'epoch'::timestamptz + $2 * interval '1 microsecond') ORDER BY i";
        Ok(sqlx::query_scalar(sql).bind(names.map(str::to_owned)).bind(at.as_unix_micros()).fetch_all(&pool).await?)
    };
    let rule = |idle, days| SessionRule::from_values([idle, days]);
    assert_eq!(service_settings::session_rule(&mut conn).await?, (SessionRule::default(), 0));
    assert_eq!(usable().await?.len(), 6);
    assert_eq!(service_settings::sessions_ended(&mut conn, rule(12, 7)?, at).await?, 0);
    assert_eq!(service_settings::sessions_ended(&mut conn, rule(2, 7)?, at).await?, 1, "inactive");
    assert_eq!(service_settings::sessions_ended(&mut conn, rule(2, 2)?, at).await?, 4, "à la limite : refusée");
    let mut save = async |new, seen| {
        reauthenticated(&pool).await.map_err(|_| SaveError::Locked)?;
        let reauth = SettingsReauth { session: &session, token: &token };
        let saved = service_settings::save_session_rule(&mut conn, &cap, reauth, new, seen, at).await;
        // Un refus rend ses verrous au prochain usage de la connexion.
        sqlx::query("SELECT 1").execute(&mut *conn).await?;
        saved
    };
    assert_eq!(save(rule(12, 7)?, 0).await?, Saved::Unchanged);
    assert!(matches!(save(rule(2, 3)?, 4).await, Err(SaveError::Stale)));
    assert_eq!(save(rule(2, 3)?, 0).await?, Saved::Changed);
    assert_eq!(usable().await?, ["vive", "bornes", "secours"], "trois jours depuis la connexion");
    assert_eq!(save(rule(12, 7)?, 1).await?, Saved::Changed);
    assert_eq!(usable().await?, ["vive", "bornes", "secours"], "aucune ne revient");
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        journal,
        ["signed_in_idle_hours|12|2", "signed_in_max_days|7|3", "signed_in_idle_hours|2|12", "signed_in_max_days|3|7"]
    );
    sqlx::query("UPDATE agents SET role = 'admin'").execute(&pool).await?;
    let removed = save(rule(1, 1)?, 2).await;
    assert!(matches!(removed, Err(SaveError::Reauth)), "propriétaire retiré entre-temps : {removed:?}");
    for (values, admitted) in
        [("1, 1", true), ("12, 7", true), ("0, 7", false), ("13, 7", false), ("12, 0", false), ("12, 8", false)]
    {
        let sql = format!("UPDATE service_settings SET (signed_in_idle_hours, signed_in_max_days) = ({values})");
        assert_eq!(sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await.is_ok(), admitted, "{values}");
    }
    Ok(())
}

/// P2-T41 : les langues ont leur version, leur ligne de journal, et sont en service dès l'enregistrement ; la base refuse une
/// liste vide, une langue inconnue et une langue par défaut absente de la liste.
#[tokio::test]
async fn ac_p2_t41_languages_kept_by_the_database() -> R {
    use domain::languages::Languages;
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let cap = everyday_cap()?;
    let live = Live::new(ServiceSettings::default());
    assert_eq!(service_settings::languages(&mut *conn).await?, (Languages::default(), 0));
    let (two, one) = (Languages::new(&["ar", "en"], "ar")?, Languages::new(&["en"], "en")?);
    let saved = service_settings::save_languages(&mut conn, &cap, &live, two.clone(), 0).await?;
    assert_eq!((saved, &*live.languages()), (Saved::Changed, &two));
    let again = service_settings::save_languages(&mut conn, &cap, &live, two.clone(), 1).await?;
    assert_eq!(again, Saved::Unchanged);
    let stale = service_settings::save_languages(&mut conn, &cap, &live, one.clone(), 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    assert_eq!(service_settings::languages(&mut *conn).await?, (two.clone(), 1));
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    assert_eq!(entries, [("settings.changed".to_owned(), r#"{"setting": "languages"}"#.to_owned())]);

    // Un autre processus : relu à son passage suivant.
    let other = Live::new(ServiceSettings::default());
    other.reload(&pool).await?;
    assert_eq!(&*other.languages(), &two);
    let saved = service_settings::save_languages(&mut conn, &cap, &live, one.clone(), 1).await?;
    assert_eq!((saved, &*live.languages()), (Saved::Changed, &one));
    for bad in ["languages = '{}'", "languages = '{en,de}'", "default_language = 'fr'", "default_language = 'de'"] {
        let refused =
            sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE service_settings SET {bad}"))).execute(&pool).await;
        assert!(refused.is_err(), "{bad}");
    }
    // Une version d'avant, qui ne connaît pas une langue ajoutée depuis, ne s'arrête pas : elle propose toutes les siennes.
    sqlx::raw_sql(
        "ALTER TABLE service_settings DROP CONSTRAINT service_settings_languages_check;
         UPDATE service_settings SET languages = '{en,de}'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(service_settings::languages(&pool).await?, (Languages::default(), 2));
    Ok(())
}

/// Horaires écrits pour ce test : le même créneau du lundi au vendredi.
fn week(day: &str) -> R<TeamHours> {
    let days = std::array::from_fn(|rank| if rank < 5 { day.to_owned() } else { String::new() });
    Ok(TeamHours::from_texts(&days).map_err(|rank| format!("jour {rank}"))?)
}

/// AC-ADMIN-1-14 : vides au départ ; leur propre version, une ligne de journal sans les heures, en service tout de suite, avec le
/// fuseau ; une lecture ancienne ne remplace rien.
#[tokio::test]
async fn ac_p2_t32_hours_saved_stale_audited_and_live() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let (cap, live, other) =
        (everyday_cap()?, Live::new(ServiceSettings::default()), Live::new(ServiceSettings::default()));
    let (day, late, zone) = (week("09:00-18:00")?, week("10:00-19:00")?, TimeZone::default());
    assert_eq!(team_hours(&mut *conn).await?, ((TeamHours::default(), zone.clone()), [0, 0]));
    assert_eq!(live.hours_said("fr"), None);
    assert_eq!(save_team_hours(&mut conn, &cap, &live, day, 0).await?, Saved::Changed);
    let said = "Our team replies Monday to Friday, 09:00 to 18:00 (time zone: UTC).";
    assert_eq!(live.hours_said("en").as_deref(), Some(said));
    assert_eq!(save_team_hours(&mut conn, &cap, &live, day, 1).await?, Saved::Unchanged);
    for seen in [0, 2, -1] {
        let stale = save_team_hours(&mut conn, &cap, &live, late, seen).await;
        assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
        sqlx::query("SELECT 1").execute(&mut *conn).await?;
    }
    assert_eq!(live.hours_said("en").as_deref(), Some(said));
    // Un nouveau fuseau change la phrase sans toucher aux heures.
    let paris = TimeZone::parse("Europe/Paris")?;
    assert_eq!(service_settings::save_time_zone(&mut conn, &cap, &live, &paris, 0).await?, Saved::Changed);
    assert_eq!(team_hours(&mut *conn).await?, ((day, paris), [1, 1]));
    let moved = "Our team replies Monday to Friday, 09:00 to 18:00 (time zone: Europe/Paris).";
    assert_eq!(live.hours_said("en").as_deref(), Some(moved));
    // Une autre copie du service les lit à son passage, retour au vide compris.
    other.reload(&pool).await?;
    assert_eq!(other.hours_said("en").as_deref(), Some(moved));
    assert_eq!(save_team_hours(&mut conn, &cap, &other, TeamHours::default(), 1).await?, Saved::Changed);
    assert_eq!(other.hours_said("en"), None);
    // `live` porte encore la version d'avant : sa relecture la remplace.
    assert_eq!(live.hours_said("en").as_deref(), Some(moved));
    live.reload(&pool).await?;
    assert_eq!(live.hours_said("en"), None);
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    let line = |name: &str| ("settings.changed".to_owned(), format!(r#"{{"setting": "{name}"}}"#));
    assert_eq!(entries, [line("team_hours"), line("time_zone"), line("team_hours")]);
    // Une base revenue en arrière (lecture commencée avant l'enregistrement) ne remet pas l'ancien.
    sqlx::query("UPDATE service_settings SET hours_version = 1, team_hours[1] = '01:00-02:00'").execute(&pool).await?;
    live.reload(&pool).await?;
    assert_eq!(live.hours_said("en"), None);
    Ok(())
}

/// La base tient les règles du domaine : sept jours, une plage par jour, la fin après le début.
#[tokio::test]
async fn ac_p2_t32_database_refuses_bad_hours() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    for bad in [
        "'{}'",
        "'{\"\",\"\",\"\",\"\",\"\",\"\"}'",
        "'{\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\"}'",
        "'{\"\",\"\",\"\",\"\",\"\",\"\",NULL}'",
        "NULL",
        "'[0:6]={\"\",\"\",\"\",\"\",\"\",\"\",\"\"}'",
    ] {
        let sql = format!("UPDATE service_settings SET team_hours = {bad}");
        assert!(sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.is_err(), "{bad}");
    }
    for rank in 1..=7 {
        for (day, kept) in [
            ("09:00-18:00", true),
            ("18:00-09:00", false),
            ("09:00-09:00", false),
            ("9:00-18:00", false),
            ("09:00-24:00", false),
            ("09:00", false),
            ("09:00-10:00,", false),
            (" ", false),
        ] {
            let sql = format!("UPDATE service_settings SET team_hours[{rank}] = $1");
            let done = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(day).execute(&pool).await;
            assert_eq!(done.is_ok(), kept, "jour {rank}, {day}");
        }
    }
    Ok(())
}
