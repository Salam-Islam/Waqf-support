//! P2-T6b : masquage des petits nombres (F-REPORT-5, AC-REPORT-3) et chiffres par agent (F-REPORT-4). Faits inventés.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use domain::conversation::Priority;
use domain::report::{
    AgentFacts, AgentReplies, AssignedAt, Channel, ConversationFacts, Period, Resolution, Week, WeekCount, agents,
    weekly,
};
use domain::report_mask::{Share, count, parts, share, shown};
use domain::sla::{SlaPolicy, SlaTargets};
use domain::{AgentId, Timestamp};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
/// Lundi 7 décembre 2026, 0 h UTC.
const MONDAY: i64 = 1_796_601_600_000_000;

fn at(micros: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn agent(n: u128) -> TestResult<AgentId> {
    Ok(AgentId::from_uuid(Uuid::from_u128(n))?)
}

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

/// Une demande ouverte lundi, répondue et résolue par l'équipe `hours` heures après.
fn answered(hours: i64) -> TestResult<ConversationFacts> {
    let at = at(MONDAY + hours * HOUR)?;
    let team_resolution = Some(Resolution { at, reopened: None, follow_up: None });
    Ok(ConversationFacts { team_resolution, first_reply: Some(at), ..facts(MONDAY)? })
}

/// Une demande ouverte lundi, répondue et résolue `hours` heures après par `by`, alors assignée à `assignee`.
fn resolved(by: AgentId, assignee: AgentId, hours: i64) -> TestResult<AgentFacts> {
    let at = AssignedAt { at: at(MONDAY + hours * HOUR)?, agent: Some(assignee) };
    Ok(AgentFacts { opened: self::at(MONDAY)?, first_reply: Some(at), resolution: Some((at, Some(by))) })
}

fn one_week() -> TestResult<Period> {
    Ok(Period::ending_before(at(MONDAY + 7 * DAY)?, 1)?)
}

#[test]
fn ac_p2_t6b_counts_under_five_hidden() {
    assert_eq!([0, 1, 4].map(count), [None; 3]);
    assert_eq!([5, 120].map(count), [Some(5), Some(120)]);
}

/// Sous 20, aucun pourcentage ; au-dessus, une part ou son complément sous 5 ne donne qu'une borne, la même de 0 à 4.
#[test]
fn ac_p2_t6b_no_percentage_under_twenty_nor_small_part_deduced() {
    assert_eq!(share(10, 19), None);
    assert_eq!(share(10, 20), Some(Share::Exact(50)));
    assert_eq!(share(5, 40), Some(Share::Exact(13)));
    for late in 0..5 {
        assert_eq!(share(100 - late, 100), Some(Share::AtLeast(96)), "{late} en retard");
        assert_eq!(share(late, 100), Some(Share::AtMost(4)), "{late} rouvertes");
        assert_eq!(share(30 - late, 30), Some(Share::AtLeast(86)), "borne vraie pour 26 sur 30");
    }
    assert_eq!(share(95, 100), Some(Share::Exact(95)));
    // Ni 0 % ni 100 % quand la part et son complément existent.
    assert_eq!([share(5, 2000), share(995, 1000)], [Some(Share::Exact(1)), Some(Share::Exact(99))]);
}

/// Ce que le lecteur voit d'une répartition : le total (s'il n'est pas masqué) et les parts montrées.
type Seen = (Option<u64>, BTreeMap<usize, u64>);

/// Toutes les répartitions de quatre parts de 0 à 11 : quelqu'un qui voit le total et les parts montrées, et qui connaît
/// la règle de masquage, hésite toujours entre deux valeurs au moins pour chaque part masquée de 1 à 4.
#[test]
fn ac_p2_t6b_hidden_part_never_deduced_from_total() {
    const TOP: u64 = 12;
    let mut possible: BTreeMap<Seen, Vec<[u64; 4]>> = BTreeMap::new();
    for n in 0..TOP.pow(4) {
        let cells = [n % TOP, n / TOP % TOP, n / TOP.pow(2) % TOP, n / TOP.pow(3)];
        let named: BTreeMap<usize, u64> = cells.into_iter().enumerate().filter(|(_, n)| *n > 0).collect();
        possible.entry((count(cells.iter().sum()), parts(&named))).or_default().push(cells);
    }
    for ((total, visible), cells) in possible {
        for i in (0..4).filter(|i| !visible.contains_key(i)) {
            let values: BTreeSet<u64> = cells.iter().map(|c| c[i]).collect();
            assert!(
                values.len() > 1 || values.contains(&0),
                "total {total:?}, montrées {visible:?} : la part {i} vaut {values:?}"
            );
        }
    }
}

/// 12 emails et 3 formulaires : montrer 12 à côté du total 15 donnerait 3. Les deux sont masqués.
#[test]
fn ac_p2_t6b_neighbour_hidden_when_subtraction_would_tell() {
    let of = |cells: &[(Channel, u64)]| parts(&cells.iter().copied().collect());
    assert_eq!(of(&[(Channel::Email, 12), (Channel::Widget, 3)]), BTreeMap::new());
    assert_eq!(
        of(&[(Channel::Email, 40), (Channel::Widget, 9), (Channel::Bot, 2)]),
        BTreeMap::from([(Channel::Email, 40)]),
        "le voisin le plus petit seulement"
    );
    assert_eq!(
        of(&[(Channel::Email, 40), (Channel::Widget, 3), (Channel::Bot, 2)]),
        BTreeMap::from([(Channel::Email, 40)]),
        "un reste de 5 pour deux parts n'en donne aucune"
    );
    let all = BTreeMap::from([(Channel::Email, 40), (Channel::Widget, 9)]);
    assert_eq!(parts(&all), all, "rien à protéger");
}

/// Un chiffre d'une semaine est masqué de la même façon sur 4 et sur 13 semaines : changer de période n'apprend rien.
#[test]
fn ac_p2_t6b_same_mask_whatever_the_period() -> TestResult {
    let mut all = Vec::new();
    for day in 0..70_i64 {
        for n in 0..(day % 5) {
            let mut f = facts(MONDAY - day * DAY)?;
            f.language = Some(if n == 0 { "ar" } else { "fr" }.into());
            all.push(f);
        }
    }
    let end = at(MONDAY + 7 * DAY)?;
    let before = |period: &Period| -> Vec<WeekCount> {
        let mut weeks: BTreeMap<Week, u64> = BTreeMap::new();
        for f in all.iter().filter(|f| f.opened.as_unix_micros() < period.start_micros()) {
            *weeks.entry(Week::containing(f.opened)).or_default() += 1;
        }
        weeks.into_iter().map(|(week, count)| WeekCount { week, count }).collect()
    };
    let read = |weeks| -> TestResult<_> {
        let period = Period::ending_before(end, weeks)?;
        let figures = weekly(&period, &all, &before(&period), &[], &SlaPolicy::default());
        Ok(figures.iter().map(shown).collect::<Vec<_>>())
    };
    let (four, thirteen) = (read(4)?, read(13)?);
    assert_eq!(Some(four.as_slice()), thirteen.get(9..));
    Ok(())
}

/// La tendance ne se calcule que sur des semaines toutes montrées : sinon elle rendrait une semaine masquée.
#[test]
fn ac_p2_t6b_trend_only_from_shown_weeks() -> TestResult {
    let period = one_week()?;
    let six: Vec<ConversationFacts> = (0..6).map(|h| facts(MONDAY + h * HOUR)).collect::<Result<_, _>>()?;
    let trend = |counts: [u64; 13]| -> TestResult<Option<i64>> {
        let mut before = Vec::new();
        for (i, count) in (1..).zip(counts) {
            before.push(WeekCount { week: Week::containing(at(MONDAY - i * 7 * DAY)?), count });
        }
        let figures = weekly(&period, &six, &before, &[], &SlaPolicy::default());
        Ok(figures.first().and_then(|w| shown(w).trend))
    };
    let mut counts = [9; 13];
    assert_eq!(trend(counts)?, Some(-3));
    counts[4] = 5;
    assert_eq!(trend(counts)?, Some(-3), "6 − 113 / 13 = −2,7");
    counts[4] = 4;
    assert_eq!(trend(counts)?, None);
    Ok(())
}

/// Une médiane de moins de 5 délais est presque le délai d'une seule demande : masquée.
#[test]
fn ac_p2_t6b_delays_hidden_under_five() -> TestResult {
    let period = one_week()?;
    let week = |n: i64| -> TestResult<_> {
        let all: Vec<ConversationFacts> = (1..=n).map(answered).collect::<Result<_, _>>()?;
        let figures = weekly(&period, &all, &[], &[], &SlaPolicy::default());
        Ok(shown(figures.first().ok_or("une semaine")?))
    };
    let four = week(4)?;
    assert_eq!((four.resolution.count, four.resolution.median, four.resolution.p90), (None, None, None));
    assert_eq!((four.resolution.within_target, four.reopened), (None, None));
    let five = week(5)?;
    let hours = Duration::from_hours;
    assert_eq!((five.resolution.count, five.resolution.median), (Some(5), Some(hours(3))));
    assert_eq!((five.first_response.p90, five.first_response.within_target), (Some(hours(5)), None));
    let many = week(25)?;
    assert_eq!(many.resolution.within_target, Some(Share::AtLeast(84)));
    assert_eq!(many.reopened, Some(Share::AtMost(16)));
    Ok(())
}

/// F-SLA-1 : l'objectif est celui de la priorité de chaque demande, lu dans la politique réglable.
#[test]
fn ac_p2_t6b_targets_follow_priority_policy() -> TestResult {
    let all = [ConversationFacts { priority: Priority::Urgent, ..answered(5)? }, answered(5)?];
    let within = |policy: &SlaPolicy| -> TestResult<_> {
        let figures = weekly(&one_week()?, &all, &[], &[], policy);
        let week = figures.first().ok_or("une semaine")?;
        Ok((week.first_response.within_target, week.resolution.within_target))
    };
    assert_eq!(within(&SlaPolicy::default())?, (2, 2));
    let strict = SlaPolicy::default().with(Priority::Urgent, SlaTargets::from_hours(4, 24)?);
    assert_eq!(within(&strict)?, (1, 2));
    Ok(())
}

/// F-REPORT-1 : quatre demandes au même délai, chacune jugée à l'objectif de sa propre priorité.
#[test]
fn ac_p2_t28_each_priority_judged_by_its_own_target() -> TestResult {
    let mut all = Vec::new();
    for priority in Priority::ALL {
        all.push(ConversationFacts { priority, ..answered(5)? });
    }
    for strict in Priority::ALL {
        let policy = SlaPolicy::default().with(strict, SlaTargets::from_hours(1, 1)?);
        let figures = weekly(&one_week()?, &all, &[], &[], &policy);
        let week = figures.first().ok_or("une semaine")?;
        assert_eq!((week.first_response.within_target, week.resolution.within_target), (3, 3), "{strict:?}");
    }
    Ok(())
}

/// F-REPORT-4 : résolues par l'agent, réponses envoyées, délais médians des demandes qui lui étaient assignées. Une petite
/// part d'un collègue ne se déduit pas des résolutions de l'équipe.
#[test]
fn ac_p2_t6b_figures_by_agent() -> TestResult {
    let (a, b, c, period) = (agent(1)?, agent(2)?, agent(3)?, one_week()?);
    let mut all = Vec::new();
    for h in 1..=30 {
        all.push(resolved(a, a, h)?);
    }
    for h in 1..=8 {
        // Résolue par B, mais assignée à A : le délai est celui de A.
        all.push(resolved(b, a, 100 + h)?);
    }
    let mut replies = vec![];
    for (agent, count) in [(a, 7), (b, 4), (a, 5)] {
        replies.push(AgentReplies { agent, week: period.first(), count });
    }
    // Hors de la période : n'ajoute personne.
    let next = Week::containing(at(period.end_micros())?);
    replies.push(AgentReplies { agent: agent(4)?, week: next, count: 9 });
    let read =
        |all: &[AgentFacts], who| agents(&period, all, &replies).get(&who).and_then(|weeks| weeks.first().copied());
    let first = read(&all, a).ok_or("A")?;
    let hours = |h| Some(Duration::from_hours(h));
    assert_eq!((first.resolved, first.replies), (Some(30), Some(12)));
    assert_eq!((first.first_response, first.resolution), (hours(19), hours(19)));
    let second = read(&all, b).ok_or("B")?;
    assert_eq!(
        (second.resolved, second.replies, second.first_response, second.resolution),
        (Some(8), None, None, None)
    );
    assert_eq!(read(&all, agent(4)?), None);
    // C en résout 2 : la plus petite part montrée (B) est masquée avec elle, pour lui comme pour les autres.
    all.extend([resolved(c, c, 1)?, resolved(c, c, 2)?]);
    assert_eq!(read(&all, a).ok_or("A")?.resolved, Some(30));
    assert_eq!(read(&all, b).ok_or("B")?.resolved, None);
    assert_eq!(read(&all, c).ok_or("C")?.resolved, None);
    Ok(())
}
