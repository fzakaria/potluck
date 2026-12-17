import assert from "node:assert/strict";
import { test } from "node:test";

import { DAYS_SHOWN, span, total, worthShowing } from "../days.js";

const DAY = 86400;
const day = (number, builds, cost) => ({ day: number, builds, cost });

// The server leaves out days without builds. The chart has them, in order
// and up to today, so that a gap looks like one.
test("a day without builds has its place", () => {
  const days = span({ days: [day(98, 2, 5), day(100, 1, 3)], now: 100 * DAY + 5 });

  assert.equal(days.length, DAYS_SHOWN);
  assert.deepEqual(days.slice(-3), [day(98, 2, 5), day(99, 0, 0), day(100, 1, 3)]);
});

// The line above the chart adds up what is drawn, and nothing older.
test("the total is of the days shown", () => {
  const days = span({ days: [day(1, 9, 9), day(99, 2, 5), day(100, 1, 3)], now: 100 * DAY });

  assert.deepEqual(total(days), { builds: 3, cost: 8 });
});

// The first build brings the chart. Before it there is nothing to draw.
test("a chart needs a build", () => {
  const shown = (days) => worthShowing(span({ days, now: 100 * DAY }));

  assert.equal(shown([]), false);
  assert.equal(shown([day(100, 1, 1)]), true);
});
