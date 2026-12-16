//! How fast one CPU is, next to the reference machine's. The same build
//! should be worth the same wherever it is built.

use std::{collections::BTreeMap, hint::black_box, time::Instant};

/// What `work` takes on the reference machine, an AMD Ryzen 7 7840U. It
/// was measured there four times, and came to between 44 and 48 ms.
const REFERENCE_SECONDS: f64 = 0.046;

/// The best of a few tries is the one that was least disturbed.
const TRIES: usize = 5;

/// How many keys `work` sorts through.
const KEYS: u64 = 400_000;

/// CPU-seconds of the reference machine in one of this machine's.
pub fn measure() -> f64 {
    let best = (0..TRIES)
        .map(|_| {
            let started = Instant::now();
            black_box(work(black_box(KEYS)));
            started.elapsed().as_secs_f64()
        })
        .fold(f64::INFINITY, f64::min);
    REFERENCE_SECONDS / best
}

/// Pointers, branches and small copies, as in a compiler. Hashing or
/// floating point would measure an instruction that one CPU has and the
/// next has not.
fn work(keys: u64) -> u64 {
    let mut tree = BTreeMap::new();
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for index in 0..keys {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        tree.insert(state, index);
    }
    tree.into_iter()
        .fold(0, |sum, (key, index)| sum ^ key.rotate_left(index as u32))
}
