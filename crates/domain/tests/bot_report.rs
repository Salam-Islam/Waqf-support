//! P5-T5d : motifs, commentaire et suites d'un signalement du bot.

use domain::bot::report::{ReportComment, ReportOutcome, ReportReason};
use domain::{BotReportId, Locale, limits};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn ac_p5_t5_report_reason_closed_list() -> R {
    let arabic = Locale::parse("ar")?;
    for reason in [ReportReason::Outdated, ReportReason::NoAnswer, ReportReason::Translation(arabic)] {
        assert_eq!(ReportReason::read(reason.code(), reason.locale()), Some(reason));
    }
    for (code, locale) in
        [("", None), ("other", None), ("translation", None), ("outdated", Some(arabic)), ("no_answer", Some(arabic))]
    {
        assert_eq!(ReportReason::read(code, locale), None, "{code}");
    }
    Ok(())
}

#[test]
fn ac_p5_t5_report_outcome_closed_list() {
    for outcome in ReportOutcome::ALL {
        assert_eq!(ReportOutcome::parse(outcome.as_str()), Some(outcome));
    }
    assert_eq!(ReportOutcome::parse("open"), None);
}

#[test]
fn ac_p5_t5_report_comment_is_optional_and_bounded() -> R {
    assert_eq!(ReportComment::parse(" \n ")?, None);
    assert_eq!(ReportComment::parse("\u{202E}\u{7}")?, None);
    let said = |text: &str| ReportComment::parse(text).map(|c| c.map(|c| c.as_str().to_owned()));
    assert_eq!(said("  L'écran\r\na \u{202E}changé. ")?.as_deref(), Some("L'écran\na changé."));
    let most = "é".repeat(limits::BOT_REPORT_COMMENT_MAX_CHARS);
    assert_eq!(said(&most)?.as_deref(), Some(most.as_str()));
    assert!(said(&format!("{most}é")).is_err());
    assert!(said(&"é".repeat(limits::NOTE_MAX_CHARS + 1)).is_err());
    Ok(())
}

#[test]
fn ac_p5_t5_report_id_keeps_its_value() -> R {
    let text = "0190a8f0-0000-7000-8000-0000000000b1";
    assert_eq!(BotReportId::parse(text)?.as_uuid().to_string(), text);
    assert!(BotReportId::parse("x").is_err());
    Ok(())
}
