// The rules that the page about potlucks shows, on tables small enough
// to work out by hand. Run with `node --test site/tests`.
import assert from "node:assert/strict";
import { test } from "node:test";
import { PACE, Pool } from "../sim.js";

const machine = (owner, cpus, more = {}) => ({
  owner,
  name: owner,
  cpus,
  system: "x86_64-linux",
  speed: 1,
  ...more,
});

// Long enough for a build of WORK on 4 CPUs at speed 1.
const WORK = 4 * PACE;
const ONE_BUILD = 1;

// A build stays at home while there is room, and only the rest travels.
test("home comes first", () => {
  const pool = new Pool();
  pool.join(machine("ada", 4));
  pool.join(machine("ben", 64));
  pool.ask("ada", ["one", "two"], WORK);
  pool.tick(0);
  assert.deepEqual(
    pool.builds.map(({ on }) => on),
    ["ada", "ben"],
  );
});

// With one slot for two people, the one with more credit gets it, though
// the other asked first.
test("credit decides who is next", () => {
  const pool = new Pool();
  pool.join(machine("ada", 4));
  pool.join(machine("ben", 4));
  pool.join(machine("cat", 4));
  pool.ask("cat", ["busy"], WORK);
  pool.ask("ben", ["busy"], WORK);
  pool.ask("ada", ["busy"], WORK);
  pool.tick(0);
  pool.ask("ben", ["bens"], WORK);
  pool.ask("cat", ["cats"], WORK);
  pool.person("cat").credit = 10;
  assert.deepEqual(
    pool.line().map(({ name }) => name),
    ["cats", "bens"],
  );
});

// What a build costs the one who asked is what its machine's owner gets.
// A build at home moves nothing. Nobody is idle here, so nothing else
// changes the credit.
test("a build moves credit between two people", () => {
  const pool = new Pool();
  pool.join(machine("ada", 4));
  pool.join(machine("ben", 4));
  pool.ask("ada", ["home", "away"], WORK);
  pool.tick(0);
  const { finished } = pool.tick(ONE_BUILD);
  assert.equal(finished.length, 2);
  // Both were free at the end of the tick, for its whole length.
  const standby = ONE_BUILD * PACE * 0.1 * 4;
  assert.equal(pool.person("ben").credit, WORK + standby);
  assert.equal(pool.person("ada").credit, -WORK + standby);
});

// A build goes only to a machine of its system, and waits without one.
test("systems have to match", () => {
  const pool = new Pool();
  pool.join(machine("ada", 4));
  pool.join(machine("pia", 2, { system: "aarch64-linux" }));
  pool.ask("ada", ["one", "two"], WORK);
  pool.tick(0);
  assert.equal(pool.at("pia").length, 0);
  assert.equal(pool.line().length, 1);
});

// Whoever leaves takes their own builds along. What they were building for
// others fails, and nobody pays.
test("leaving fails what was half done", () => {
  const pool = new Pool();
  pool.join(machine("ada", 4));
  pool.join(machine("ben", 4));
  pool.ask("ada", ["home", "away"], 2 * WORK);
  pool.tick(0);
  pool.tick(ONE_BUILD);
  const lost = pool.leave("ben");
  assert.deepEqual(
    lost.map(({ name }) => name),
    ["away"],
  );
  assert.deepEqual(
    pool.builds.map(({ name }) => name),
    ["home"],
  );
  assert.equal(pool.person("ada").credit, 0);
});
