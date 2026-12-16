// Which builds a potluck's page draws. Pure, so that it can be tested.

import { cpuTime } from "./common.js";

/** How many builds the graph shows, and for how long after they end. */
export const GRAPH_LIMIT = 24;
const GRAPH_SECONDS = 30 * 60;

export const state = ({ ended, outcome }) => {
  if (outcome === "failed") {
    return "failed";
  }
  return ended ? "done" : "building";
};

/**
 * The builds to draw, and how many were left out. `needs` names only
 * builds that are drawn.
 */
export function pick({ jobs, queue, now }, colourOf) {
  const fromJob = (job) => ({
    title: job.name,
    under: job.cost == null ? job.worker : `${job.worker}, ${cpuTime(job.cost)}`,
    state: state(job),
    colour: colourOf(job.owner),
    inputs: job.inputs,
  });
  const fromQueue = (one) => ({
    title: one.name,
    under: `${one.member} is waiting`,
    state: "waiting",
    inputs: one.inputs,
  });
  const recent = jobs.filter(({ ended }) => ended && now - ended < GRAPH_SECONDS);

  // The most interesting first, and the newest first among equals, so a
  // build that was tried twice shows its last try.
  const all = new Map();
  const candidates = [
    ...jobs.filter(({ ended }) => !ended).map((job) => [job.derivation, fromJob(job)]),
    ...queue.map((one) => [one.derivation, fromQueue(one)]),
    ...recent.map((job) => [job.derivation, fromJob(job)]),
  ];
  for (const [id, node] of candidates) {
    if (!all.has(id)) {
      all.set(id, node);
    }
  }

  const drawn = new Map([...all].slice(0, GRAPH_LIMIT));
  const nodes = [...drawn].map(([id, node]) => ({
    ...node,
    id,
    needs: node.inputs.filter((input) => drawn.has(input)),
  }));
  return { nodes, left: all.size - drawn.size };
}
