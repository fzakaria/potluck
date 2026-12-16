// Which builds are drawn, from pages' data as the server sends it.
import assert from "node:assert/strict";
import { test } from "node:test";
import { GRAPH_LIMIT, pick } from "../stove.js";

const NOW = 10_000;
const HOUR = 3600;
const job = (name, more = {}) => ({
  derivation: name,
  name,
  worker: "box",
  owner: "ada",
  client: "ben",
  inputs: [],
  placed: NOW - 10,
  started: NOW - 10,
  ended: null,
  cost: null,
  outcome: null,
  ...more,
});
const done = (name, more) => job(name, { ended: NOW - 5, outcome: "built", cost: 1, ...more });
const waiting = (name) => ({ derivation: name, name, member: "ben", inputs: [], since: NOW });
const many = (make, prefix) =>
  Array.from({ length: GRAPH_LIMIT * 2 }, (_, index) => make(`${prefix}${index}`));
const names = ({ nodes }) => nodes.map(({ id }) => id);

// A long queue and many finished builds are there. What runs is drawn
// first, then what waits, and the rest is counted.
test("a busy potluck shows what runs", () => {
  const picked = pick(
    { now: NOW, queue: many(waiting, "w"), jobs: [...many(done, "d"), job("running")] },
    () => "red",
  );

  assert.equal(picked.nodes.length, GRAPH_LIMIT);
  assert.equal(names(picked)[0], "running");
  assert.equal(names(picked)[1], "w0");
  assert.equal(picked.left, 4 * GRAPH_LIMIT + 1 - GRAPH_LIMIT);
});

// An old build is gone, and one that was tried twice is drawn once, as
// its last try.
test("finished builds leave after a while", () => {
  const jobs = [
    done("twice"),
    done("twice", { outcome: "failed" }),
    done("old", { ended: NOW - HOUR }),
  ];
  const picked = pick({ now: NOW, queue: [], jobs }, () => "red");

  assert.deepEqual(names(picked), ["twice"]);
  assert.equal(picked.nodes[0].state, "done");
  assert.equal(picked.left, 0);
});

// A line needs both its ends on the page.
test("needs name only what is drawn", () => {
  const jobs = [done("app", { inputs: ["lib", "elsewhere"] }), done("lib")];
  const picked = pick({ now: NOW, queue: [], jobs }, () => "red");
  assert.deepEqual(picked.nodes.find(({ id }) => id === "app").needs, ["lib"]);
});
