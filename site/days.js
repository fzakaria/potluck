// What a potluck built, a bar for each day. The words above the bars are
// for all of them, or for the day that is pointed at.
import { count, cpuTime, html } from "./common.js";

export const DAYS_SHOWN = 30;

const DAY_SECONDS = 24 * 3600;

/** Every day up to today. The server leaves out those without builds. */
export function span({ days, now }) {
  const today = Math.floor(now / DAY_SECONDS);
  const known = new Map(days.map((one) => [one.day, one]));
  return Array.from({ length: DAYS_SHOWN }, (_, index) => {
    const day = today - DAYS_SHOWN + 1 + index;
    return known.get(day) ?? { day, builds: 0, cost: 0 };
  });
}

export const total = (days) =>
  days.reduce((sum, { builds, cost }) => ({ builds: sum.builds + builds, cost: sum.cost + cost }), {
    builds: 0,
    cost: 0,
  });

export const worthShowing = (days) => days.some(({ builds }) => builds > 0);

/** The server's days are in UTC, so their names are too. */
const dateOf = (day) =>
  new Date(day * DAY_SECONDS * 1000).toLocaleDateString("en", {
    month: "short",
    day: "numeric",
    timeZone: "UTC",
  });

const amount = ({ builds, cost }) => `${count(builds, "build")}, ${cpuTime(cost)} of CPU time`;
const dayWords = (one) => `${dateOf(one.day)}: ${one.builds === 0 ? "no builds" : amount(one)}`;

/** The window about a day: which machines built, and whom for. */
export function dayFacts({ machines, clients }, colourOf) {
  const most = Math.max(...machines.map(({ cost }) => cost));
  const share = (cost) => (100 * cost) / (most || 1);
  return [
    ...machines.map((one) => [
      html("span", {}, html("b", {}, one.name), html("em", {}, `${one.owner}'s`)),
      html(
        "div",
        { class: "share", style: `--who: ${colourOf(one.owner) ?? "var(--muted)"}` },
        `${count(one.builds, "build")}, ${cpuTime(one.cost)}`,
        html("i", { style: `width: ${share(one.cost)}%` }),
      ),
    ]),
    ["Asked for by", clients.map(({ name, builds }) => `${name} ${builds}`).join(", ")],
  ];
}

/** A chart in `bars`, whose numbers are told in `words`. A day with builds
 * is opened by a press. */
export function daysChart(bars, words, open) {
  let days = [];
  let picked = null;

  const tell = () => {
    const one = days.find(({ day }) => day === picked);
    const line = one ? dayWords(one) : `${amount(total(days))} in the last ${DAYS_SHOWN} days`;
    // A screen reader says the line again whenever it is set.
    if (words.textContent !== line) {
      words.textContent = line;
    }
    for (const bar of bars.children) {
      bar.classList.toggle("picked", Number(bar.dataset.day) === picked);
    }
  };
  const pick = (day) => {
    picked = day;
    tell();
  };

  const openPicked = () => {
    const one = days.find(({ day }) => day === picked);
    if (one?.builds > 0) {
      open(one.day, dateOf(one.day));
    }
  };

  // The whole height above a day counts, as a small bar is hard to hit.
  const point = ({ target }) => {
    const bar = target.closest("[data-day]");
    if (bar) {
      pick(Number(bar.dataset.day));
    }
  };
  bars.addEventListener("pointerover", point);
  bars.addEventListener("pointerdown", point);
  // The bars may be drawn again during a press, so what was picked counts,
  // and not what was hit.
  bars.addEventListener("click", openPicked);
  bars.addEventListener("pointerleave", ({ pointerType }) => {
    // A finger leaves when it is lifted, and its day is still to be read.
    if (pointerType === "mouse") {
      pick(null);
    }
  });

  // With the keyboard, the arrows go from day to day.
  const STEPS = { ArrowLeft: -1, ArrowRight: 1 };
  bars.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      openPicked();
      return;
    }
    const step = STEPS[event.key];
    if (!step) {
      return;
    }
    event.preventDefault();
    const [first, last] = [days[0].day, days.at(-1).day];
    pick(picked === null ? last : Math.min(last, Math.max(first, picked + step)));
  });
  bars.addEventListener("blur", () => pick(null));

  return (fresh) => {
    days = fresh;
    const most = Math.max(...days.map(({ cost }) => cost));
    bars.replaceChildren(
      ...days.map((one) =>
        html(
          "li",
          { "data-day": one.day, "aria-label": dayWords(one), class: one.builds > 0 && "some" },
          one.builds > 0 && html("i", { style: `height: ${(100 * one.cost) / (most || 1)}%` }),
        ),
      ),
    );
    tell();
    return { most: cpuTime(most), first: dateOf(days[0].day) };
  };
}
