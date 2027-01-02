//! P6-T12a : le modèle de chaque fonction de l'IA.

use domain::ai_service::Missing;
use domain::ai_use::{AiUse, AiUses, UseModel, UsesError};
use domain::service_settings::{AiDrafts, SettingError};

fn read(lines: &[&str]) -> Result<AiUses, UsesError> {
    AiUses::parse(&lines.iter().map(|line| (*line).to_owned()).collect::<Vec<_>>())
}

/// Toute combinaison se garde et se relit ; au départ, rien n'est écrit en base.
#[test]
fn ac_p6_t12_every_combination_read_back() -> Result<(), UsesError> {
    assert_eq!((AiUses::default().lines(), read(&[])?), (vec![], AiUses::default()));
    for drafts in UseModel::ALL {
        for translate in UseModel::ALL {
            for (summary, orders) in UseModel::ALL.into_iter().flat_map(|one| UseModel::ALL.map(|other| (one, other))) {
                let voice = drafts;
                let uses = AiUses::default()
                    .with(AiUse::Drafts, drafts)
                    .with(AiUse::Translate, translate)
                    .with(AiUse::Summary, summary)
                    .with(AiUse::Orders, orders)
                    .with(AiUse::Voice, voice)
                    .with(AiUse::Tags, translate);
                // Traduire, résumer, lire un ordre et écouter : jamais dehors (ADR 0021 et 0026).
                let ours = |model| if model == UseModel::Service { UseModel::Server } else { model };
                let tags = if translate == UseModel::Server { UseModel::Server } else { UseModel::Off };
                assert_eq!(
                    AiUse::ALL.map(|of| uses.get(of)),
                    [drafts, ours(translate), ours(summary), ours(orders), ours(voice), tags]
                );
                assert_eq!(AiUses::parse(&uses.lines())?, uses);
            }
        }
    }
    assert_eq!(AiUses::default().with(AiUse::Summary, UseModel::Off).lines(), ["summary:off"]);
    Ok(())
}

/// Une fonction d'une version plus récente est passée ; un choix inconnu éteint sa fonction, et elle seule.
#[test]
fn ac_p6_t12_unknown_choice_is_off_unknown_use_skipped() -> Result<(), UsesError> {
    let uses = read(&["later:off", "drafts:off"])?;
    assert_eq!(uses, AiUses::default().with(AiUse::Drafts, UseModel::Off));
    assert_eq!(read(&["later:off", "drafts:cloud"])?, uses);
    assert_eq!(read(&["drafts:off", "drafts:server"])?, AiUses::default());
    let outside = read(&[
        "translate:service",
        "summary:service",
        "orders:service",
        "voice:service",
        "drafts:service",
        "tags:service",
    ])?;
    assert_eq!(
        AiUse::ALL.map(|of| outside.get(of)),
        [UseModel::Service, UseModel::Off, UseModel::Off, UseModel::Off, UseModel::Off, UseModel::Off]
    );
    for line in ["drafts", ""] {
        assert_eq!(read(&[line]), Err(UsesError), "{line}");
    }
    Ok(())
}

/// Une fonction marche si l'IA est allumée et qu'elle n'est pas éteinte.
#[test]
fn ac_p6_t12_use_runs_only_with_the_ai_on() -> Result<(), SettingError> {
    let uses = AiUses::default().with(AiUse::Translate, UseModel::Off);
    for on in [false, true] {
        let set = AiDrafts::new(on, [2, 30])?.with_uses(uses);
        assert_eq!(AiUse::ALL.map(|of| set.runs(of)), [on, false, on, on, on, false]);
        assert_eq!(set.uses(), uses);
    }
    Ok(())
}

/// Une réponse demande quatre appels, cinq avec le service extérieur : un jour plus court n'en écrirait aucune. Éteindre reste possible.
#[test]
fn ac_p6_t12_service_needs_enough_calls_a_day() -> Result<(), SettingError> {
    for (model, outside, wanted) in [
        (UseModel::Service, true, [Some(5), Some(5), None]),
        (UseModel::Server, false, [Some(4), None, None]),
        (UseModel::Off, false, [None; 3]),
    ] {
        for (calls, wanted) in [3, 4, 5].into_iter().zip(wanted) {
            let uses = AiUses::default().with(AiUse::Drafts, model);
            let set = |on| AiDrafts::new(on, [calls, 30]).map(|set| set.with_uses(uses));
            assert_eq!((set(true)?.outside(), set(true)?.calls_wanted()), (outside, wanted), "{model:?} {calls}");
            assert_eq!(set(false)?.calls_wanted(), None, "{model:?} {calls}");
        }
    }
    Ok(())
}

/// P6-T4a : proposer une étiquette est éteint au départ, même quand l'IA s'allume ; l'allumer s'écrit en base, l'éteindre ne laisse rien.
#[test]
fn ac_p6_t4_proposing_a_tag_is_off_at_the_start() -> Result<(), Box<dyn std::error::Error>> {
    let on = AiUses::default().with(AiUse::Tags, UseModel::Server);
    assert_eq!(AiUse::ALL.map(AiUse::at_start).iter().filter(|model| **model == UseModel::Off).count(), 1);
    assert!(!AiDrafts::new(true, [20, 30])?.runs(AiUse::Tags));
    assert!(AiDrafts::new(true, [20, 30])?.with_uses(on).runs(AiUse::Tags));
    assert_eq!((on.lines(), read(&["tags:server"])?), (vec!["tags:server".to_owned()], on));
    assert_eq!(on.with(AiUse::Tags, UseModel::Off).lines(), Vec::<String>::new());
    assert_eq!(on.with(AiUse::Tags, UseModel::Service).get(AiUse::Tags), UseModel::Off, "jamais dehors");
    Ok(())
}

/// Lire à l'arrivée laisse aux agents la moitié du jour, et toujours de quoi écrire une réponse, sauf si personne n'en demande.
#[test]
fn ac_p6_t4_readings_leave_enough_for_the_agents() -> Result<(), SettingError> {
    use UseModel::{Off, Server, Service};
    for (drafts, calls, last_read) in
        [(Server, 100, 51), (Server, 7, 5), (Service, 7, 6), (Off, 7, 4), (Server, 9, 5), (Service, 9, 6), (Off, 2, 2)]
    {
        let set = AiDrafts::new(true, [calls, 30])?.with_uses(AiUses::default().with(AiUse::Drafts, drafts));
        assert!(set.spares_agents(last_read), "{drafts:?} {calls}");
        assert!(!set.spares_agents(last_read - 1), "{drafts:?} {calls}");
    }
    Ok(())
}

/// La politique de confidentialité bouge avec l'IA, le service extérieur et la lecture de chaque demande, pas avec les autres choix.
#[test]
fn ac_p6_t4_reading_every_request_moves_the_policy() -> Result<(), SettingError> {
    let set = |on, of, model| AiDrafts::new(on, [100, 30]).map(|set| set.with_uses(AiUses::default().with(of, model)));
    let (off, on) = (set(false, AiUse::Voice, UseModel::Server)?, set(true, AiUse::Voice, UseModel::Server)?);
    for (of, model, moves) in [
        (AiUse::Tags, UseModel::Server, true),
        (AiUse::Drafts, UseModel::Service, true),
        (AiUse::Summary, UseModel::Off, false),
    ] {
        let (asleep, awake) = (set(false, of, model)?, set(true, of, model)?);
        assert_eq!((on.moves_policy(awake), awake.moves_policy(on)), (moves, moves), "{of:?}");
        assert!(!off.moves_policy(asleep), "éteinte, rien n'est lu");
    }
    assert!(off.moves_policy(on) && on.moves_policy(off) && !on.moves_policy(on));
    Ok(())
}

/// Le formulaire ne porte que des nombres : chaque choix a le sien, chaque fonction son champ.
#[test]
fn ac_p6_t12_choices_have_their_own_numbers() {
    assert_eq!(UseModel::ALL.map(UseModel::number), [0, 1, 2]);
    assert!(UseModel::ALL.into_iter().all(|model| UseModel::from_number(model.number()) == Some(model)));
    assert_eq!(UseModel::from_number(3), None);
    assert_eq!(
        AiUse::ALL.map(AiUse::setting),
        ["ai_use_drafts", "ai_use_translate", "ai_use_summary", "ai_use_orders", "ai_use_voice", "ai_use_tags"]
    );
}

/// ADR 0031 §4 : chaque condition qui manque est dite, dans l'ordre où une personne les remplit.
#[test]
fn ac_p6_t12_every_missing_condition_is_named() {
    let all = [Missing::Service, Missing::Relay, Missing::Test, Missing::Contract, Missing::Register, Missing::Topics];
    assert_eq!(Missing::among(|_| true), []);
    assert_eq!(Missing::among(|_| false), all);
    for one in all {
        assert_eq!(Missing::among(|condition| condition != one), [one]);
    }
}
