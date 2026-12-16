//! How fast one CPU is, next to the reference machine's. The same build
//! should be worth the same wherever it is built.
//!
//! Other programs get in the way of a measurement. CPU time leaves out
//! the waiting, but a shared cache and a lower clock still make the CPU
//! look slower than it is. A worker therefore measures again now and then,
//! and goes by its best.

use std::{collections::BTreeMap, hint::black_box};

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
            cpu_seconds(|| {
                black_box(work(black_box(KEYS)));
            })
        })
        .fold(f64::INFINITY, f64::min);
    REFERENCE_SECONDS / best
}

/// Keep the better of two measurements. Says whether that is the new one.
pub fn raise(speed: &mut f64, measured: f64) -> bool {
    let better = measured > *speed;
    if better {
        *speed = measured;
    }
    better
}

/// The CPU time that this thread spends on `act`.
fn cpu_seconds(act: impl FnOnce()) -> f64 {
    let before = thread_seconds();
    act();
    thread_seconds() - before
}

fn thread_seconds() -> f64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the pointer is to a live value of the right type. The clock
    // is there on every Linux, so the call cannot fail.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    time.tv_sec as f64 + time.tv_nsec as f64 / 1e9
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

#[cfg(test)]
mod tests {
    use std::{thread, time::Duration};

    use super::*;

    // A busy machine makes the measurement wait for a CPU. Waiting must
    // not count, and sleeping stands in for it here.
    #[test]
    fn waiting_does_not_count() {
        let waited = Duration::from_millis(200);
        let spent = cpu_seconds(|| thread::sleep(waited));
        assert!(spent < waited.as_secs_f64() / 4.0, "{spent} s");
    }

    // Load can only make a machine look slow, so of several measurements
    // the fastest is kept, and only a faster one is news.
    #[test]
    fn the_best_measurement_is_kept() {
        let mut speed = 0.3;
        assert!(raise(&mut speed, 1.1));
        assert!(!raise(&mut speed, 0.4));
        assert_eq!(speed, 1.1);
    }
}
