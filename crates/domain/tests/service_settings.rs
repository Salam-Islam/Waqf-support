//! P2-T8a (F-ADMIN-1, SPEC §0 D17 et D20) : réglages changés depuis l'application. Mêmes bornes que la configuration du
//! serveur ; un groupe jamais enregistré garde ses valeurs.

use domain::authz::{AccountState, Principal, can_change_sensitive_settings, can_change_settings};
use domain::conversation::Priority;
use domain::limits;
use domain::pause::Pauses;
use domain::reply::CancelWindow;
use domain::retention::{RetentionMode, RetentionPolicy};
use domain::rights::Extras;
use domain::role_rights::RoleRights;
use domain::service_settings::{
    Everyday, Field, ImageRoom, Kept, Lasting, Reminders, ServiceSettings, SessionRule, SettingError,
};
use domain::sla::{AutoClose, AutoDelays, SlaPolicy, SlaTargets};
use domain::{AgentId, Role, Timestamp};

type R = Result<(), Box<dyn std::error::Error>>;

const EVERYDAY: [u32; 10] = [48, 5, 20, 80, 10, 40, 5, 30, 2, 8];

#[test]
fn ac_p2_t8a_settings_keep_the_server_limits() {
    let field = |fields: &'static [Field], name: &str| {
        let f = fields.iter().find(|f| f.name == name).unwrap();
        (f.min, f.max, f.never)
    };
    let window = u32::try_from(limits::REPLY_CANCEL_WINDOW_MAX_SECS).unwrap();
    assert_eq!(
        field(&Everyday::FIELDS, "auto_resolve_hours"),
        (limits::AUTO_RESOLVE_MIN_HOURS, limits::AUTO_DELAY_MAX_HOURS, false)
    );
    assert_eq!(field(&Everyday::FIELDS, "reply_cancel_secs"), (0, window, false));
    for f in &Everyday::FIELDS[2..] {
        assert_eq!((f.min, f.max, f.never), (1, limits::SLA_TARGET_MAX_HOURS, false), "{}", f.name);
    }
    let max = limits::RETENTION_MAX_DAYS;
    assert_eq!(
        field(&Lasting::FIELDS, "auto_close_hours"),
        (limits::AUTO_CLOSE_MIN_HOURS, limits::AUTO_DELAY_MAX_HOURS, true)
    );
    assert_eq!(field(&Lasting::FIELDS, "raw_days"), (limits::RAW_RETENTION_MIN_DAYS, max, true));
    assert_eq!(field(&Lasting::FIELDS, "sent_file_days"), (limits::SENT_FILE_RETENTION_MIN_DAYS, max, true));
}

/// Clôture, brut et fichiers envoyés ; les autres durées, celles sans réglage.
fn lasting(first: [u32; 3]) -> [u32; 10] {
    let mut values = Lasting::FIELDS.map(|field| field.proposed);
    values[..3].copy_from_slice(&first);
    values
}

/// Chaque champ est refusé juste en dehors de ses bornes, et nommé ; accepté sur ses bornes.
#[test]
fn ac_p2_t8a_out_of_range_setting_is_named() {
    assert_eq!(Everyday::from_values(EVERYDAY).unwrap().values(), EVERYDAY);
    for (i, field) in Everyday::FIELDS.iter().enumerate() {
        let with = |value: u32| {
            let mut values = EVERYDAY;
            values[i] = value;
            Everyday::from_values(values)
        };
        if let Some(below) = field.min.checked_sub(1) {
            assert_eq!(with(below), Err(SettingError::OutOfRange(field.name)));
        }
        assert_eq!(with(field.max + 1), Err(SettingError::OutOfRange(field.name)));
    }
    let lasting = lasting([168, 45, 90]);
    assert_eq!(Lasting::from_values(lasting).unwrap().values(), lasting);
    let never = Lasting::FIELDS.map(|f| if f.never { 0 } else { f.proposed });
    assert_eq!(Lasting::from_values(never).unwrap().values(), never, "0 : jamais");
    for (i, field) in Lasting::FIELDS.iter().enumerate() {
        for bad in [u32::from(field.never), field.min - 1, field.max + 1] {
            let mut values = lasting;
            values[i] = bad;
            assert_eq!(Lasting::from_values(values), Err(SettingError::OutOfRange(field.name)));
        }
        let mut values = lasting;
        values[i] = field.max;
        assert!(Lasting::from_values(values).is_ok());
    }
}

/// La première réponse ne vient pas après la résolution, pour chaque priorité ; égale, c'est permis.
#[test]
fn ac_p2_t8a_first_response_never_after_resolution() {
    for (i, name) in [
        (2, "sla_low_first_hours"),
        (4, "sla_normal_first_hours"),
        (6, "sla_high_first_hours"),
        (8, "sla_urgent_first_hours"),
    ] {
        let mut values = EVERYDAY;
        values[i] = values[i + 1];
        assert!(Everyday::from_values(values).is_ok());
        values[i] += 1;
        assert_eq!(Everyday::from_values(values), Err(SettingError::FirstAfterResolution(name)));
    }
}

/// Un groupe enregistré remplace les valeurs du serveur, sans toucher à l'autre groupe ; relu, il rend ses valeurs.
#[test]
fn ac_p2_t8a_saved_group_replaces_only_itself() -> R {
    let server = ServiceSettings {
        delays: AutoDelays::from_hours(200, 800)?,
        close: AutoClose::On,
        sla: SlaPolicy::default(),
        cancel: CancelWindow::parse(7)?,
        retention: Some(RetentionPolicy::from_days(RetentionMode::Count, Some(60), None)?),
        kept: Kept::default(),
        reminders: Reminders::from_values([1, 30, 30, 1, 24]).unwrap(),
        pauses: Pauses::from_values([2, 0, 0, 0, 9])?,
    };
    assert_eq!(server.everyday().values(), [200, 7, 24, 72, 24, 72, 24, 72, 24, 72]);
    assert_eq!(server.lasting().values(), lasting([800, 0, 0]), "à l'essai, rien n'est supprimé");
    let day = server.with_everyday(Everyday::from_values(EVERYDAY)?)?;
    assert_eq!((day.everyday().values(), day.lasting()), (EVERYDAY, server.lasting()));
    assert_eq!((day.delays, day.close), (AutoDelays::from_hours(48, 800)?, AutoClose::On));
    assert_eq!((day.cancel, day.retention), (CancelWindow::parse(5)?, server.retention));
    let sla = SlaPolicy::default()
        .with(Priority::Low, SlaTargets::from_hours(20, 80)?)
        .with(Priority::Normal, SlaTargets::from_hours(10, 40)?)
        .with(Priority::High, SlaTargets::from_hours(5, 30)?)
        .with(Priority::Urgent, SlaTargets::from_hours(2, 8)?);
    assert_eq!(day.sla, sla);
    let kept = server.with_lasting(Lasting::from_values(lasting([336, 0, 365]))?)?;
    assert_eq!((kept.everyday(), kept.lasting().values()), (server.everyday(), lasting([336, 0, 365])));
    assert_eq!(kept.delays, AutoDelays::from_hours(200, 336)?);
    // Enregistré depuis l'application : pour de vrai, plus à l'essai.
    assert_eq!(kept.retention, Some(RetentionPolicy::from_days(RetentionMode::Delete, None, Some(365))?));
    let off = server.with_lasting(Lasting::from_values(lasting([0; 3]))?)?;
    assert_eq!((off.close, off.retention, off.lasting().values()), (AutoClose::Off, None, lasting([0; 3])));
    assert_eq!(off.with_lasting(Lasting::from_values(lasting([168, 0, 0]))?)?.close, AutoClose::On);
    Ok(())
}

/// Sans réglage : rien n'est fermé ni supprimé de soi-même.
#[test]
fn ac_p2_t8a_defaults_delete_nothing() {
    let settings = ServiceSettings::default();
    assert_eq!(settings.lasting().values(), lasting([0; 3]));
    assert_eq!(settings.everyday().values(), [168, 10, 24, 72, 24, 72, 24, 72, 24, 72]);
    assert_eq!(settings.everyday().values(), Everyday::FIELDS.map(|f| f.proposed), "les valeurs conseillées");
    let proposed = Lasting::from_values(Lasting::FIELDS.map(|f| f.proposed)).unwrap();
    assert_eq!(proposed.values(), [0, 90, 365, 90, 24, 36, 366, 180, 24, 0]);
}

/// D17 : administrateur et propriétaire ; D20 (ce qui ferme ou supprime pour toujours) : propriétaire seulement.
#[test]
fn ac_p2_t8a_who_changes_settings() -> R {
    let agent = AgentId::parse("00000000-0000-0000-0000-000000000001")?;
    for role in Role::ALL {
        let p = Principal::new(agent, role, (Extras::EMPTY, RoleRights::STARTING), AccountState::Active)?;
        let (day, lasting) = (can_change_settings(&p), can_change_sensitive_settings(&p));
        assert_eq!(day.is_ok(), matches!(role, Role::Admin | Role::Owner), "{role:?}");
        assert_eq!(lasting.is_ok(), role == Role::Owner, "{role:?}");
        for cap_agent in day.map(|cap| cap.agent()).into_iter().chain(lasting.map(|cap| cap.agent())) {
            assert_eq!(cap_agent, agent);
        }
    }
    Ok(())
}

/// P6-T5b2b : éteints au départ ; une fiche sert `ai_fresh_days` jours après sa vérification, ou sans limite à 0.
#[test]
fn ac_p6_t5_ai_settings_bounded_and_off_by_default() -> Result<(), Box<dyn std::error::Error>> {
    use domain::Timestamp;
    use domain::service_settings::AiDrafts;
    let start = AiDrafts::default();
    assert_eq!((start.on(), start.values(), start.calls()), (false, [100, 365], 100));
    assert_eq!(AiDrafts::new(false, start.values())?, start, "valeurs conseillées admises");
    assert!(AiDrafts::new(true, [2, 30])?.on());
    let now = Timestamp::from_unix_micros(100 * 86_400_000_000)?;
    let since = |days| Ok::<_, SettingError>(AiDrafts::new(true, [2, days])?.verified_since(now));
    assert_eq!(since(30)?, Some(Timestamp::from_unix_micros(70 * 86_400_000_000)?));
    assert_eq!(since(0)?, None);
    for (values, name) in [([1, 30], "ai_calls_a_day"), ([2_001, 30], "ai_calls_a_day"), ([2, 29], "ai_fresh_days")] {
        assert_eq!(AiDrafts::new(true, values), Err(SettingError::OutOfRange(name)));
    }
    Ok(())
}

/// P2-T40a : sans réglage, les délais d'avant ; bornes comprises, une valeur refusée est nommée ; « jamais » pour les deux
/// relectures et l'abandon d'un avis (P2-T40a, au départ), et la limite de chaque rappel est à la microseconde près.
#[test]
fn ac_p2_t40_bounds_and_default() {
    const DAY: i64 = 86_400_000_000;
    let start = Reminders::default();
    assert_eq!(start.values(), [4, 182, 182, 14, 0]);
    assert_eq!(ServiceSettings::default().reminders, start);
    assert_eq!(ServiceSettings::default().lasting().values(), lasting([0; 3]), "aucune fermeture sans réglage");
    let bounds = Reminders::FIELDS.map(|f| (f.min, f.max, f.never));
    assert_eq!(bounds, [(1, 168, false), (30, 1_096, true), (30, 1_096, true), (1, 366, false), (24, 8_760, true)]);
    for (i, field) in Reminders::FIELDS.iter().enumerate() {
        let with = |value: u32| {
            let mut values = start.values();
            values[i] = value;
            Reminders::from_values(values).map(|r| r.values()[i])
        };
        for value in [field.min, field.max] {
            assert_eq!(with(value), Ok(value), "{}", field.name);
        }
        let refused = Err(SettingError::OutOfRange(field.name));
        assert_eq!(with(field.max + 1), refused);
        assert_eq!(with(0), if field.never { Ok(0) } else { refused });
        if field.min > 1 {
            assert_eq!(with(field.min - 1), refused);
        }
    }
    let at = |micros| Timestamp::from_unix_micros(micros).unwrap();
    let now = at(2_000 * DAY + 7);
    let set = Reminders::from_values([9, 100, 40, 3, 0]).unwrap();
    assert_eq!(set.soon(), std::time::Duration::from_hours(9));
    assert_eq!((set.article_days(), set.answer_days(), set.translation_days()), (100, 40, 3));
    assert_eq!(set.articles_due(now), Some(at(1_900 * DAY + 7)));
    assert_eq!(set.answers_due(now), Some(at(1_960 * DAY + 7)));
    assert_eq!(set.translations_late(now), Some(at(1_997 * DAY + 7)));
    let never = Reminders::from_values([1, 0, 0, 1, 0]).unwrap();
    assert_eq!((never.articles_due(now), never.answers_due(now)), (None, None));
}

/// P2-T16 : sans rien enregistrer, un email de la boîte est rangé après deux ans pleins ; 0 : jamais.
#[test]
fn ac_p2_t16_archive_after_two_years_unless_never() -> R {
    let field = Lasting::FIELDS.iter().find(|f| f.name == "mailbox_archive_months").ok_or("absent")?;
    assert_eq!((field.min, field.max, field.never, field.proposed), (3, 120, true, 24));
    let days = |kept: Kept| kept.mailbox_archive().map(|keep| keep.as_secs() / 86_400);
    assert_eq!(days(Kept::default()), Some(731));
    let mut values = Lasting::FIELDS.map(|field| field.proposed);
    values[8] = 3;
    assert_eq!(days(Lasting::from_values(values)?.kept()), Some(92));
    values[8] = 0;
    assert_eq!(days(Lasting::from_values(values)?.kept()), None);
    Ok(())
}

/// P2-T8b5 : sans choix du propriétaire, aucune demande ne devient anonyme ; choisie, jamais avant six mois pleins.
#[test]
fn ac_p2_t8b_old_requests_stay_unless_chosen() -> R {
    let field = Lasting::FIELDS.last().ok_or("absent")?;
    assert_eq!((field.name, field.min, field.max, field.never, field.proposed), ("anonymise_months", 6, 120, true, 0));
    let days = |kept: Kept| kept.anonymise().map(|keep| keep.as_secs() / 86_400);
    assert_eq!(days(Kept::default()), None);
    let mut values = Lasting::FIELDS.map(|field| field.proposed);
    values[9] = limits::ANONYMISE_USUAL_MONTHS;
    let set = Lasting::from_values(values)?;
    assert_eq!((days(set.kept()), set.kept().mailbox_archive()), (Some(731), Kept::default().mailbox_archive()));
    let settings = ServiceSettings::default().with_lasting(set)?;
    assert_eq!((settings.kept, settings.lasting()), (set.kept(), set));
    Ok(())
}

/// P2-T40b : chaque durée a ses bornes, et sa valeur d'avant tant que rien n'est enregistré ; un mois n'efface jamais avant l'heure.
#[test]
fn ac_p2_t40_kept_bounds_and_default() -> R {
    let bounds = |name: &str| {
        let f = Lasting::FIELDS.iter().find(|f| f.name == name).unwrap();
        (f.min, f.max, f.never)
    };
    assert_eq!(bounds("received_file_days"), (30, 3_650, true));
    for name in ["bot_report_days", "article_feedback_days"] {
        assert_eq!(bounds(name), (30, 3_650, false), "{name}");
    }
    for name in ["bot_list_email_months", "bot_list_settled_months"] {
        assert_eq!(bounds(name), (1, 120, false), "{name}");
    }
    let days = |keep: std::time::Duration| keep.as_secs() / 86_400;
    let read = |kept: Kept| {
        let [email, settled] = [kept.list_email(), kept.list_settled()].map(days);
        (kept.received_file_days(), email, settled, days(kept.report()), days(kept.feedback()))
    };
    assert_eq!(read(Kept::default()), (90, 731, 1_096, 366, 180), "les durées d'avant le réglage");
    let set = Lasting::from_values([0, 0, 0, 30, 1, 12, 31, 32, 0, 0])?;
    assert_eq!(read(set.kept()), (30, 31, 366, 31, 32));
    let settings = ServiceSettings::default().with_lasting(set)?;
    assert_eq!((settings.kept, settings.lasting()), (set.kept(), set));
    assert!(std::time::Duration::from_hours(u64::from(limits::KEPT_MIN_DAYS) * 24) >= limits::BOT_REPORT_ANSWER_SHOWN);
    Ok(())
}

/// P2-T40c : la durée d'une connexion part des maximums du service et ne fait que raccourcir.
#[test]
fn ac_p2_t40_session_rule_only_shortens() -> R {
    let start = SessionRule::default();
    let [idle, days] = start.values().map(u64::from);
    assert_eq!(std::time::Duration::from_hours(idle), limits::SESSION_IDLE_TIMEOUT);
    assert_eq!(std::time::Duration::from_hours(days * 24), limits::SESSION_MAX_LIFETIME);
    for admitted in [[1, 1], [12, 7], [3, 5]] {
        assert_eq!(SessionRule::from_values(admitted)?.values(), admitted);
    }
    for (refused, name) in [
        ([0, 7], "signed_in_idle_hours"),
        ([13, 7], "signed_in_idle_hours"),
        ([12, 0], "signed_in_max_days"),
        ([12, 8], "signed_in_max_days"),
    ] {
        assert_eq!(SessionRule::from_values(refused), Err(SettingError::OutOfRange(name)));
    }
    Ok(())
}

/// P2-T58 : place des images, en tout puis par personne ; bornes, départ et seuil de l'alerte.
#[test]
fn ac_p2_t58_image_room_is_bounded() -> R {
    let start = ImageRoom::default();
    assert_eq!((start.total(), start.per_person(), start.values()), (1_000, 100, [1_000, 100]));
    for admitted in [[100, 10], [3_000, 3_000], [100, 3_000]] {
        assert_eq!(ImageRoom::from_values(admitted)?.values(), admitted);
    }
    for (refused, name) in [
        ([99, 10], "library_images"),
        ([3_001, 10], "library_images"),
        ([100, 9], "person_images"),
        ([100, 3_001], "person_images"),
    ] {
        assert_eq!(ImageRoom::from_values(refused), Err(SettingError::OutOfRange(name)));
    }
    assert_eq!([0, 899, 900, 1_200].map(|held| start.nearly_full(held)), [false, false, true, true]);
    Ok(())
}
