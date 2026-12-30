//! P2-T35b : la couleur de l'organisation et ses teintes, toujours lisibles (WCAG 2.2 AA), en clair et en sombre.

use domain::accent::{Accent, AccentError, Shades};

type R = Result<(), Box<dyn std::error::Error>>;

/// Luminance relative (WCAG 2.2), refaite ici : le test ne croit pas le code.
fn luminance(hex: &str) -> Result<f64, Box<dyn std::error::Error>> {
    let mut sum = 0.0;
    for (at, weight) in [(1, 0.2126), (3, 0.7152), (5, 0.0722)] {
        let c = f64::from(u8::from_str_radix(hex.get(at..at + 2).ok_or("courte")?, 16)?) / 255.0;
        sum += weight * if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    }
    Ok(sum)
}

fn ratio(a: &str, b: &str) -> Result<f64, Box<dyn std::error::Error>> {
    let (a, b) = (luminance(a)?, luminance(b)?);
    Ok((a.max(b) + 0.05) / (a.min(b) + 0.05))
}

/// Papier, lettre, côté, alerte, fait : `docs/design/jetons.json`, vérifié par `ac_p2_t35_accent_uses_the_design_papers` (web) ; puis le
/// survol, 5 % d'encre sur la lettre.
const LIGHT: [&str; 6] = ["#FFFFFF", "#F5F2EA", "#FAF8F3", "#FBE3DE", "#E0F0E1", "#EAE7E0"];
const DARK: [&str; 6] = ["#1C2130", "#161A27", "#191E2B", "#4A2523", "#213A28", "#212430"];

/// Le contraste de la couleur là où elle se lit le moins bien.
fn worst(shades: Shades, papers: [&str; 6]) -> Result<f64, Box<dyn std::error::Error>> {
    let (action, ground) = (shades.action.hex(), shades.ground.hex());
    papers.iter().try_fold(ratio(&action, &ground)?, |low, paper| Ok(low.min(ratio(&action, paper)?)))
}

/// Tous les couples que la feuille de style utilise avec la couleur. `inks` : `encre` puis `encre-2`.
fn readable(shades: Shades, papers: [&str; 6], inks: [&str; 2]) -> R {
    let Shades { action, strong, ground, on } = shades;
    let (action, strong, ground, on) = (action.hex(), strong.hex(), ground.hex(), on.hex());
    let mut pairs = vec![(&action, ground.as_str()), (&strong, &ground), (&on, &action), (&on, &strong)];
    pairs.extend(papers.map(|paper| (&action, paper)));
    let inks = inks.map(str::to_owned);
    pairs.extend(inks.iter().map(|ink| (ink, ground.as_str())));
    for (ink, paper) in pairs {
        let r = ratio(ink, paper)?;
        assert!(r >= 4.5, "{ink} sur {paper} = {r:.2} ({action})");
    }
    Ok(())
}

#[test]
fn ac_p2_t35_every_kept_accent_is_readable() -> R {
    let (mut kept, mut refused) = (0, 0);
    for red in (0..=255).step_by(15) {
        for green in (0..=255).step_by(15) {
            for blue in (0..=255).step_by(15) {
                let typed = format!("#{red:02x}{green:02x}{blue:02x}");
                let accent = match Accent::parse(&typed) {
                    Ok(accent) => {
                        kept += 1;
                        assert_eq!(accent.hex(), typed);
                        accent
                    }
                    Err(AccentError::Unreadable(closest)) => {
                        refused += 1;
                        assert!(luminance(&closest.hex())? < luminance(&typed)?, "plus foncée : {typed}");
                        assert_eq!(Accent::parse(&closest.hex()), Ok(closest), "{typed}");
                        closest
                    }
                    Err(error) => return Err(error.into()),
                };
                readable(accent.light(), LIGHT, ["#1A1D27", "#4C5160"])?;
                readable(accent.dark(), DARK, ["#ECEAE3", "#C0C4D0"])?;
            }
        }
    }
    assert!(kept > 1000 && refused > 1000, "{kept} gardées, {refused} refusées");
    Ok(())
}

/// Refusée seulement si elle ne se lit pas : juste sous le seuil elle passe, et la proposition n'est pas plus foncée que nécessaire.
#[test]
fn ac_p2_t35_accent_refused_only_when_unreadable() -> R {
    for kept in ["#2743b8", "#0a5f6b", "#a3231b", "#087809", "#000000"] {
        assert_eq!(Accent::parse(kept)?.hex(), kept);
        assert_eq!(Accent::parse(kept)?.light().action.hex(), kept, "la couleur choisie, telle quelle");
    }
    for typed in ["#ffd400", "#ffffff", "#8f8f8f"] {
        let Err(AccentError::Unreadable(closest)) = Accent::parse(typed) else { return Err(typed.into()) };
        let worst = worst(closest.light(), LIGHT)?;
        assert!((4.5..5.0).contains(&worst), "{typed} : {} = {worst:.2}", closest.hex());
    }
    // Sur fond sombre, éclaircie juste assez : la teinte reste celle de l'organisation.
    let dark = Accent::parse("#7a1f5c")?.dark();
    let worst = worst(dark, DARK)?;
    assert!((4.5..5.0).contains(&worst), "{} = {worst:.2}", dark.action.hex());
    Ok(())
}

#[test]
fn ac_p2_t35_accent_is_six_hexadecimal_digits() {
    assert_eq!(Accent::parse(" #7A1F5C\r\n").map(Accent::hex), Ok("#7a1f5c".to_owned()));
    for bad in ["", "#", "7a1f5c", "#7a1f5", "#7a1f5c0", "#7a1f5g", "#+a1f5c", "red", "#7a1f5é", "url(x)"] {
        assert_eq!(Accent::parse(bad), Err(AccentError::Form), "{bad:?}");
    }
}
