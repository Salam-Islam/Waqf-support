//! P0-T2c : `FakeClock` et `SeededRng`.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use domain::ports::{Clock, Rng};
use domain::{Timestamp, TimestampError, limits};
use proptest::prelude::*;
use testkit::{FakeClock, SeededRng};

#[test]
fn ac_p0_t2_fake_clock_starts_where_told_and_advances() {
    let at = |micros: i64| Timestamp::from_unix_micros(micros).expect("dans les bornes");
    let clock = FakeClock::new(at(1_000));
    assert_eq!(clock.now(), at(1_000));
    assert_eq!(clock.advance(Duration::from_secs(2)), Ok(at(2_001_000)));
    assert_eq!(clock.now(), at(2_001_000));
    clock.set(at(5));
    assert_eq!(clock.now(), at(5));
    assert_eq!(clock.advance(Duration::ZERO), Ok(at(5)));
}

#[test]
fn ac_p0_t2_fake_clock_never_leaves_bounds() {
    let at = |micros: i64| Timestamp::from_unix_micros(micros).expect("dans les bornes");
    let max = at(limits::TIMESTAMP_MAX_UNIX_MICROS);
    let clock = FakeClock::new(max);
    assert_eq!(clock.advance(Duration::from_micros(1)), Err(TimestampError::OutOfRange));
    assert_eq!(clock.now(), max, "l'heure ne change pas quand l'avance est refusée");
    assert_eq!(clock.advance(Duration::MAX), Err(TimestampError::OutOfRange));
    assert_eq!(clock.now(), max);
}

#[test]
fn ac_p0_t2_fake_clock_is_shared_between_threads() {
    let at = |micros: i64| Timestamp::from_unix_micros(micros).expect("dans les bornes");
    let clock = Arc::new(FakeClock::new(at(0)));
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let clock = Arc::clone(&clock);
            thread::spawn(move || {
                for _ in 0..250 {
                    let _ = clock.advance(Duration::from_micros(1));
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("le thread ne doit pas paniquer");
    }
    assert_eq!(clock.now(), at(1_000), "aucune avance perdue");
    let dynamic: &dyn Clock = &*clock;
    assert_eq!(dynamic.now(), at(1_000));
}

#[test]
fn ac_p0_t2_seeded_rng_matches_reference_vectors() {
    // Valeurs de référence de SplitMix64 (G. L. Steele, D. Lea, C. H. Flood ; version de S. Vigna), graine 1234567 puis 0.
    let mut rng = SeededRng::new(1_234_567);
    let got: Vec<u64> = (0..5).map(|_| rng.next_u64()).collect();
    assert_eq!(
        got,
        [
            6_457_827_717_110_365_317,
            3_203_168_211_198_807_973,
            9_817_491_932_198_370_423,
            4_593_380_528_125_082_431,
            16_408_922_859_458_223_821
        ]
    );
    let mut zero = SeededRng::new(0);
    let got: Vec<u64> = (0..3).map(|_| zero.next_u64()).collect();
    assert_eq!(got, [16_294_208_416_658_607_535, 7_960_286_522_194_355_700, 487_617_019_471_545_679]);
}

proptest! {
    #[test]
    fn prop_seeded_rng_deterministic(seed in any::<u64>()) {
        let (mut a, mut b) = (SeededRng::new(seed), SeededRng::new(seed));
        for _ in 0..64 {
            prop_assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn prop_seeded_rng_different_seeds_differ(a in any::<u64>(), b in any::<u64>()) {
        prop_assume!(a != b);
        let (mut x, mut y) = (SeededRng::new(a), SeededRng::new(b));
        let (xs, ys): (Vec<u64>, Vec<u64>) = (0..8).map(|_| (x.next_u64(), y.next_u64())).unzip();
        prop_assert_ne!(xs, ys);
    }
}
