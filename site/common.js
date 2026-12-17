// What every page shares: talking to the coordinator, and drawing pots.
// Names are typed by members, so text goes in as text, never as markup.
const SVG = "http://www.w3.org/2000/svg";

export const $ = (id) => document.getElementById(id);

function fill(element, attributes, children) {
  for (const [name, value] of Object.entries(attributes)) {
    if (typeof value === "function") {
      element.addEventListener(name, value);
    } else if (value === true) {
      element.setAttribute(name, "");
    } else if (value !== false && value != null) {
      element.setAttribute(name, value);
    }
  }
  element.append(...children.filter((child) => child != null && child !== false));
  return element;
}

export const html = (tag, attributes = {}, ...children) =>
  fill(document.createElement(tag), attributes, children);
export const svg = (tag, attributes = {}, ...children) =>
  fill(document.createElementNS(SVG, tag), attributes, children);

export class ApiError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}
export const UNAUTHORIZED = 401;

/** Ask the coordinator. With a body the request is a POST. */
export async function api(path, body) {
  const response = await fetch(
    `/api/${path}`,
    body === undefined
      ? {}
      : {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        },
  );
  const answer = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new ApiError(response.status, answer.error ?? `the server answered ${response.status}`);
  }
  return answer;
}

/** The last part of the page's path: an invite, a code or a potluck. */
export const lastPart = () => decodeURIComponent(location.pathname.split("/").pop());

/** Run `act` when the form is sent, and show what goes wrong in it. */
export function onSubmit(form, act) {
  const problem = html("p", { class: "problem", role: "alert" });
  form.append(problem);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    problem.textContent = "";
    const button = form.querySelector(".button");
    button.disabled = true;
    try {
      await act(Object.fromEntries(new FormData(form)));
    } catch (error) {
      problem.textContent = `${error.message}.`;
    } finally {
      button.disabled = false;
    }
  });
}

/** Between a note and the words that open it. */
const NOTE_GAP = 6;

/** Keeps a note off the window's edge. */
const NOTE_MARGIN = 12;

/**
 * Words that open a note when pressed, with a dotted line as the only
 * sign of it. Gives the words and the note, to be put side by side.
 */
export function noted(words, ...paragraphs) {
  const note = html(
    "div",
    { popover: "auto", class: "note" },
    ...paragraphs.map((text) => html("p", {}, text)),
  );
  const open = html("button", { type: "button", class: "hint" }, words);
  open.popoverTargetElement = note;
  note.addEventListener("toggle", () => {
    const { left, top, bottom } = open.getBoundingClientRect();
    const { clientWidth, clientHeight } = document.documentElement;
    const within = (wanted, room) => Math.max(NOTE_MARGIN, Math.min(wanted, room - NOTE_MARGIN));
    note.style.left = `${within(left, clientWidth - note.offsetWidth)}px`;

    // Above its words where there is no room below them.
    const below = bottom + NOTE_GAP;
    const fits = below + note.offsetHeight + NOTE_MARGIN <= clientHeight;
    const wanted = fits ? below : top - NOTE_GAP - note.offsetHeight;
    note.style.top = `${within(wanted, clientHeight - note.offsetHeight)}px`;
  });
  return [open, note];
}

/**
 * The box that puts a potluck on the public list. Its note says what
 * strangers then see, which is all the server gives out.
 */
export function listingBox(attributes) {
  const words = "Show in the public list";
  return html(
    "div",
    { class: "tick" },
    html("input", { type: "checkbox", "aria-label": words, ...attributes }),
    ...noted(
      words,
      "Anybody can see the potluck's name, how many members it has, how many cores each machine online has, what systems they build for, and how many builds they did this week in how much CPU time.",
      "Nobody else sees people, machine names, builds or the invite.",
      "With only one or two of you, it does show when your machines are on.",
      "A potluck that is not in the list is only counted.",
    ),
  );
}

export const listing = (listed) => (listed ? "listed" : "hidden");

/** Draw now, and again whenever the coordinator says something changed. */
export function live(draw) {
  let drawing = false;
  let stale = false;
  const redraw = async () => {
    stale = true;
    if (drawing) {
      return;
    }
    drawing = true;
    while (stale) {
      stale = false;
      await draw().catch((error) => console.warn("could not redraw:", error));
      // A busy pool changes many times a second. Once is enough.
      await new Promise((resolve) => setTimeout(resolve, REDRAW_MS));
    }
    drawing = false;
  };
  const events = new EventSource("/api/events");
  events.onmessage = redraw;
  // Credit grows and builds get old without anybody saying so.
  setInterval(redraw, REFRESH_MS);
  return redraw;
}
const REDRAW_MS = 500;
const REFRESH_MS = 60_000;

/** A command with a button that copies it. */
export function command(text) {
  const copy = html("button", { type: "button", class: "copy" }, "Copy");
  copy.addEventListener("click", async () => {
    await navigator.clipboard.writeText(text);
    copy.textContent = "Copied";
    setTimeout(() => (copy.textContent = "Copy"), COPIED_MS);
  });
  return html("div", { class: "command" }, html("pre", {}, html("code", {}, text)), copy);
}
const COPIED_MS = 1500;

/** Where somebody without the program learns how to get it. */
export const install = () =>
  html(
    "p",
    { class: "small" },
    "No potluck command there yet? ",
    html("a", { href: "https://github.com/fzakaria/potluck#getting-started" }, "Getting started"),
    " has it.",
  );

// --- Words -----------------------------------------------------------

const MINUTE = 60;
const HOUR = 3600;
const DAY = 24 * HOUR;

/** CPU-seconds, in the unit that leaves a number people can compare. */
export function cpuTime(seconds) {
  const size = Math.abs(seconds);
  if (size >= HOUR) {
    const hours = seconds / HOUR;
    return `${Math.abs(hours) >= 100 ? Math.round(hours) : hours.toFixed(1)} h`;
  }
  return size >= MINUTE ? `${Math.round(seconds / MINUTE)} min` : `${Math.round(seconds)} s`;
}

export const credit = (seconds) => `${seconds > 0 ? "+" : ""}${cpuTime(seconds)}`;

export const count = (number, thing) => `${number} ${thing}${number === 1 ? "" : "s"}`;

export function ago(seconds) {
  const units = [
    [DAY, "day"],
    [HOUR, "hour"],
    [MINUTE, "minute"],
  ];
  for (const [size, name] of units) {
    const count = Math.floor(seconds / size);
    if (count > 0) {
      return `${count} ${name}${count > 1 ? "s" : ""} ago`;
    }
  }
  return "just now";
}

// --- Pots ------------------------------------------------------------

const ENAMEL = ["tomato", "mustard", "leek", "plum", "sky"];
export const enamel = (index) => `var(--${ENAMEL[index % ENAMEL.length]})`;

// Cores go from 2 to 256, so a pot grows with their logarithm.
const POT = { least: 44, perDoubling: 13, height: 0.62 };

// However narrow the column, a pot stands on the cloth: its picture is
// shrunk toward the bottom.
const STAND = {
  viewBox: "0 0 170 154",
  preserveAspectRatio: "xMidYMax meet",
  "aria-hidden": "true",
};

function steam(x, y) {
  const wisps = [-12, 0, 12].map((offset) =>
    svg("path", { d: `M${x + offset} ${y}c-5-7 5-11 0-18`, class: "wisp" }),
  );
  return svg("g", { class: "steam" }, ...wisps);
}

function pot(cores, colour, building) {
  const width = POT.least + POT.perDoubling * Math.log2(Math.max(1, cores));
  const height = width * POT.height;
  const left = (170 - width) / 2;
  const top = 150 - height;
  const handle = top + height * 0.25;
  const corner = height * 0.3;
  const round = (toward) => `a${corner} ${corner} 0 0 1${toward}`;

  return svg(
    "svg",
    STAND,
    building && steam(85, top - width * 0.19 - 6),
    svg("path", {
      d: `M${left - 9} ${handle}h12M${left + width - 3} ${handle}h12`,
      stroke: colour,
      "stroke-width": 7,
      "stroke-linecap": "round",
    }),
    svg("path", {
      d: `M${left} ${top}h${width}v${height * 0.7}${round(`-${corner} ${corner}`)}H${left + corner}${round(`-${corner}-${corner}`)}z`,
      fill: colour,
    }),
    svg("path", { d: `M${left} ${top}h${width}v6H${left}z`, class: "rim" }),
    svg("path", {
      d: `M${left + 1} ${top - 1}a${width / 2 - 1} ${width * 0.16} 0 0 1 ${width - 2} 0z`,
      fill: colour,
      class: building ? "lid rattling" : "lid",
    }),
    svg("circle", { cx: 85, cy: top - width * 0.16 - 2, r: 4, class: "knob" }),
  );
}

function teacup(colour, building) {
  return svg(
    "svg",
    STAND,
    building && steam(85, 102),
    svg("ellipse", { cx: 85, cy: 146, rx: 36, ry: 5, class: "saucer" }),
    svg("path", { d: "M106 116c16-4 16 18-2 16", fill: "none", stroke: colour, "stroke-width": 5 }),
    svg("path", { d: "M62 110h46v12a22 22 0 0 1-22 22h-2a22 22 0 0 1-22-22z", fill: colour }),
    svg("path", { d: "M62 110h46v5H62z", class: "rim" }),
  );
}

/** The most cores of a machine that comes as a teacup. */
const TEACUP_CORES = 4;

const cores = (count) => `${Number(count.toFixed(1))} core${count === 1 ? "" : "s"}`;

const MIB_PER_GIB = 1024;
export const gigabytes = (mib) => `${Math.round(mib / MIB_PER_GIB)} GB`;

/** A pot with no name under it. */
export const plainPot = (cpus, colour) =>
  cpus <= TEACUP_CORES ? teacup(colour, false) : pot(cpus, colour, false);

/**
 * A machine at the table: its pot, and what people ask about it. With
 * `open`, the pot is a button that calls it.
 */
export function seat(machine, colour, open) {
  const { offer, building, paused } = machine;
  const busy = building.length > 0;
  const more = building.length > 1 ? ` +${building.length - 1}` : "";
  const doing = busy ? `${building[0]}${more}` : paused ? "paused" : "free";
  const picture = offer.cpus <= TEACUP_CORES ? teacup(colour, busy) : pot(offer.cpus, colour, busy);

  return html(
    "li",
    { class: paused && "paused" },
    open
      ? html(
          "button",
          { type: "button", class: "pot", click: open },
          picture,
          html("b", {}, machine.name),
        )
      : html("div", { class: "pot" }, picture, html("b", {}, machine.name)),
    html("span", {}, machine.owner),
    html(
      "span",
      {},
      cores(offer.cpus),
      offer.memory_mib && html("span", { class: "memory" }, `, ${gigabytes(offer.memory_mib)}`),
    ),
    html("span", { class: busy ? "busy" : "idle", title: busy && building.join(", ") }, doing),
  );
}
