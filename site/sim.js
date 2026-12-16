// A potluck with made-up people, for the page that explains one. Pure
// state, so that the rules can be tested without a page. They are the
// rules of crates/server/src/schedule.rs and credit.rs.

/** CPU-seconds that go by at the table for each second on the page. */
export const PACE = 600;

/** What an idle CPU earns, next to one that builds. */
const STANDBY_RATE = 0.1;

const CPUS_PER_BUILD = 4;

export class Pool {
  constructor() {
    this.people = [];
    this.builds = [];
    this.asked = 0;
  }

  /** `{ owner, name, cpus, system, speed, kind }` sits down at the table. */
  join(person) {
    const slots = Math.max(1, Math.floor(person.cpus / CPUS_PER_BUILD));
    this.people.push({ ...person, slots, credit: 0 });
  }

  /**
   * Somebody goes home. What others were building there stops, nobody
   * pays for it, and it has to be built again. Gives those builds.
   */
  leave(owner) {
    this.people = this.people.filter((person) => person.owner !== owner);
    this.builds = this.builds.filter((build) => build.owner !== owner);
    const lost = this.builds.filter((build) => build.on === owner);
    for (const build of lost) {
      build.on = null;
      build.left = build.work;
    }
    return lost;
  }

  /** `nix build`: every name is one build of `work` CPU-seconds. */
  ask(owner, names, work) {
    for (const name of names) {
      this.asked += 1;
      this.builds.push({ id: this.asked, owner, name, work, left: work, on: null });
    }
  }

  person(owner) {
    return this.people.find((person) => person.owner === owner);
  }

  /** What a machine is building. */
  at(owner) {
    return this.builds.filter((build) => build.on === owner);
  }

  /** Who waits: the most credit first, then whoever asked first. */
  line() {
    return this.builds
      .filter((build) => build.on === null)
      .sort((a, b) => this.person(b.owner).credit - this.person(a.owner).credit || a.id - b.id);
  }

  /** Let some seconds of the page go by. Gives `{ started, finished }`. */
  tick(seconds) {
    const finished = [];
    for (const build of this.builds.filter(({ on }) => on !== null)) {
      const worker = this.person(build.on);
      const cpus = Math.min(CPUS_PER_BUILD, worker.cpus);
      build.left -= seconds * PACE * cpus * worker.speed;
      if (build.left > 0) {
        continue;
      }

      // At home a build moves no credit.
      if (build.on !== build.owner) {
        worker.credit += build.work;
        this.person(build.owner).credit -= build.work;
      }
      this.builds.splice(this.builds.indexOf(build), 1);
      finished.push(build);
    }

    for (const person of this.people) {
      const free = 1 - this.at(person.owner).length / person.slots;
      person.credit += seconds * PACE * STANDBY_RATE * person.cpus * person.speed * free;
    }
    return { started: this.place(), finished };
  }

  /** Give every free slot to whoever comes first. */
  place() {
    const started = [];
    for (const build of this.line()) {
      const { system } = this.person(build.owner);
      const free = this.people
        .filter((worker) => worker.system === system)
        .filter((worker) => this.at(worker.owner).length < worker.slots)
        .sort((a, b) => b.speed - a.speed || b.cpus - a.cpus);
      const worker = free.find(({ owner }) => owner === build.owner) ?? free[0];
      if (worker) {
        build.on = worker.owner;
        started.push(build);
      }
    }
    return started;
  }
}
