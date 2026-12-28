//! P5-T8b (F-BOT-10, BOT §11) : ce que les compteurs du bot laissent voir. Nombres inventés.

use std::collections::{BTreeMap, BTreeSet};

use domain::Timestamp;
use domain::bot::Label;
use domain::bot::count::Event::{self, Listed, Next, Shown, Solved, Team};
use domain::bot::figures::{
    Begun, Count, Ends, Exit, Figures, Origin, Release, Totals, Visits, Watched, Week, Why, begun, entries,
    numbered_as_draft, same_numbering, to_watch, visits,
};
use domain::bot::graph::{Block, BlockId, BlockKind, Channel, Flow, FlowId, FlowKind, Graph, Trigger};
use domain::report_mask::Share;
use proptest::prelude::*;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ANSWER: &[Event] = &[Shown, Next, Solved, Team];
const BUTTONS: &[Event] = &[Shown, Next, Team];
const LIST: &[Event] = &[Shown, Next, Team, Listed];

fn id(n: u32) -> R<BlockId> {
    Ok(BlockId::new(n)?)
}

/// Les compteurs du bloc 1.
fn totals(counts: &[(Event, u64)]) -> R<Totals> {
    let block = id(1)?;
    let count = |(event, count): &(Event, u64)| Count { block, event: *event, count: *count, capped: false };
    Ok(Totals::of(block, &counts.iter().map(count).collect::<Vec<_>>()))
}

fn shown(counts: &[(Event, u64)], possible: &[Event]) -> R<Figures> {
    Ok(totals(counts)?.shown(possible, 0))
}

/// Chaque écran vu a une seule issue ; ce qui n'en a pas est un départ.
#[test]
fn ac_p5_t8_exits_add_up_to_the_visits() -> R {
    let figures = shown(&[(Shown, 100), (Next, 30), (Solved, 40), (Team, 10)], ANSWER)?;
    assert_eq!(figures.seen, Some(100));
    let exits = [(Exit::Next, Some(30)), (Exit::Done, Some(40)), (Exit::Team, Some(10)), (Exit::Left, Some(20))];
    assert_eq!(figures.exits, BTreeMap::from(exits));
    assert_eq!(figures.left, Some(Share::Exact(20)));
    // Une idée rangée finit la visite comme « C'est réglé ».
    let list = shown(&[(Shown, 50), (Listed, 25), (Next, 10), (Team, 5)], LIST)?;
    assert_eq!(list.exits.get(&Exit::Done), Some(&Some(25)));
    // Ce que l'écran n'offre pas n'est pas « moins de 5 » : la case n'existe pas.
    assert_eq!(shown(&[(Shown, 50)], BUTTONS)?.exits.get(&Exit::Done), None);
    Ok(())
}

/// AC-BOT-8 : « moins de 5 » sous 5, et rien ne se retrouve par soustraction.
#[test]
fn ac_p5_t8_small_figures_are_masked() -> R {
    let few = shown(&[(Shown, 4), (Next, 4)], BUTTONS)?;
    assert_eq!((few.seen, few.left), (None, None));
    assert!(few.exits.values().all(Option::is_none), "{few:?}");
    // 40 vus, 30 suites, 7 vers l'équipe, 3 partis : 3 se déduirait, 7 se masque avec lui.
    let one = shown(&[(Shown, 40), (Next, 30), (Team, 7)], BUTTONS)?;
    assert_eq!(one.exits, BTreeMap::from([(Exit::Next, Some(30)), (Exit::Team, None), (Exit::Left, None)]));
    assert_eq!(one.left, None, "la part dirait le nombre masqué");
    let under = shown(&[(Shown, 19), (Next, 9)], BUTTONS)?;
    assert_eq!((under.exits.get(&Exit::Left), under.left), (Some(&Some(10)), None), "aucun pourcentage sous 20");
    let block = totals(&[(Shown, 40)])?;
    assert_eq!([4, 5].map(|requests| block.shown(BUTTONS, requests).requests), [None, Some(5)]);
    Ok(())
}

/// Des sorties déclarées en trop (visite à cheval sur deux semaines, envoi faux) ne donnent pas de départ négatif.
#[test]
fn ac_p5_t8_more_exits_than_visits() -> R {
    let figures = shown(&[(Shown, 30), (Next, 40)], BUTTONS)?;
    assert_eq!(figures.exits.get(&Exit::Left), Some(&None));
    // Aucun écran vu : les sorties déclarées ne se montrent pas.
    assert!(shown(&[(Next, 40)], BUTTONS)?.exits.values().all(Option::is_none));
    Ok(())
}

/// Un compteur arrêté à son plafond, un seul jour, rend tout le bloc douteux ; les compteurs d'un autre bloc n'y entrent pas.
#[test]
fn ac_p5_t8_capped_counter_is_doubtful() -> R {
    let count = |block, event, capped| -> R<_> { Ok(Count { block: id(block)?, event, count: 100, capped }) };
    let counts = [count(1, Shown, false)?, count(1, Team, true)?, count(2, Shown, false)?];
    assert!(Totals::of(id(1)?, &counts).shown(BUTTONS, 0).doubtful);
    let other = Totals::of(id(2)?, &counts).shown(BUTTONS, 0);
    assert_eq!((other.doubtful, other.seen), (false, Some(100)));
    Ok(())
}

/// À regarder : les écrans que l'on quitte sans répondre, les réponses qui finissent chez l'équipe, le plus grand nombre d'abord.
#[test]
fn ac_p5_t8_what_to_look_at_first() -> R {
    let screen = |block, possible, counts: &[(Event, u64)]| -> R<_> { Ok((id(block)?, totals(counts)?, possible)) };
    let mut capped = totals(&[(Shown, 900)])?;
    capped.doubtful = true;
    let screens = [
        screen(1, BUTTONS, &[(Shown, 100), (Next, 60)])?,
        // Lue, puis partie sans rien toucher : une réponse a pu suffire.
        screen(2, ANSWER, &[(Shown, 100), (Solved, 10)])?,
        screen(3, ANSWER, &[(Shown, 100), (Team, 50)])?,
        // Trop peu de visites, part trop faible, douteux.
        screen(4, BUTTONS, &[(Shown, 19)])?,
        screen(5, BUTTONS, &[(Shown, 100), (Next, 81)])?,
        (id(6)?, capped, BUTTONS),
        // Juste assez.
        screen(7, BUTTONS, &[(Shown, 25), (Next, 20)])?,
        screen(8, LIST, &[(Shown, 100), (Listed, 60)])?,
        // Un cinquième, mais « moins de 5 ».
        screen(9, BUTTONS, &[(Shown, 20), (Next, 16)])?,
    ];
    let watched = |block, why, count| -> R<_> { Ok(Watched { block: id(block)?, why, count: Some(count) }) };
    let wanted =
        [watched(3, Why::Team, 50)?, watched(1, Why::Left, 40)?, watched(8, Why::Left, 40)?, watched(7, Why::Left, 5)?];
    assert_eq!(to_watch(&screens), wanted);
    let many: Vec<_> = (1..=6).map(|n| screen(n, BUTTONS, &[(Shown, 100)])).collect::<R<_>>()?;
    assert_eq!(to_watch(&many).len(), domain::limits::BOT_WATCH_MAX);
    Ok(())
}

/// Un nombre que le tableau masque ne se lit pas dans « À regarder » : 100 vus, 75 suites et 22 départs diraient 3 vers le formulaire.
#[test]
fn ac_p5_t8_watch_list_keeps_the_mask() -> R {
    let left = totals(&[(Shown, 100), (Next, 75), (Team, 3)])?;
    let team = totals(&[(Shown, 100), (Next, 40), (Solved, 38), (Team, 20)])?;
    let watched = to_watch(&[(id(1)?, left, BUTTONS), (id(2)?, team, ANSWER)]);
    let wanted = [(1, Why::Left), (2, Why::Team)].map(|(block, why)| (block, why, None));
    assert_eq!(watched.iter().map(|w| (w.block.get(), w.why, w.count)).collect::<Vec<_>>(), wanted);
    Ok(())
}

fn at(day: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(day * 86_400_000_000)?)
}

/// Une version par jour, à partir du jour 1 ; la lettre dit son contenu.
fn releases(list: &[(Origin, u8)]) -> R<Vec<Release>> {
    let release = |(day, (origin, content)): (i64, &(Origin, u8))| {
        Ok(Release { number: day, origin: *origin, content: [*content; 32], at: at(day)? })
    };
    (1..).zip(list).map(release).collect()
}

/// Un import numérote les blocs à sa façon : les compteurs d'avant désignent d'autres blocs, et ne s'ajoutent pas aux nouveaux.
#[test]
fn ac_p5_t8_import_starts_new_figures() -> R {
    use Origin::{First, Fix, Publish, Rollback};
    let same = |list: &[(Origin, u8)], imports: &[i64]| -> R<BTreeSet<i64>> {
        let imports = imports.iter().map(|day| at(*day)).collect::<R<Vec<_>>>()?;
        Ok(same_numbering(&releases(list)?, &imports))
    };
    let set = |numbers: &[i64]| BTreeSet::from_iter(numbers.iter().copied());
    assert_eq!(same(&[], &[])?, set(&[]));
    // Sans import depuis la première version, tout s'ajoute.
    assert_eq!(same(&[(First, 1), (Publish, 2), (Fix, 3), (Publish, 4)], &[0])?, set(&[1, 2, 3, 4]));
    // Importé le jour 2, mis en ligne le jour 4 ; la correction du jour 3 part encore de l'ancien bot.
    let list = [(First, 1), (Publish, 2), (Fix, 3), (Publish, 4), (Fix, 5)];
    assert_eq!(same(&list, &[2])?, set(&[2, 3, 4, 5]), "l'import du jour 2 est dans la version du jour 2");
    let after = Timestamp::from_unix_micros(at(2)?.as_unix_micros() + 1)?;
    assert_eq!(same_numbering(&releases(&list)?, &[after]), set(&[4, 5]));
    assert_eq!(same_numbering(&releases(&list[..3])?, &[after]), set(&[1, 2, 3]), "pas encore en ligne");
    // Revenir à une version d'avant l'import revient à ses numéros ; la mise en ligne suivante reprend ceux de l'import.
    let back = [(First, 1), (Publish, 2), (Publish, 3), (Rollback, 1)];
    let import = Timestamp::from_unix_micros(at(2)?.as_unix_micros() + 1)?;
    assert_eq!(same_numbering(&releases(&back)?, &[import]), set(&[1, 2, 4]));
    let again = [(First, 1), (Publish, 2), (Publish, 3), (Rollback, 1), (Publish, 5)];
    assert_eq!(same_numbering(&releases(&again)?, &[import]), set(&[3, 5]));
    // Le fichier exporté d'une version, réimporté tel quel, a les mêmes numéros.
    assert_eq!(same_numbering(&releases(&[(First, 1), (Publish, 2), (Publish, 1)])?, &[import]), set(&[1, 2, 3]));
    Ok(())
}

/// Une semaine : [commencées, terminées, vers le formulaire].
fn week([begun, done, team]: [u64; 3]) -> R<Week> {
    let count = |block, event, count| -> R<_> { Ok(Count { block: id(block)?, event, count, capped: false }) };
    // Les écrans vus au milieu d'une visite n'en commencent pas une.
    let counts = vec![count(2, Shown, 900)?, count(1, Next, 900)?, count(2, Solved, done)?, count(2, Team, team)?];
    Ok(Week { begun, counts })
}

fn ends(cells: [u64; 4]) -> Ends {
    let [seen, done, team, left] = cells.map(|n| (n > 0).then_some(n));
    Ends { seen, done, team, left, doubtful: false }
}

/// Lignes puis total, comme à l'écran.
fn rows(told: &Visits) -> Vec<[Option<u64>; 4]> {
    told.weeks.iter().chain([&told.total]).map(|e| [e.seen, e.done, e.team, e.left]).collect()
}

/// Une visite commence au premier écran, et finit d'une seule façon.
#[test]
fn ac_p5_t8_visits_by_week() -> R {
    let mut weeks = vec![week([100, 40, 30])?, week([50, 20, 10])?];
    let listed = Count { block: id(2)?, event: Listed, count: 5, capped: true };
    weeks.push(Week { begun: 0, counts: vec![listed] });
    let told = visits(&weeks, true);
    assert_eq!(told.weeks.first(), Some(&ends([100, 40, 30, 30])));
    assert_eq!(told.weeks.get(1), Some(&ends([50, 20, 10, 20])));
    assert_eq!(told.weeks.get(2), Some(&Ends { doubtful: true, ..ends([0, 5, 0, 0]) }), "la semaine plafonnée le dit");
    assert_eq!(told.total, Ends { doubtful: true, ..ends([150, 65, 40, 50]) });
    Ok(())
}

/// Un petit nombre ne se retrouve ni par le total de sa semaine, ni par celui de la période.
#[test]
fn ac_p5_t8_no_line_gives_a_masked_number() -> R {
    // 3 visites vers le formulaire la deuxième semaine, et aucune autre petite case.
    let told = visits(&[week([100, 40, 30])?, week([60, 40, 3])?, week([90, 30, 20])?], true);
    assert_eq!(
        rows(&told).get(1),
        Some(&[Some(60), Some(40), None, None]),
        "la plus petite de sa ligne se masque avec elle"
    );
    assert_eq!(told.total.seen, Some(250));
    // La semaine à zéro se lit dans sa ligne : elle ne couvre pas le 1 de la suivante.
    let told = visits(&[week([88, 10, 12])?, week([90, 6, 7])?, week([67, 8, 0])?, week([120, 0, 1])?], true);
    let team: Vec<_> = rows(&told).iter().map(|[_, _, team, _]| *team).collect();
    assert_eq!(team, [Some(12), None, None, None, Some(20)]);
    // Un 7 masqué à côté d'un zéro reste trop peu caché : il dirait le 3 de sa semaine.
    let told = visits(&[week([60, 7, 3])?, week([100, 0, 20])?, week([100, 30, 40])?], true);
    let done: Vec<_> = rows(&told).iter().map(|[_, done, ..]| *done).collect();
    assert_eq!(done, [None, None, None, Some(37)]);
    // Un zéro seul n'apprend rien d'un petit nombre : ses voisines restent.
    let none = visits(&[week([100, 70, 30])?, week([50, 20, 30])?], true);
    assert_eq!(none.total, ends([150, 90, 60, 0]));
    // Rien que des petits nombres.
    assert_eq!(visits(&[week([3, 1, 1])?], true).total, Ends::default());
    Ok(())
}

/// Un bot qui n'offre pas de terminer : cette mesure est sans objet, et ne peut pas en couvrir une autre.
#[test]
fn ac_p5_t8_no_way_to_end_hides_nothing() -> R {
    let told = visits(&[week([100, 0, 3])?], false);
    assert!(!told.ending);
    assert_eq!(told.total, ends([100, 0, 0, 0]), "97 parties diraient 3 au formulaire");
    assert!(visits(&[week([100, 9, 30])?], false).ending, "une version passée l'offrait");
    assert!(visits(&[week([100, 0, 30])?], true).ending);
    Ok(())
}

proptest! {
    /// Une case masquée se calcule si et seulement si, dans le graphe des lignes et des colonnes reliées par les cases masquées, elle est
    /// le seul passage entre les deux siennes. Aucune case de 1 à 4 ne l'est.
    #[test]
    fn ac_p5_t8_no_small_number_can_be_worked_out(
        weeks in prop::collection::vec((0_u64..40, 0_u64..12, 0_u64..12), 1..14),
        ending in any::<bool>(),
    ) {
        let begun = |(left, done, team): &(u64, u64, u64)| [left + done + team, *done, *team];
        let weeks = weeks.iter().map(|cells| week(begun(cells))).collect::<R<Vec<_>>>();
        let weeks = weeks.map_err(|e| TestCaseError::fail(e.to_string()))?;
        let told = visits(&weeks, ending);
        let mut real: Vec<[u64; 4]> = weeks.iter().map(|week| {
            let of = |event| week.counts.iter().filter(|c| c.event == event).map(|c| c.count).sum::<u64>();
            [week.begun, of(Solved), of(Team), week.begun - of(Solved) - of(Team)]
        }).collect();
        real.push([0, 1, 2, 3].map(|column| real.iter().map(|row| row[column]).sum()));
        let shown = rows(&told);
        let columns: Vec<usize> = (0..4).filter(|column| told.ending || *column != 1).collect();
        let hidden: Vec<(usize, usize)> = (0..real.len())
            .flat_map(|row| columns.iter().map(move |column| (row, *column)))
            .filter(|(row, column)| shown[*row][*column].is_none())
            .collect();
        for cell in &hidden {
            // De sa ligne, atteindre sa colonne sans passer par elle.
            let (mut lines, mut across) = (vec![cell.0], Vec::new());
            for _ in 0..hidden.len() {
                for (row, column) in hidden.iter().filter(|other| *other != cell) {
                    if lines.contains(row) && !across.contains(column) { across.push(*column); }
                    if across.contains(column) && !lines.contains(row) { lines.push(*row); }
                }
            }
            let n = real[cell.0][cell.1];
            prop_assert!(across.contains(&cell.1) || n == 0 || n >= 5, "{n} en {cell:?} : {shown:?}");
        }
    }
}

/// Une visite commence au premier écran, même quand le parcours commence par un sous-parcours.
#[test]
fn ac_p5_t8_visits_begin_in_a_sub_flow() -> R {
    let block = |n, kind| -> R<_> { Ok(Block { id: id(n)?, kind }) };
    let to = |n| -> R<_> { Ok(Some(id(n)?)) };
    let flow = |n, kind, blocks| -> R<_> { Ok(Flow { id: FlowId::new(n)?, name: Label::parse("P")?, kind, blocks }) };
    let site = || {
        let channels = [Channel::Site].into();
        FlowKind::Main(Trigger { channels, locales: Vec::new(), paths: Vec::new() })
    };
    let graph = Graph::new(vec![
        flow(1, site(), vec![block(1, BlockKind::Start { next: to(2)? })?, block(2, BlockKind::Team)?])?,
        flow(
            2,
            FlowKind::Default,
            vec![
                block(3, BlockKind::Start { next: to(4)? })?,
                block(4, BlockKind::GoTo { flow: FlowId::new(3)?, exits: vec![to(5)?] })?,
                block(5, BlockKind::Team)?,
            ],
        )?,
        flow(
            3,
            FlowKind::Sub { exits: vec![Label::parse("Fini")?] },
            vec![block(6, BlockKind::Start { next: to(7)? })?, block(7, BlockKind::Team)?],
        )?,
    ])?;
    assert_eq!(entries(&graph), BTreeMap::from([(FlowId::new(1)?, id(2)?), (FlowId::new(2)?, id(7)?)]));
    Ok(())
}

/// Un import renumérote les blocs en préparation : les compteurs d'avant ne sont plus les leurs, jusqu'à la mise en ligne.
#[test]
fn ac_p5_t8_draft_keeps_its_figures_until_an_import() -> R {
    use Origin::{First, Publish, Rollback};
    let set = |numbers: &[i64]| BTreeSet::from_iter(numbers.iter().copied());
    let online = releases(&[(First, 1), (Publish, 2)])?;
    assert_eq!(numbered_as_draft(&online, &[], at(9)?), set(&[1, 2]));
    assert_eq!(numbered_as_draft(&online, &[at(5)?], at(9)?), set(&[]), "importé depuis");
    assert_eq!(numbered_as_draft(&online, &[at(2)?], at(9)?), set(&[2]), "importé, puis mis en ligne");
    // Le public est revenu à la version 1 ; ce qui est en préparation suit toujours la 2.
    let back = releases(&[(First, 1), (Publish, 2), (Rollback, 1)])?;
    assert_eq!(numbered_as_draft(&back, &[at(2)?], at(9)?), set(&[2]));
    assert_eq!(numbered_as_draft(&[], &[], at(9)?), set(&[]));
    Ok(())
}

/// Le nombre d'un parcours ne se retrouve pas par le total du bot et les autres parcours.
#[test]
fn ac_p5_t8_visits_of_each_flow_are_masked() -> R {
    let told = |counts: &[(u32, u64, bool)]| -> R<Vec<(Option<u64>, bool)>> {
        let flows =
            counts.iter().map(|(n, count, capped)| Ok((FlowId::new(*n)?, Begun { count: *count, capped: *capped })));
        Ok(begun(&flows.collect::<R<_>>()?).into_values().collect())
    };
    assert_eq!(told(&[(1, 40, false), (2, 12, true)])?, [(Some(40), false), (Some(12), true)]);
    assert_eq!(
        told(&[(1, 40, false), (2, 3, false), (3, 12, false)])?,
        [(Some(40), false), (None, false), (None, false)]
    );
    assert_eq!(told(&[(1, 0, false)])?, [(None, false)]);
    Ok(())
}
