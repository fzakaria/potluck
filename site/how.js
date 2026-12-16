// The table on this page is the visitor's: they seat people, start
// builds and send somebody home. `sim.js` has the rules.
import { $, credit, enamel, html, seat } from "./common.js";
import { Pool } from "./sim.js";

const PEOPLE = [
  { owner: "you", name: "your-laptop", cpus: 16, system: "x86_64-linux", speed: 1 },
  { owner: "otter", name: "otter-box", cpus: 64, system: "x86_64-linux", speed: 0.8 },
  { owner: "wren", name: "old-thinkpad", cpus: 4, system: "x86_64-linux", speed: 0.5 },
  { owner: "juniper", name: "mini", cpus: 10, system: "aarch64-linux", speed: 1.3 },
  { owner: "pavel", name: "a phone", cpus: 2, system: "aarch64-linux", speed: 0.3, kind: "tab" },
];
const PACKAGES = {
  you: ["firefox", "nss", "cairo", "pango", "gtk4", "rustc"],
  otter: Array.from({ length: 20 }, (_, index) => `haskell-${index + 1}`),
  wren: ["emacs", "gnutls", "tree-sitter", "imagemagick"],
  juniper: ["blender", "opencv", "ffmpeg", "x265"],
};

/** CPU-seconds for a build: five seconds on four of your laptop's CPUs. */
const WORK = 12_000;
const TICK_MS = 100;
const FLIGHT_MS = 700;
const LOG_LINES = 5;

const pool = new Pool();
const seen = { built: false, waited: false, left: false };
const colour = (owner) => enamel(PEOPLE.findIndex((person) => person.owner === owner));
const who = (owner) => (owner === "you" ? "You" : owner[0].toUpperCase() + owner.slice(1));
const whose = (owner) => (owner === "you" ? "your" : `${who(owner)}'s`);
const list = (names) =>
  names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0];

function say(text) {
  $("log").prepend(html("li", {}, text));
  while ($("log").children.length > LOG_LINES) {
    $("log").lastChild.remove();
  }
}

// --- What the visitor can do -----------------------------------------

const absent = () => PEOPLE.filter(({ owner }) => !pool.person(owner));

function invite() {
  const [person] = absent();
  pool.join(person);
  const thing = person.kind === "tab" ? "a browser tab on a phone" : `${person.cpus} cores`;
  say(`${who(person.owner)} opened the invite link and brought ${thing}.`);
  update();
}

function build(owner) {
  const names = PACKAGES[owner];
  pool.ask(owner, names, WORK);
  say(`${who(owner)} ran nix build. ${names.length} packages to go.`);
  seen.built = true;
  step(0);
}

function leave(owner) {
  const lost = pool.leave(owner);
  seen.left = true;
  say(
    lost.length > 0
      ? `${who(owner)} went home in the middle of ${list(lost.map(({ name }) => name))}. That fails and costs nothing. Press nix build again.`
      : `${who(owner)} went home.`,
  );
  step(0);
}

/** One sentence on what to try, from what has been tried. */
function hint() {
  if (pool.people.length === 1) {
    return seen.built
      ? "Four builds fit on your laptop, and the rest wait. Invite somebody."
      : "This is you, alone at the table. Invite a friend, or try a build first.";
  }
  if (!seen.built) {
    return "Press nix build under your laptop and watch where the packages go.";
  }
  if (!seen.waited) {
    return "Now make it crowded. Fill the table, and start builds for several people at once.";
  }
  if (!seen.left) {
    return "Builds are waiting, and credit decides the order. Try sending somebody home in the middle of it.";
  }
  return "That is all of it. Keep playing if you like.";
}

// --- The picture -----------------------------------------------------

const seats = new Map();

/** A seat is drawn again only when its builds change, so steam rises. */
function drawSeats() {
  for (const person of pool.people) {
    const { owner, name, cpus, system, kind } = person;
    const building = pool.at(owner).map((one) => one.name);
    const state = building.join();
    if (seats.get(owner)?.state === state) {
      continue;
    }

    const offer = { cpus, kind, systems: [system] };
    const element = seat({ name, owner, building, offer }, colour(owner));
    element.append(
      html(
        "div",
        { class: "seat-actions" },
        PACKAGES[owner] &&
          html(
            "button",
            { type: "button", class: "quiet", click: () => build(owner) },
            "nix build",
          ),
        owner !== "you" &&
          html(
            "button",
            {
              type: "button",
              class: "quiet",
              click: () => leave(owner),
              "aria-label": `Send ${owner} home`,
            },
            "Leave",
          ),
      ),
    );

    const old = seats.get(owner)?.element;
    const focused = old && [...old.querySelectorAll("button")].indexOf(document.activeElement);
    if (old) {
      old.replaceWith(element);
      element.querySelectorAll("button")[focused]?.focus();
    } else {
      $("pots").append(element);
    }
    seats.set(owner, { element, state });
  }

  for (const [owner, { element }] of seats) {
    if (!pool.person(owner)) {
      element.remove();
      seats.delete(owner);
    }
  }
}

/** A package travels from one pot to another. */
function fly(name, from, to) {
  const [start, end] = [from, to].map((owner) =>
    seats.get(owner)?.element.querySelector("svg").getBoundingClientRect(),
  );
  if (!start || !end || matchMedia("(prefers-reduced-motion: reduce)").matches) {
    return;
  }

  const parcel = html("span", { class: "parcel", "aria-hidden": "true" }, name);
  document.body.append(parcel);
  const at = (box) =>
    `translate(${box.x + box.width / 2}px, ${box.y + box.height / 2}px) translate(-50%, -50%)`;
  parcel
    .animate([{ transform: at(start) }, { transform: at(end) }], {
      duration: FLIGHT_MS,
      easing: "ease-in-out",
    })
    .finished.finally(() => parcel.remove());
}

function drawLists() {
  const line = pool.line();
  seen.waited ||= line.length > 0 && new Set(line.map(({ owner }) => owner)).size > 1;
  $("line").replaceChildren(
    ...line.map(({ name, owner }) =>
      html("li", { style: `--owner: ${colour(owner)}` }, html("code", {}, name), ` ${owner}`),
    ),
  );
  $("nobody").hidden = line.length > 0;

  $("credit").replaceChildren(
    ...[...pool.people]
      .sort((a, b) => b.credit - a.credit)
      .map((person) =>
        html(
          "li",
          { style: `--owner: ${colour(person.owner)}` },
          html("b", {}, person.owner),
          html("span", {}, credit(person.credit)),
        ),
      ),
  );
  $("hint").textContent = hint();
  $("invite").disabled = absent().length === 0;
}

function update() {
  drawSeats();
  drawLists();
}

function step(seconds) {
  const { started, finished } = pool.tick(seconds);
  update();

  const away = started.filter((one) => one.on !== one.owner);
  away.forEach((one) => fly(one.name, one.owner, one.on));
  for (const worker of new Set(away.map(({ on }) => on))) {
    const names = away.filter(({ on }) => on === worker).map(({ name }) => name);
    const some = names.length > 3 ? `${names.length} packages` : list(names);
    say(`${some} went to ${whose(worker)} machine.`);
  }
  finished.filter((one) => one.on !== one.owner).forEach((one) => fly(one.name, one.on, one.owner));
}

$("invite").addEventListener("click", invite);
pool.join(PEOPLE[0]);
update();

// A page in the background stands still, and goes on where it was.
setInterval(() => document.hidden || step(TICK_MS / 1000), TICK_MS);
