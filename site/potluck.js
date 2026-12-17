import {
  $,
  ago,
  api,
  command,
  count,
  cpuTime,
  credit,
  enamel,
  gigabytes,
  html,
  lastPart,
  listing,
  listingBox,
  noted,
  live,
  install,
  seat,
  UNAUTHORIZED,
} from "./common.js";
import { dayFacts, daysChart, span, worthShowing } from "./days.js";
import { drawGraph } from "./graph.js";
import { pick, state } from "./stove.js";

const slug = lastPart();
const path = `potluck/${encodeURIComponent(slug)}`;

/** A button that asks once more before it acts. */
function sure(label, act) {
  const button = html("button", { type: "button", class: "quiet" }, label);
  button.addEventListener("click", async () => {
    if (!button.dataset.sure) {
      button.dataset.sure = "yes";
      button.textContent = `${label}, really?`;
      return;
    }
    await act().catch((error) => (button.textContent = error.message));
  });
  return button;
}

/** The parts of a balance, in the order of the table's columns. */
const PARTS = [
  ["Built for others", ({ brought }) => brought],
  ["On and ready", ({ standby }) => standby],
  ["Used", ({ eaten }) => -eaten],
];

function boardRow(member, colour, admin) {
  const remove = sure(member.you ? "Leave" : "Remove", async () => {
    await api(`${path}/remove-member`, { member: member.id });
    if (member.you) {
      location.href = "/";
    }
  });
  const promote = html(
    "button",
    {
      type: "button",
      class: "quiet",
      click: () => api(`${path}/admin`, { member: member.id, admin: true }),
    },
    "Make admin",
  );

  return html(
    "tr",
    { style: `--who: ${colour}` },
    html(
      "td",
      { class: "who" },
      html("b", {}, member.name),
      member.admin && html("em", {}, "admin"),
      html("em", {}, member.machines.join(", ") || "no machine yet"),
    ),
    ...PARTS.map(([label, part]) => {
      const seconds = part(member);
      return html("td", { "data-label": label, class: seconds === 0 && "none" }, credit(seconds));
    }),
    html("td", { class: "total" }, credit(member.credit)),
    html(
      "td",
      {},
      html(
        "span",
        { class: "actions" },
        admin && !member.admin && promote,
        (admin || member.you) && remove,
      ),
    ),
  );
}

/** A minute of CPU time is the least that earns a mention. */
const AWARD_SECONDS = 60;

function awards(members) {
  const first = (key) => members.reduce((a, b) => (b[key] > a[key] ? b : a));
  const lines = [
    ["brought", (name) => `${name} did the most cooking`],
    ["eaten", (name) => `${name} had the most helpings`],
    ["standby", (name) => `${name} kept the stove warm`],
  ]
    .filter(([key]) => first(key)[key] >= AWARD_SECONDS)
    .map(([key, line]) => line(first(key).name));
  return lines.length > 0 ? `This week ${lines.join(", ")}.` : "";
}

/** Who can let people in, and what the invite does then. */
const DOORS = {
  members: {
    label: "Any member",
    says: "Whoever opens this link asks to join, and any of you can let them in.",
  },
  admins: {
    label: "Admins only",
    says: "Whoever opens this link asks to join, and an admin lets them in.",
  },
  anyone: {
    label: "Anyone with the link",
    says: "Whoever opens this link is in at once.",
  },
};

function knockRow({ member, name, since }, now) {
  const answer = (what) => () => api(`${path}/${what}`, { member });
  const letIn = html(
    "button",
    { type: "button", class: "button", click: answer("let-in") },
    "Let in",
  );
  return html(
    "li",
    {},
    html("div", {}, html("b", {}, name), html("span", {}, `asked ${ago(now - since)}`)),
    html("div", { class: "actions" }, letIn, sure("Turn away", answer("turn-away"))),
  );
}

let drawnKnocks = "";
let drawnBoard = "";
let colourOf = () => undefined;
const drawDays = daysChart($("days-bars"), $("days-words"), (day, title) =>
  showDetails(async () => ({
    title,
    facts: dayFacts(await api(`${path}/day/${day}`), colourOf),
  })),
);

// --- The window with details ------------------------------------------

/** How often to ask again while the window is open. */
const DETAILS_MS = 5000;

/** How many of a build's inputs the window names. */
const INPUTS_SHOWN = 8;

const STATES = { done: "built", building: "building", failed: "failed", waiting: "waiting" };

/** A store path without its hash, as people say it. */
const label = (derivation) => derivation.replace(/^.*\/[^-]+-/, "").replace(/\.drv$/, "");

function machineFacts(machine) {
  const { offer, building, made } = machine;
  const heard = machine.heard_ago < 1 ? "just now" : `${machine.heard_ago} s ago`;
  return [
    ["Owner", machine.owner],
    ["Heartbeat", html("span", {}, html("i", { class: "light on" }), ` answered ${heard}`)],
    ["Connected", ago(Date.now() / 1000 - machine.since)],
    ["Building", building.length > 0 ? building.join(", ") : machine.paused ? "paused" : "nothing"],
    ["Built so far", `${made.builds} for this potluck, ${cpuTime(made.cost)} of CPU time`],
    ["Builds at once", `${building.length} of ${offer.slots} taken`],
    ["CPU", `${offer.cpus} cores, each ${offer.speed.toFixed(1)} times the reference machine's`],
    ["Memory", gigabytes(offer.memory_mib)],
    ["Systems", offer.systems.join(", ")],
    ["Features", offer.features.join(", ") || "none"],
  ];
}

function inputNames(inputs) {
  const names = inputs.slice(0, INPUTS_SHOWN).map(label).join(", ");
  const more = inputs.length - INPUTS_SHOWN;
  return more > 0 ? `${names} and ${more} more` : names || "nothing that had to be built";
}

function buildFacts(derivation, { jobs, queue, now }) {
  const path = ["Derivation", html("code", {}, derivation)];
  const waiting = queue.find((one) => one.derivation === derivation);
  if (waiting) {
    return [
      ["State", STATES.waiting],
      ["Asked for by", `${waiting.member}, ${ago(now - waiting.since)}`],
      ["System", waiting.system],
      ["Needs", inputNames(waiting.inputs)],
      path,
    ];
  }

  const job = jobs.find((one) => one.derivation === derivation);
  if (!job) {
    return null;
  }
  const started = job.started ?? job.placed;
  return [
    ["State", STATES[state(job)]],
    ["Asked for by", `${job.client}, ${ago(now - job.placed)}`],
    ["Machine", `${job.worker}, ${job.owner}'s`],
    ["Took", cpuTime((job.ended ?? now) - started)],
    job.cost != null && ["Cost", `${cpuTime(job.cost)} of CPU time`],
    ["System", job.system],
    ["Needs", inputNames(job.inputs)],
    path,
    job.ended && [
      "Log",
      html(
        "div",
        {},
        command(`nix log ${derivation}`),
        html("p", { class: "small" }, `On the machine that asked, ${job.client}'s.`),
      ),
    ],
  ].filter(Boolean);
}

/** What the window is about: asks for fresh data, and gives title and facts. */
let shown;

async function refreshDetails() {
  const { title, facts } = await shown();
  if (!facts) {
    $("details").close();
    return;
  }

  $("details-name").textContent = title;
  $("details-facts").replaceChildren(
    ...facts.flatMap(([name, value]) => [html("dt", {}, name), html("dd", {}, value)]),
  );
}

/** Open the window, with `action` as a button under the facts. */
async function showDetails(about, action) {
  shown = about;
  $("details-actions").replaceChildren(...(action ? [action] : []));
  await refreshDetails();
  $("details").showModal();
}

const showMachine = (key, action) =>
  showDetails(async () => {
    const { machines } = await api(path);
    const machine = machines.find((one) => one.key === key);
    return { title: machine?.name, facts: machine && machineFacts(machine) };
  }, action);

const sendAway = (key) =>
  sure("Send away", async () => {
    await api(`${path}/remove-machine`, { key });
    $("details").close();
  });

const showBuild = (derivation) =>
  showDetails(async () => ({
    title: label(derivation),
    facts: buildFacts(derivation, await api(path)),
  }));

$("details-close").addEventListener("click", () => $("details").close());
// A click beside the window is a click on the dialog itself.
$("details").addEventListener("click", ({ target }) => {
  if (target === $("details")) {
    $("details").close();
  }
});
setInterval(() => $("details").open && refreshDetails().catch(console.warn), DETAILS_MS);

async function draw() {
  const main = document.querySelector("main");
  const pool = await api(path).catch((error) => {
    // Whoever was turned away is told so by the page as it loads.
    if (main.classList.contains("outside")) {
      location.reload();
    }
    throw error;
  });
  main.classList.toggle("outside", Boolean(pool.waiting));
  if (pool.waiting) {
    document.title = `${pool.name} on Potluck`;
    $("title").textContent = pool.name;
    $("where").replaceChildren(html("a", { href: "/me" }, pool.you));
    $("summary").textContent =
      `Waiting for somebody to let you in, ${pool.you}. Tell whoever sent you the link. This page changes by itself.`;
    return;
  }

  const colours = new Map(pool.members.map(({ name }, index) => [name, enamel(index)]));
  colourOf = (name) => colours.get(name);

  document.title = `${pool.name} on Potluck`;
  $("title").textContent = pool.name;
  $("where").replaceChildren(html("a", { href: "/me" }, pool.you));

  // The table.
  const cpus = pool.machines.reduce((sum, { offer }) => sum + offer.cpus, 0);
  const owners = new Set(pool.machines.map(({ owner }) => owner));
  const without = pool.members.filter(({ name }) => !owners.has(name)).length;
  const size = [
    count(pool.machines.length, "machine"),
    count(cpus, "core"),
    count(pool.members.length, "member"),
  ].join(", ");
  $("summary").textContent =
    pool.machines.length === 0
      ? "The table is set and nobody has brought a machine yet."
      : `${size}${without > 0 ? `, ${without} of them without a machine online` : ""}.`;
  $("pots").replaceChildren(
    ...pool.machines.map((machine) =>
      seat(machine, colourOf(machine.owner), () => {
        const others = pool.admin && !machine.yours;
        showMachine(machine.key, others && sendAway(machine.key));
      }),
    ),
  );

  // The door. Drawn again only when somebody came or went, as the button
  // that asks once more has to stay.
  const knocks = JSON.stringify([pool.opens, pool.knocks]);
  if (knocks !== drawnKnocks) {
    drawnKnocks = knocks;
    $("knocks").hidden = pool.knocks.length === 0;
    $("knocks").classList.toggle("shut", !pool.opens);
    $("knocks-note").textContent = pool.opens
      ? "They chose these names themselves, so ask the person before you let them in. Once in, they can run code as root on your machines."
      : "An admin has to let them in.";
    $("knocks-list").replaceChildren(...pool.knocks.map((one) => knockRow(one, pool.now)));
  }

  // The graph.
  const nodes = pick(pool);
  $("graph").toggleAttribute("hidden", nodes.length === 0);
  $("legend").hidden = nodes.length === 0;
  $("graph-note").hidden = nodes.length > 0;
  drawGraph($("graph"), nodes, showBuild);

  // The days.
  const days = span(pool);
  const { most, first } = drawDays(days);
  $("days").hidden = !worthShowing(days);
  $("days-most").textContent = most;
  $("days-first").textContent = first;

  // The queue.
  $("queue-note").textContent =
    pool.queue.length === 0 ? "Nobody is waiting." : "The most credit goes first.";
  $("queue").replaceChildren(
    ...pool.queue.map((one) =>
      html(
        "li",
        { style: `--who: ${colourOf(one.member)}` },
        html("b", {}, one.member),
        html("code", {}, one.name),
        html(
          "span",
          {},
          `${credit(one.credit)}, ${one.system}, asked ${ago(pool.now - one.since)}`,
        ),
      ),
    ),
  );

  // The board. Drawn again only when it changed, so that a button that
  // asks once more is still there for the second press.
  const board = JSON.stringify(
    pool.members.map((one) => [
      one.id,
      one.admin,
      cpuTime(one.brought),
      cpuTime(one.eaten),
      cpuTime(one.standby),
      credit(one.credit),
      one.machines,
    ]),
  );
  if (board !== drawnBoard) {
    drawnBoard = board;
    const ranked = [...pool.members].sort((a, b) => b.credit - a.credit);
    $("board").replaceChildren(
      ...ranked.map((member) => boardRow(member, colourOf(member.name), pool.admin)),
    );
    $("awards").textContent = awards(pool.members);
  }

  // Ways in.
  const invite = `${location.origin}/join/${pool.invite}`;
  if ($("invite").dataset.link !== invite) {
    $("invite").dataset.link = invite;
    $("invite").replaceChildren(command(invite));
  }
  $("invite-note").textContent = DOORS[pool.door].says;
  $("door").hidden = !pool.admin;
  $("door").querySelector(`[value=${pool.door}]`).checked = true;
  $("door-danger").hidden = pool.door !== "anyone";
  $("rotate-row").hidden = !pool.admin;
  $("listing").hidden = !pool.admin;
  $("listing").querySelector("input").checked = pool.listing === "listed";
}

$("stove").replaceChildren(
  ...noted(
    "On the stove",
    "Builds that are under way, waiting for a machine, or finished in the last half hour. When there are many, the oldest are left out.",
    "Press a build to see more about it.",
  ),
);
$("days-title").replaceChildren(
  ...noted(
    "Built per day",
    "The CPU time of everything this potluck's machines built, counted as on the reference machine.",
    "Builds that failed and builds on your own machines are in it too. Days start at midnight UTC.",
    "Press a bar to see which machines built, and whom for.",
  ),
);
$("standing").replaceChildren(
  ...noted(
    "Who goes first",
    "Building for others earns credit, and so does a machine that is on and ready, at a tenth of the rate. Your builds on other people's machines use it up.",
    "The columns are from the last seven days. Credit and debt halve every week, so older help still counts a little.",
    "A build between your own machines costs and earns nothing.",
  ),
);
$("board-head").append(
  ...["Member", ...PARTS.map(([label]) => label), "Credit", ""].map((label) =>
    html("th", { scope: "col" }, label),
  ),
);
$("door").append(
  ...Object.entries(DOORS).map(([door, { label }]) =>
    html(
      "label",
      {},
      html("input", {
        type: "radio",
        name: "door",
        value: door,
        change: () => api(`${path}/door`, { door }),
      }),
      label,
    ),
  ),
);
$("listing").append(
  listingBox({
    change: ({ target }) => api(`${path}/listing`, { listing: listing(target.checked) }),
  }),
);
$("rotate-row").append(...noted("What changes?", "The old link stops working. Members stay in."));
$("rotate").addEventListener("click", () => api(`${path}/invite`, {}));

const makeCode = html("button", { type: "button", class: "button" }, "Add a machine");
makeCode.addEventListener("click", async () => {
  const { code } = await api("code", {});
  $("bring").replaceChildren(
    html("p", { class: "small" }, "Run this on the machine. The code works once, for ten minutes."),
    command(`potluck join ${location.origin}/code/${code}`),
    install(),
  );
});
$("bring").append(makeCode);

try {
  await draw();
  live(draw);
} catch (error) {
  $("title").textContent = error.status === UNAUTHORIZED ? "Members only" : "Not here";
  $("summary").textContent = `${error.message}.`;
  if (error.status === UNAUTHORIZED) {
    $("summary").textContent =
      "This browser is not signed in. Open the invite you were sent, or run this on one of your machines:";
    $("summary").after(command("potluck open"));
    $("pots").remove();
  }
  document.querySelectorAll("main > section:not(.table)").forEach((section) => section.remove());
}
