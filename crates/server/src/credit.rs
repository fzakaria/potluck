//! What a member's help is worth.
//!
//! Credit is counted in CPU-seconds of one reference machine: what a
//! worker spent, times that worker's speed. It fades, so that a pile
//! earned last winter does not outrank somebody who helps today.

/// Credit and debt both halve in this many seconds: a week.
const HALF_LIFE: f64 = 7.0 * 24.0 * 3600.0;

/// What an idle CPU earns, next to one that builds. Less than one,
/// because waiting costs the owner less, and well above nothing, because
/// a machine that is there when somebody needs it is the point of a pool.
const STANDBY_RATE: f64 = 0.1;

/// What is left of a balance after some seconds.
pub fn fade(balance: f64, seconds: i64) -> f64 {
    balance * 0.5_f64.powf(seconds.max(0) as f64 / HALF_LIFE)
}

/// What a finished build was worth. The worker reports the numbers, and
/// a worker with a broken clock should not break the ledger.
pub fn build(cpu_seconds: f64, speed: f64) -> f64 {
    let worth = cpu_seconds * speed;
    if worth.is_finite() {
        worth.max(0.0)
    } else {
        0.0
    }
}

/// What a machine earned by being ready for some seconds with some of
/// its slots free.
pub fn standby(cpus: f64, speed: f64, free: u32, slots: u32, seconds: f64) -> f64 {
    if slots == 0 {
        return 0.0;
    }

    let idle = f64::from(free) / f64::from(slots);
    build(cpus * idle * seconds, speed) * STANDBY_RATE
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 3600;

    // A week halves credit and debt alike, and a clock that went back
    // changes nothing.
    #[test]
    fn a_balance_halves_every_week() {
        assert!((fade(100.0, 7 * DAY) - 50.0).abs() < 1e-9);
        assert!((fade(-100.0, 14 * DAY) + 25.0).abs() < 1e-9);
        assert_eq!(fade(100.0, -DAY), 100.0);
    }

    // The same build is worth the same on a fast machine and on one
    // sixteen times slower, and nonsense is worth nothing.
    #[test]
    fn a_build_is_worth_the_same_anywhere() {
        assert_eq!(build(10.0, 1.0), build(160.0, 1.0 / 16.0));
        assert_eq!(build(f64::NAN, 1.0), 0.0);
        assert_eq!(build(-5.0, 1.0), 0.0);
    }

    // An idle server earns by its size, so more than a small old one, and
    // only for the part of it that is free.
    #[test]
    fn standby_pays_by_free_capacity() {
        let server = standby(256.0, 1.0, 8, 8, 3600.0);
        let old = standby(2.0, 1.0 / 16.0, 1, 1, 3600.0);

        assert!((server / old - 2048.0).abs() < 1e-6);
        assert!((standby(256.0, 1.0, 4, 8, 3600.0) - server / 2.0).abs() < 1e-6);
        assert_eq!(standby(256.0, 1.0, 0, 8, 3600.0), 0.0);
        assert_eq!(standby(4.0, 1.0, 0, 0, 3600.0), 0.0);
    }
}
