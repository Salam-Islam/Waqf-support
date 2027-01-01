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
            for summary in UseModel::ALL {
                let uses = AiUses::default()
                    .with(AiUse::Drafts, drafts)
                    .with(AiUse::Translate, translate)
                    .with(AiUse::Summary, summary);
                // Traduire et résumer lisent le message : jamais dehors (ADR 0026).
                let ours = |model| if model == UseModel::Service { UseModel::Server } else { model };
                assert_eq!(AiUse::ALL.map(|of| uses.get(of)), [drafts, ours(translate), ours(summary)]);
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
    let outside = read(&["translate:service", "summary:service", "drafts:service"])?;
    assert_eq!(AiUse::ALL.map(|of| outside.get(of)), [UseModel::Service, UseModel::Off, UseModel::Off]);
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
        assert_eq!(AiUse::ALL.map(|of| set.runs(of)), [on, false, on]);
        assert_eq!(set.uses(), uses);
    }
    Ok(())
}

/// Le service extérieur demande trois appels par réponse : un jour plus court n'en écrirait aucune.
#[test]
fn ac_p6_t12_service_needs_enough_calls_a_day() -> Result<(), SettingError> {
    for (model, outside, enough) in [
        (UseModel::Service, true, [false, true]),
        (UseModel::Server, false, [true; 2]),
        (UseModel::Off, false, [true; 2]),
    ] {
        for (calls, enough) in [2, 3].into_iter().zip(enough) {
            let set = AiDrafts::new(true, [calls, 30])?.with_uses(AiUses::default().with(AiUse::Drafts, model));
            assert_eq!((set.outside(), set.enough_calls()), (outside, enough), "{model:?} {calls}");
        }
    }
    Ok(())
}

/// Le formulaire ne porte que des nombres : chaque choix a le sien, chaque fonction son champ.
#[test]
fn ac_p6_t12_choices_have_their_own_numbers() {
    assert_eq!(UseModel::ALL.map(UseModel::number), [0, 1, 2]);
    assert!(UseModel::ALL.into_iter().all(|model| UseModel::from_number(model.number()) == Some(model)));
    assert_eq!(UseModel::from_number(3), None);
    assert_eq!(AiUse::ALL.map(AiUse::setting), ["ai_use_drafts", "ai_use_translate", "ai_use_summary"]);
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
