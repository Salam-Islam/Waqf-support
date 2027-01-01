//! P6-T12a : le modèle de chaque fonction de l'IA.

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
                assert_eq!(AiUse::ALL.map(|of| uses.get(of)), [drafts, translate, summary]);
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

/// Le formulaire ne porte que des nombres : chaque choix a le sien, chaque fonction son champ.
#[test]
fn ac_p6_t12_choices_have_their_own_numbers() {
    assert_eq!(UseModel::ALL.map(UseModel::number), [0, 1]);
    assert_eq!([0, 1, 2].map(UseModel::from_number), [Some(UseModel::Off), Some(UseModel::Server), None]);
    assert_eq!(AiUse::ALL.map(AiUse::setting), ["ai_use_drafts", "ai_use_translate", "ai_use_summary"]);
}
