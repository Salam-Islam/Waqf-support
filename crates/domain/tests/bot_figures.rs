//! P5-T8b (F-BOT-10, BOT §11) : ce que les compteurs du bot laissent voir. Nombres inventés.

use std::collections::{BTreeMap, BTreeSet};

use domain::Timestamp;
use domain::bot::count::Event::{self, Listed, Next, Shown, Solved, Team};
use domain::bot::figures::{
    Count, Ends, Exit, Figures, Origin, Release, Totals, Watched, Why, same_numbering, to_watch, visits,
};
use domain::bot::graph::BlockId;
use domain::report_mask::Share;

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

/// Une semaine : [commencées au bloc 1, terminées, vers le formulaire].
fn week([seen, done, team]: [u64; 3]) -> R<Vec<Count>> {
    let count = |block, event, count| -> R<_> { Ok(Count { block: id(block)?, event, count, capped: false }) };
    // Le bloc 2 est vu au milieu d'une visite : il n'en commence pas une.
    Ok(vec![
        count(1, Shown, seen)?,
        count(2, Shown, 900)?,
        count(1, Next, 900)?,
        count(2, Solved, done)?,
        count(2, Team, team)?,
    ])
}

fn ends(cells: [u64; 4]) -> Ends {
    let [seen, done, team, left] = cells.map(|n| (n > 0).then_some(n));
    Ends { seen, done, team, left }
}

/// Une visite commence au premier écran, et finit d'une seule façon.
#[test]
fn ac_p5_t8_visits_by_week() -> R {
    let mut weeks = vec![week([100, 40, 30])?, week([50, 20, 10])?];
    weeks.push(vec![Count { block: id(2)?, event: Listed, count: 5, capped: false }]);
    let told = visits(&[id(1)?], &weeks);
    assert_eq!(told.weeks.first(), Some(&ends([100, 40, 30, 30])));
    assert_eq!(told.weeks.get(1), Some(&ends([50, 20, 10, 20])));
    assert_eq!((told.total, told.doubtful), (ends([150, 65, 40, 50]), false));
    if let Some(count) = weeks.last_mut().and_then(|week| week.last_mut()) {
        count.capped = true;
    }
    assert!(visits(&[id(1)?], &weeks).doubtful);
    Ok(())
}

/// Aucun petit nombre ne se retrouve par le total de sa semaine, ni par celui de la période.
#[test]
fn ac_p5_t8_no_line_gives_a_masked_number() -> R {
    // 3 visites vers le formulaire la deuxième semaine, et aucune autre petite case.
    let told = visits(&[id(1)?], &[week([100, 40, 30])?, week([60, 40, 3])?, week([90, 30, 20])?]);
    let rows: Vec<[Option<u64>; 4]> =
        told.weeks.iter().chain([&told.total]).map(|e| [e.seen, e.done, e.team, e.left]).collect();
    assert_eq!(rows.get(1), Some(&[Some(60), Some(40), None, None]), "la plus petite de sa ligne se masque avec elle");
    let hidden = |cells: Vec<Option<u64>>| cells.iter().filter(|n| n.is_none()).count();
    for row in &rows {
        assert_ne!(hidden(row.to_vec()), 1, "{rows:?}");
    }
    for column in 0..4 {
        assert_ne!(hidden(rows.iter().filter_map(|row| row.get(column).copied()).collect()), 1, "{rows:?}");
    }
    assert_eq!(told.total.seen, Some(250));
    // Une case vide n'apprend rien : ses voisines restent.
    let none = visits(&[id(1)?], &[week([100, 70, 30])?, week([50, 20, 30])?]);
    assert_eq!(none.total, ends([150, 90, 60, 0]));
    // Rien que des petits nombres.
    assert_eq!(visits(&[id(1)?], &[week([3, 1, 1])?]).total, Ends::default());
    Ok(())
}
