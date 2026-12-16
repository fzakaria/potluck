//! Who builds what. Pure functions over a picture of the pool, so that
//! the rules can be tested without a pool.
//!
//! nix-daemon asks about a waiting build again every five seconds. The
//! coordinator therefore has no queue of its own to hand out from: it
//! remembers who asked lately, deals every free slot to the ones who
//! come first, and tells the one who is asking now whether a slot fell
//! to them. A slot meant for somebody else stays free until they ask.

use std::collections::{BTreeSet, HashMap};

use potluck_protocol::{Build, EndpointId};

use crate::store::{MemberId, PotluckId};

/// A connected worker, as far as placing a build goes.
#[derive(Clone)]
pub struct Worker {
    pub key: EndpointId,
    pub owner: MemberId,
    /// The potlucks this worker builds for.
    pub potlucks: BTreeSet<PotluckId>,
    pub systems: BTreeSet<String>,
    pub features: BTreeSet<String>,
    pub speed: f64,
    pub free: u32,
}

/// Somebody who asked for a build and has none yet.
#[derive(Clone)]
pub struct Want {
    pub client: EndpointId,
    pub member: MemberId,
    /// The member's potlucks, in the order they were joined.
    pub potlucks: Vec<PotluckId>,
    pub build: Build,
    /// Workers that built this derivation before. They still have the
    /// output, and answer without building.
    pub built_by: BTreeSet<EndpointId>,
    /// Counts up, so that the first to ask has the lowest.
    pub turn: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// This worker, on the account of this potluck.
    Place(EndpointId, PotluckId),
    /// Somebody could, but not now.
    Busy,
    /// Nobody could, ever.
    Nobody,
}

/// The potluck a want and a worker share, or none if the worker cannot
/// do the build.
fn fit(want: &Want, worker: &Worker) -> Option<PotluckId> {
    // Nix has already tried the machine that asks.
    if worker.key == want.client
        || !worker.systems.contains(&want.build.system)
        || !want.build.features.is_subset(&worker.features)
    {
        return None;
    }

    want.potlucks
        .iter()
        .find(|potluck| worker.potlucks.contains(potluck))
        .copied()
}

/// Decide for the want at `asking`. `credit` is a member's standing in a
/// potluck.
pub fn place(
    asking: usize,
    wants: &[Want],
    workers: &[Worker],
    credit: &HashMap<(MemberId, PotluckId), f64>,
) -> Verdict {
    let fits_anyone = |want: &Want| workers.iter().find_map(|worker| fit(want, worker));
    if fits_anyone(&wants[asking]).is_none() {
        return Verdict::Nobody;
    }

    // Most credit first, and among equals the one who asked first.
    let standing = |want: &Want| {
        fits_anyone(want)
            .and_then(|potluck| credit.get(&(want.member, potluck)))
            .copied()
            .unwrap_or(0.0)
    };
    let mut order: Vec<(usize, f64)> = wants
        .iter()
        .enumerate()
        .map(|(index, want)| (index, standing(want)))
        .collect();
    order.sort_by(|(a, a_credit), (b, b_credit)| {
        b_credit
            .total_cmp(a_credit)
            .then(wants[*a].turn.cmp(&wants[*b].turn))
    });

    let mut free: Vec<u32> = workers.iter().map(|worker| worker.free).collect();
    let mut dealt: BTreeSet<usize> = BTreeSet::new();

    // An owner never queues behind guests on the owner's own machine, so
    // everybody's own machines are dealt first.
    for whose in [Whose::Own, Whose::Anybodys] {
        for (index, _) in &order {
            if dealt.contains(index) {
                continue;
            }

            let want = &wants[*index];
            let Some((chosen, potluck)) = best(want, workers, &free, whose) else {
                continue;
            };

            if *index == asking {
                return Verdict::Place(workers[chosen].key, potluck);
            }
            free[chosen] -= 1;
            dealt.insert(*index);
        }
    }

    Verdict::Busy
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Whose {
    Own,
    Anybodys,
}

/// The best worker with a free slot: one that has the output already,
/// then the fastest, then the one with the most room.
fn best(want: &Want, workers: &[Worker], free: &[u32], whose: Whose) -> Option<(usize, PotluckId)> {
    workers
        .iter()
        .enumerate()
        .filter(|(index, _)| free[*index] > 0)
        .filter(|(_, worker)| whose == Whose::Anybodys || worker.owner == want.member)
        .filter_map(|(index, worker)| Some((index, worker, fit(want, worker)?)))
        .max_by(|(a, a_worker, _), (b, b_worker, _)| {
            let has_output = |worker: &Worker| want.built_by.contains(&worker.key);
            has_output(a_worker)
                .cmp(&has_output(b_worker))
                .then(a_worker.speed.total_cmp(&b_worker.speed))
                .then(free[*a].cmp(&free[*b]))
        })
        .map(|(index, _, potluck)| (index, potluck))
}

#[cfg(test)]
mod tests {
    use potluck_protocol::SecretKey;

    use super::*;

    const ALICE: MemberId = 1;
    const BOB: MemberId = 2;
    const CAROL: MemberId = 3;
    const CLUB: PotluckId = 10;
    const OTHER_CLUB: PotluckId = 11;

    fn key(number: u8) -> EndpointId {
        SecretKey::from_bytes(&[number; 32]).public()
    }

    fn set(words: &[&str]) -> BTreeSet<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    fn worker(number: u8, owner: MemberId, free: u32) -> Worker {
        Worker {
            key: key(number),
            owner,
            potlucks: BTreeSet::from([CLUB]),
            systems: set(&["x86_64-linux"]),
            features: set(&["big-parallel"]),
            speed: 1.0,
            free,
        }
    }

    fn want(number: u8, member: MemberId, turn: u64) -> Want {
        Want {
            client: key(number),
            member,
            potlucks: vec![CLUB],
            build: Build {
                derivation: format!("/nix/store/{turn}.drv"),
                inputs: vec![],
                system: "x86_64-linux".into(),
                features: BTreeSet::new(),
            },
            built_by: BTreeSet::new(),
            turn,
        }
    }

    fn credit(of: &[(MemberId, f64)]) -> HashMap<(MemberId, PotluckId), f64> {
        of.iter()
            .map(|(member, credit)| ((*member, CLUB), *credit))
            .collect()
    }

    // Whether a build can ever run is told apart from whether it can run
    // now: a wrong system, a missing feature, another club and the
    // asking machine itself are all nobody, and a full worker is busy.
    #[test]
    fn nobody_is_not_the_same_as_busy() {
        let decide = |want: Want, worker: Worker| place(0, &[want], &[worker], &credit(&[]));

        let fits = want(100, ALICE, 1);
        assert_eq!(
            decide(fits.clone(), worker(1, BOB, 1)),
            Verdict::Place(key(1), CLUB)
        );
        assert_eq!(decide(fits.clone(), worker(1, BOB, 0)), Verdict::Busy);

        let mut wrong_system = fits.clone();
        wrong_system.build.system = "aarch64-linux".into();
        assert_eq!(decide(wrong_system, worker(1, BOB, 1)), Verdict::Nobody);

        let mut no_feature = fits.clone();
        no_feature.build.features = set(&["kvm"]);
        assert_eq!(decide(no_feature, worker(1, BOB, 1)), Verdict::Nobody);

        let mut other_club = fits.clone();
        other_club.potlucks = vec![OTHER_CLUB];
        assert_eq!(decide(other_club, worker(1, BOB, 1)), Verdict::Nobody);

        assert_eq!(decide(fits, worker(100, ALICE, 1)), Verdict::Nobody);
    }

    // With one slot, the member with more credit gets the slot though the
    // other asked first. With two slots both get one.
    #[test]
    fn the_most_credit_goes_first() {
        let wants = [want(100, ALICE, 1), want(101, BOB, 2)];
        let credit = credit(&[(ALICE, -50.0), (BOB, 20.0)]);

        let one_slot = [worker(1, CAROL, 1)];
        assert_eq!(place(0, &wants, &one_slot, &credit), Verdict::Busy);
        assert_eq!(
            place(1, &wants, &one_slot, &credit),
            Verdict::Place(key(1), CLUB)
        );

        let two_slots = [worker(1, CAROL, 2)];
        assert_eq!(
            place(0, &wants, &two_slots, &credit),
            Verdict::Place(key(1), CLUB)
        );
    }

    // Debt never refuses a build: the member deepest in debt gets a slot
    // that nobody else wants.
    #[test]
    fn debt_does_not_refuse() {
        let wants = [want(100, ALICE, 1)];
        assert_eq!(
            place(0, &wants, &[worker(1, BOB, 1)], &credit(&[(ALICE, -1e9)])),
            Verdict::Place(key(1), CLUB)
        );
    }

    // An owner in debt still comes first on the owner's own machine.
    #[test]
    fn an_owner_does_not_queue_at_home() {
        let wants = [want(100, ALICE, 2), want(101, BOB, 1)];
        let credit = credit(&[(ALICE, -50.0), (BOB, 20.0)]);
        let workers = [worker(1, ALICE, 1)];

        assert_eq!(
            place(0, &wants, &workers, &credit),
            Verdict::Place(key(1), CLUB)
        );
        assert_eq!(place(1, &wants, &workers, &credit), Verdict::Busy);
    }

    // A worker that has the output is better than a faster one without
    // it, and a faster one is better than a slow one.
    #[test]
    fn the_output_beats_speed_and_speed_beats_room() {
        let mut fast = worker(1, BOB, 1);
        fast.speed = 2.0;
        let workers = [fast, worker(2, BOB, 9)];

        let plain = want(100, ALICE, 1);
        assert_eq!(
            place(0, std::slice::from_ref(&plain), &workers, &credit(&[])),
            Verdict::Place(key(1), CLUB)
        );

        let mut seen_before = plain;
        seen_before.built_by = BTreeSet::from([key(2)]);
        assert_eq!(
            place(0, &[seen_before], &workers, &credit(&[])),
            Verdict::Place(key(2), CLUB)
        );
    }
}
