//! P2-T32c : les horaires de l'équipe, et la phrase dite au public. Données inventées.

use domain::team_hours::{Opening, OpeningError, TeamHours};
use domain::time_zone::TimeZone;
use proptest::prelude::*;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Du lundi au dimanche.
fn hours(days: [&str; 7]) -> R<TeamHours> {
    TeamHours::from_texts(&days.map(str::to_owned)).map_err(|rank| format!("jour {rank} refusé").into())
}

const DAY: &str = "09:00-18:00";

#[test]
fn ac_p2_t32_hours_end_after_they_start_the_same_day() {
    assert_eq!(Opening::new("09:00", "09:01").map(|o| o.to_string()), Ok("09:00-09:01".to_owned()));
    assert_eq!(Opening::new("00:00", "23:59").map(|o| (o.from() < o.until(), o.to_string().len())), Ok((true, 11)));
    for (from, until) in [
        ("09:00", "09:00"),
        ("18:00", "09:00"),
        ("10:30", "10:15"),
        ("", "09:00"),
        ("09:00", ""),
        ("9:00", "10:00"),
        ("09:00", "24:00"),
    ] {
        assert_eq!(Opening::new(from, until), Err(OpeningError), "{from} {until}");
    }
}

/// Un jour illisible est nommé par son rang.
#[test]
fn ac_p2_t32_hours_read_back_or_name_the_day() -> R {
    let week = ["09:00-12:00", "", "", "", "14:30-18:00", "", "00:00-23:59"];
    assert_eq!(hours(week)?.texts(), week.map(str::to_owned));
    assert_eq!(TeamHours::new(hours(week)?.days()).texts(), week.map(str::to_owned));
    assert_eq!(hours([""; 7])?, TeamHours::default());
    for bad in ["09:00", "09:00 18:00", "18:00-09:00", "09:00-18:00-19:00", "x-y"] {
        for rank in [0, 6] {
            let mut days = [const { String::new() }; 7];
            if let Some(day) = days.get_mut(rank) {
                bad.clone_into(day);
            }
            assert_eq!(TeamHours::from_texts(&days), Err(rank), "{bad}");
        }
    }
    Ok(())
}

/// Les jours pareils qui se suivent se disent ensemble, même à cheval sur deux semaines.
#[test]
fn ac_p2_t32_hours_group_equal_days() -> R {
    let short = "10:00-12:30";
    for (week, fr, ar, en) in [
        (
            [DAY, DAY, DAY, DAY, DAY, short, ""],
            "du lundi au vendredi, de 09:00 à 18:00 ; le samedi, de 10:00 à 12:30",
            "من الاثنين إلى الجمعة، من الساعة 09:00 إلى الساعة 18:00؛ يوم السبت، من الساعة 10:00 إلى الساعة 12:30",
            "Monday to Friday, 09:00 to 18:00; on Saturdays, 10:00 to 12:30",
        ),
        (
            [DAY, DAY, DAY, DAY, "", "", DAY],
            "du dimanche au jeudi, de 09:00 à 18:00",
            "من الأحد إلى الخميس، من الساعة 09:00 إلى الساعة 18:00",
            "Sunday to Thursday, 09:00 to 18:00",
        ),
        (
            [DAY, "", "", "", "", "", DAY],
            "le dimanche et le lundi, de 09:00 à 18:00",
            "يومي الأحد والاثنين، من الساعة 09:00 إلى الساعة 18:00",
            "on Sundays and Mondays, 09:00 to 18:00",
        ),
        (
            [DAY, "", DAY, "", "", "", ""],
            "le lundi, de 09:00 à 18:00 ; le mercredi, de 09:00 à 18:00",
            "يوم الاثنين، من الساعة 09:00 إلى الساعة 18:00؛ يوم الأربعاء، من الساعة 09:00 إلى الساعة 18:00",
            "on Mondays, 09:00 to 18:00; on Wednesdays, 09:00 to 18:00",
        ),
        (
            [DAY; 7],
            "tous les jours, de 09:00 à 18:00",
            "كل يوم، من الساعة 09:00 إلى الساعة 18:00",
            "every day, 09:00 to 18:00",
        ),
    ] {
        let hours = hours(week)?;
        for (lang, said) in [("fr", fr), ("ar", ar), ("en", en), ("it", en)] {
            assert_eq!(hours.spoken(lang).as_deref(), Some(said), "{lang}");
        }
    }
    Ok(())
}

/// Aucun jour : rien. Sinon la phrase dit le fuseau, sans quoi une heure ne veut rien dire ailleurs.
#[test]
fn ac_p2_t32_hours_sentence_says_the_zone() -> R {
    let zone = TimeZone::parse("America/Los_Angeles")?;
    let friday = hours(["", "", "", "", DAY, "", ""])?;
    for (lang, said) in [
        ("fr", "Notre équipe répond le vendredi, de 09:00 à 18:00 (fuseau horaire : America/Los Angeles)."),
        ("ar", "يجيب فريقنا يوم الجمعة، من الساعة 09:00 إلى الساعة 18:00 (المنطقة الزمنية: America/Los Angeles)."),
        ("en", "Our team replies on Fridays, 09:00 to 18:00 (time zone: America/Los Angeles)."),
    ] {
        assert_eq!(friday.sentence(&zone, lang).as_deref(), Some(said));
        assert_eq!(TeamHours::default().sentence(&zone, lang), None);
        assert_eq!(TeamHours::default().spoken(lang), None);
    }
    Ok(())
}

proptest! {
    /// Chaque jour ouvert est dit une fois et une seule, dans une suite ou à ses bornes : leur nombre se retrouve.
    #[test]
    fn prop_team_hours_every_open_day_is_said(days in prop::array::uniform7(prop::sample::select(vec!["", DAY, "10:00-12:30"]))) {
        let hours = hours(days).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let names = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
        let rank = |name: &str| names.iter().position(|day| *day == name);
        let mut said = [""; 7];
        for part in hours.spoken("en").unwrap_or_default().split("; ").filter(|part| !part.is_empty()) {
            let (who, when) = part.split_once(", ").ok_or_else(|| TestCaseError::fail("virgule"))?;
            let when = if when == "09:00 to 18:00" { DAY } else { "10:00-12:30" };
            let who = who.trim_start_matches("on ").replace("s and ", " and ");
            let who = who.strip_suffix('s').unwrap_or(&who);
            let (first, last) = who.split_once(" to ").or_else(|| who.split_once(" and ")).unwrap_or((who, who));
            let ends = if who == "every day" { Some((0, 6)) } else { rank(first).zip(rank(last)) };
            let (first, last) = ends.ok_or_else(|| TestCaseError::fail(who.to_owned()))?;
            for step in 0..=((last + 7 - first) % 7) {
                let day = said.get_mut((first + step) % 7).ok_or_else(|| TestCaseError::fail("rang"))?;
                prop_assert_eq!(*day, "", "jour dit deux fois");
                *day = when;
            }
        }
        prop_assert_eq!(said, days);
    }
}
