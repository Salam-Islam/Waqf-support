//! P2-T6a : chiffres de priorité 1 (SPEC F-REPORT-1), calcul pur. Faits inventés, sans aucune donnée de personne.

use std::time::Duration;

use domain::conversation::Priority;
use domain::report::{
    AgeBand, Channel, ConversationFacts, Period, ReportError, Resolution, StockCount, StockStatus, Week, WeekCount,
    WeekFigures, nearest_rank, weekly,
};
use domain::sla::SlaPolicy;
use domain::time_zone::TimeZone;
use domain::{Timestamp, limits};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
/// Lundi 7 décembre 2026, 0 h UTC.
const MONDAY: i64 = 1_796_601_600_000_000;

fn at(micros: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

/// Une demande reçue par email à `opened`, sans réponse ni résolution.
fn facts(opened: i64) -> TestResult<ConversationFacts> {
    Ok(ConversationFacts {
        opened: at(opened)?,
        channel: Channel::Email,
        via_bot: false,
        priority: Priority::Normal,
        language: None,
        product: None,
        topic: None,
        first_reply: None,
        team_resolution: None,
        system_resolution: None,
    })
}

fn resolution(at_micros: i64) -> TestResult<Resolution> {
    Ok(Resolution { at: at(at_micros)?, reopened: None, follow_up: None })
}

/// Période d'une semaine : celle du lundi `MONDAY`.
fn one_week() -> TestResult<Period> {
    Ok(Period::ending_before(at(MONDAY + 7 * DAY)?, 1)?)
}

fn only(figures: Vec<WeekFigures>) -> TestResult<WeekFigures> {
    let [week] =
        figures.try_into().map_err(|f: Vec<WeekFigures>| format!("une semaine attendue, {} reçues", f.len()))?;
    Ok(week)
}

/// Export CSV des chiffres : chaque export écrit une ligne d'audit, son rythme est donc borné par compte.
#[test]
fn ac_p2_t6b_export_rate_is_bounded() {
    assert_eq!(limits::REPORT_EXPORT_MAX_PER_WINDOW, 30);
    assert_eq!(limits::REPORT_EXPORT_WINDOW, Duration::from_hours(1));
}

#[test]
fn ac_p2_t6a_week_runs_monday_to_monday_utc() -> TestResult {
    let week = Week::containing(at(MONDAY)?);
    assert_eq!(week.start_micros(), MONDAY);
    assert_eq!(week.end_micros(), MONDAY + 7 * DAY);
    assert_eq!(Week::containing(at(MONDAY - 1)?).end_micros(), MONDAY, "dimanche 23:59:59,999999");
    assert_eq!(Week::containing(at(MONDAY + 7 * DAY - 1)?), week);
    assert_eq!(Week::containing(at(0)?).start_micros(), -3 * DAY, "le 1ᵉʳ janvier 1970 est un jeudi");
    Ok(())
}

#[test]
fn ac_p2_t6a_period_never_includes_current_week() -> TestResult {
    let period = Period::ending_before(at(MONDAY + 7 * DAY + HOUR)?, 4)?;
    assert_eq!(period.last(), Week::containing(at(MONDAY)?));
    assert_eq!(period.first(), Week::containing(at(MONDAY - 21 * DAY)?));
    assert_eq!(period.weeks(), 4);
    assert_eq!(period.start_micros(), MONDAY - 21 * DAY);
    assert_eq!(period.end_micros(), MONDAY + 7 * DAY);
    assert_eq!(period.trend_starts().first(), Some(&(MONDAY - 16 * 7 * DAY)), "13 semaines avant la première");
    assert_eq!(period.trend_starts().last(), Some(&(MONDAY - 21 * DAY)));
    Ok(())
}

/// P2-T40a : dans un fuseau, chaque semaine va de lundi à lundi là-bas ; celle du changement d'heure dure 169 heures.
#[test]
fn ac_p2_t40_weeks_follow_the_zone() -> TestResult {
    let paris = TimeZone::parse("Europe/Paris")?;
    // Heure d'hiver le dimanche 25 octobre 2026 : la semaine en cours est celle du 26.
    let current = Week::containing(at(MONDAY - 42 * DAY)?);
    let start = |back: i64| MONDAY - (42 + 7 * back) * DAY - if back == 0 { HOUR } else { 2 * HOUR };
    let starts: Vec<i64> = (0..=i64::from(limits::REPORT_TREND_WEEKS) + 2).rev().map(start).collect();
    let period = Period::in_zone(paris.clone(), current, 2, starts.clone())?;
    assert_eq!(period.zone(), &paris);
    assert_eq!((period.start_micros(), period.end_micros()), (start(2), start(0)));
    assert_eq!(period.starts(1), [start(1), start(0)]);
    assert_eq!(start(0) - start(1), 7 * DAY + HOUR);
    assert_eq!(period.last().start_micros(), MONDAY - 49 * DAY, "le lundi, tel qu'il s'écrit là-bas");
    for (instant, week) in [
        (start(0), None),
        (start(0) - 1, Some(period.last())),
        (start(1), Some(period.last())),
        (start(1) - 1, Some(period.first())),
        (start(2), Some(period.first())),
        (start(i64::from(limits::REPORT_TREND_WEEKS) + 2) - 1, None),
    ] {
        assert_eq!(period.week_of(at(instant)?), week, "{instant}");
    }
    let oldest = period.week_of(at(start(i64::from(limits::REPORT_TREND_WEEKS) + 2))?).ok_or("tendance")?;
    assert_eq!(oldest.start_micros(), MONDAY - (56 + 7 * i64::from(limits::REPORT_TREND_WEEKS)) * DAY);

    let refused = |starts: Vec<i64>| Period::in_zone(paris.clone(), current, 2, starts);
    assert_eq!(refused(starts.iter().skip(1).copied().collect()), Err(ReportError::Starts));
    assert_eq!(refused(starts.iter().map(|start| start - DAY).collect()), Err(ReportError::Starts));
    assert_eq!(refused(starts.iter().map(|start| start + 26 * HOUR).collect()), Err(ReportError::Starts));
    // Un jour pile d'écart : déjà trop.
    let utc = |shift: i64| (0..=15).rev().map(|back| MONDAY - (42 + 7 * back) * DAY + shift).collect::<Vec<i64>>();
    assert!(Period::in_zone(paris.clone(), current, 2, utc(DAY - 1)).is_ok());
    assert_eq!(refused(utc(DAY)), Err(ReportError::Starts));
    assert_eq!(refused(utc(-DAY)), Err(ReportError::Starts));
    assert_eq!(Period::in_zone(paris.clone(), current, 0, starts), Err(ReportError::Weeks));
    Ok(())
}

#[test]
fn ac_p2_t6a_period_refuses_zero_or_too_many_weeks() -> TestResult {
    let now = at(MONDAY)?;
    assert_eq!(Period::ending_before(now, 0), Err(ReportError::Weeks));
    assert_eq!(Period::ending_before(now, limits::REPORT_WEEKS_MAX + 1), Err(ReportError::Weeks));
    assert_eq!(Period::ending_before(now, limits::REPORT_WEEKS_MAX)?.weeks(), 13);
    Ok(())
}

#[test]
fn ac_p2_t6a_channel_parsed_from_closed_list() {
    assert_eq!(Channel::parse("email"), Ok(Channel::Email));
    assert_eq!(Channel::parse("widget"), Ok(Channel::Widget));
    assert_eq!(Channel::parse("bot"), Ok(Channel::Bot));
    assert_eq!(Channel::parse("Email"), Err(ReportError::Channel));
}

#[test]
fn ac_p2_t6a_nearest_rank_takes_observed_value() {
    let d = Duration::from_secs;
    assert_eq!(nearest_rank(&[], 50), None);
    assert_eq!(nearest_rank(&[d(7)], 90), Some(d(7)));
    let ten: Vec<Duration> = (1..=10).map(d).collect();
    assert_eq!(nearest_rank(&ten, 50), Some(d(5)), "rang 5 sur 10 : médiane basse");
    assert_eq!(nearest_rank(&ten, 90), Some(d(9)));
    let eleven: Vec<Duration> = (1..=11).map(d).collect();
    assert_eq!(nearest_rank(&eleven, 50), Some(d(6)));
    assert_eq!(nearest_rank(&eleven, 90), Some(d(10)), "rang 9,9 arrondi au-dessus");
}

#[test]
fn ac_p2_t6a_received_counted_by_week_and_breakdown() -> TestResult {
    let period = Period::ending_before(at(MONDAY + 7 * DAY)?, 2)?;
    let mut bot = facts(MONDAY + HOUR)?;
    bot.channel = Channel::Bot;
    bot.language = Some("ar".into());
    bot.product = Some("app".into());
    bot.topic = Some("horaires".into());
    let mut widget = facts(MONDAY + 2 * HOUR)?;
    widget.channel = Channel::Widget;
    widget.via_bot = true;
    let mut email = facts(MONDAY + 3 * HOUR)?;
    email.language = Some("fr".into());
    let plain = facts(MONDAY + 4 * HOUR)?;
    let earlier = facts(MONDAY - DAY)?;
    let after = facts(MONDAY + 7 * DAY)?;
    let all = [bot, widget, email, plain, earlier, after];
    let [first, second]: [WeekFigures; 2] =
        weekly(&period, &all, &[], &[], &SlaPolicy::default()).try_into().map_err(|_| "deux semaines attendues")?;
    assert_eq!(first.week, period.first());
    assert_eq!(first.received.total, 1);
    let r = second.received;
    assert_eq!(second.week, period.last());
    assert_eq!((r.total, r.from_bot), (4, 2), "par le canal bot ou passée par le bot");
    assert_eq!(r.by_channel.get(&Channel::Bot), Some(&1));
    assert_eq!(r.by_channel.get(&Channel::Widget), Some(&1));
    assert_eq!(r.by_channel.get(&Channel::Email), Some(&2));
    assert_eq!(r.by_language.get(&Some("ar".into())), Some(&1));
    assert_eq!(r.by_language.get(&Some("fr".into())), Some(&1));
    assert_eq!(r.by_language.get(&None), Some(&2));
    assert_eq!(r.by_product.get(&Some("app".into())), Some(&1));
    assert_eq!(r.by_product.get(&None), Some(&3));
    assert_eq!(r.by_topic.get(&Some("horaires".into())), Some(&1));
    Ok(())
}

#[test]
fn ac_p2_t6a_trend_sums_thirteen_previous_weeks() -> TestResult {
    let period = Period::ending_before(at(MONDAY + 7 * DAY)?, 2)?;
    let week = |weeks_before: i64| -> TestResult<Week> { Ok(Week::containing(at(MONDAY - weeks_before * 7 * DAY)?)) };
    // Une demande dans chacune des 14 semaines d'avant la période (la plus ancienne hors de la tendance), deux dans la
    // treizième ; un compte dans la période est ignoré : la période se compte par ses faits.
    let mut before = Vec::new();
    for weeks_before in 2..=15 {
        before.push(WeekCount { week: week(weeks_before)?, count: 1 });
    }
    before.push(WeekCount { week: week(14)?, count: 1 });
    before.push(WeekCount { week: week(0)?, count: 50 });
    let all = [facts(MONDAY - 7 * DAY)?, facts(MONDAY - 6 * DAY)?, facts(MONDAY - 5 * DAY)?, facts(MONDAY)?];
    let [first, second]: [WeekFigures; 2] =
        weekly(&period, &all, &before, &[], &SlaPolicy::default()).try_into().map_err(|_| "deux semaines attendues")?;
    assert_eq!((first.received.total, first.received.previous_weeks_total), (3, 14));
    assert_eq!(
        (second.received.total, second.received.previous_weeks_total),
        (1, 15),
        "la plus ancienne sort, la semaine 1 entre"
    );
    Ok(())
}

#[test]
fn ac_p2_t6a_stock_split_by_status_and_age() -> TestResult {
    let period = Period::ending_before(at(MONDAY + 7 * DAY)?, 2)?;
    let (first, last) = (period.first(), period.last());
    let count = |week, status, age, count| StockCount { week, status, age, count };
    let stock = [
        count(last, StockStatus::Open, AgeBand::UnderThreeDays, 4),
        count(last, StockStatus::Open, AgeBand::ThreeToSevenDays, 3),
        count(last, StockStatus::Open, AgeBand::OverSevenDays, 2),
        count(last, StockStatus::Pending, AgeBand::UnderThreeDays, 5),
        count(last, StockStatus::Pending, AgeBand::OverSevenDays, 1),
        count(last, StockStatus::Snoozed, AgeBand::ThreeToSevenDays, 6),
        count(first, StockStatus::Open, AgeBand::OverSevenDays, 9),
        count(Week::containing(at(MONDAY + 7 * DAY)?), StockStatus::Open, AgeBand::OverSevenDays, 8),
    ];
    let [a, b]: [WeekFigures; 2] =
        weekly(&period, &[], &[], &stock, &SlaPolicy::default()).try_into().map_err(|_| "deux semaines attendues")?;
    assert_eq!(a.stock.open_over_7_days, 9);
    assert_eq!(a.stock.open_under_3_days + a.stock.pending + a.stock.snoozed, 0);
    let s = b.stock;
    assert_eq!((s.open_under_3_days, s.open_3_to_7_days, s.open_over_7_days), (4, 3, 2));
    assert_eq!((s.pending, s.snoozed), (6, 6));
    Ok(())
}

#[test]
fn ac_p2_t6a_delays_by_week_of_event_with_target() -> TestResult {
    let period = one_week()?;
    let mut all = Vec::new();
    for hours in [1, 10, 24, 30] {
        let mut f = facts(MONDAY - 2 * HOUR)?;
        f.first_reply = Some(at(MONDAY - 2 * HOUR + hours * HOUR)?);
        all.push(f);
    }
    for hours in [2, 72, 73] {
        let mut f = facts(MONDAY)?;
        f.team_resolution = Some(resolution(MONDAY + hours * HOUR)?);
        all.push(f);
    }
    // Réponse et résolution hors de la semaine : ailleurs.
    let mut outside = facts(MONDAY - 9 * DAY)?;
    outside.first_reply = Some(at(MONDAY - 8 * DAY)?);
    outside.team_resolution = Some(resolution(MONDAY + 8 * DAY)?);
    all.push(outside);
    let week = only(weekly(&period, &all, &[], &[], &SlaPolicy::default()))?;
    let h = Duration::from_hours;
    let reply = week.first_response;
    assert_eq!((reply.count, reply.within_target), (3, 2), "la réponse à 1 h tombe la semaine d'avant");
    assert_eq!((reply.median, reply.p90), (Some(h(24)), Some(h(30))));
    let solved = week.resolution;
    assert_eq!((solved.count, solved.within_target), (3, 2), "72 h pile est dans l'objectif");
    assert_eq!((solved.median, solved.p90), (Some(h(72)), Some(h(73))));
    Ok(())
}

#[test]
fn ac_p2_t6a_system_resolution_outside_delays() -> TestResult {
    let period = one_week()?;
    let mut by_system = facts(MONDAY - 8 * DAY)?;
    by_system.system_resolution = Some(at(MONDAY + HOUR)?);
    let mut by_team = facts(MONDAY)?;
    by_team.team_resolution = Some(resolution(MONDAY + 2 * HOUR)?);
    let mut outside = facts(MONDAY - 8 * DAY)?;
    outside.system_resolution = Some(at(MONDAY - HOUR)?);
    let week = only(weekly(&period, &[by_system, by_team, outside], &[], &[], &SlaPolicy::default()))?;
    assert_eq!((week.resolution.count, week.resolved_by_system), (1, 1));
    assert_eq!(week.resolution.median, Some(Duration::from_hours(2)));
    Ok(())
}

/// Résolue par le système, revenue, puis résolue par un agent : la résolution de l'agent compte, dans sa semaine,
/// depuis l'ouverture ; celle du système reste à part, dans la sienne.
#[test]
fn ac_p2_t6a_team_resolution_after_system_one_counted() -> TestResult {
    let period = one_week()?;
    let mut f = facts(MONDAY - 5 * DAY)?;
    f.system_resolution = Some(at(MONDAY + HOUR)?);
    f.team_resolution = Some(resolution(MONDAY + 2 * DAY)?);
    let week = only(weekly(&period, &[f], &[], &[], &SlaPolicy::default()))?;
    assert_eq!((week.resolution.count, week.resolved_by_system), (1, 1));
    assert_eq!(week.resolution.median, Some(Duration::from_hours(7 * 24)));
    Ok(())
}

#[test]
fn ac_p2_t6a_return_within_window_counted_once() -> TestResult {
    let period = one_week()?;
    let solved = MONDAY + HOUR;
    let window = i64::try_from(limits::REPORT_RETURN_WINDOW.as_micros())?;
    let make = |reopened: Option<i64>, follow_up: Option<i64>| -> TestResult<ConversationFacts> {
        let mut f = facts(MONDAY)?;
        let mut r = resolution(solved)?;
        r.reopened = reopened.map(|m| at(solved + m)).transpose()?;
        r.follow_up = follow_up.map(|m| at(solved + m)).transpose()?;
        f.team_resolution = Some(r);
        Ok(f)
    };
    let all = [
        make(Some(DAY), Some(2 * DAY))?,
        make(Some(window), None)?,
        make(None, Some(3 * DAY))?,
        make(Some(window + 1), Some(8 * DAY))?,
        make(None, None)?,
    ];
    let week = only(weekly(&period, &all, &[], &[], &SlaPolicy::default()))?;
    assert_eq!((week.resolution.count, week.reopened), (5, 3));
    Ok(())
}

/// P1-T13f : le canal écrit dans un formulaire ou au journal est celui que l'on relit.
#[test]
fn ac_p1_t13f_channel_reads_back_what_it_writes() {
    assert_eq!(Channel::ALL.map(Channel::as_str), ["email", "widget", "bot"]);
    for channel in Channel::ALL {
        assert_eq!(Channel::parse(channel.as_str()), Ok(channel));
    }
}
