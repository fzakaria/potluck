import {
  $,
  ago,
  api,
  command,
  cpuTime,
  credit,
  enamel,
  gigabytes,
  html,
  lastPart,
  live,
  install,
  seat,
  UNAUTHORIZED,
} from "./common.js";
import { drawGraph } from "./graph.js";

const slug = lastPart();
const path = `potluck/${encodeURIComponent(slug)}`;

/** How many builds the graph shows, and for how long after they end. */
const GRAPH_LIMIT = 24;
const GRAPH_SECONDS = 30 * 60;

const state = ({ ended, outcome }) => {
  if (outcome === "failed") {
    return "failed";
  }
  return ended ? "done" : "building";
};

function graphNodes({ jobs, queue, now }, colourOf) {
  const nodes = new Map();
  for (const one of queue) {
    nodes.set(one.derivation, {
      title: one.name,
      under: `${one.member} is waiting`,
      state: "waiting",
      inputs: one.inputs,
    });
  }
  // Newest first, so a build that was tried twice shows its last try.
  for (const job of jobs) {
    const recent = !job.ended || now - job.ended < GRAPH_SECONDS;
    if (!recent || nodes.has(job.derivation) || nodes.size >= GRAPH_LIMIT) {
      continue;
    }
    nodes.set(job.derivation, {
      title: job.name,
      under: job.cost == null ? job.worker : `${job.worker}, ${cpuTime(job.cost)}`,
      state: state(job),
      colour: colourOf(job.owner),
      inputs: job.inputs,
    });
  }
  return [...nodes].map(([id, node]) => ({
    ...node,
    id,
    needs: node.inputs.filter((input) => nodes.has(input)),
  }));
}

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

function boardRow(member, most, colour, admin) {
  const bar = (kind, seconds) =>
    html(
      "span",
      { class: `bar ${kind}` },
      html("i", { style: `width: ${most > 0 ? (seconds / most) * 100 : 0}%` }),
      html("em", {}, `${cpuTime(seconds)} ${kind}`),
    );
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
    "li",
    { style: `--who: ${colour}` },
    html(
      "span",
      { class: "who" },
      html("b", {}, member.name),
      member.admin && html("em", {}, "admin"),
    ),
    html(
      "span",
      { class: "bars" },
      bar("built", member.brought),
      bar("ready", member.standby),
      bar("used", member.eaten),
    ),
    html("strong", {}, credit(member.credit)),
    html(
      "span",
      { class: "actions" },
      admin && !member.admin && promote,
      (admin || member.you) && remove,
    ),
  );
}

function awards(members) {
  const first = (key) => members.reduce((a, b) => (b[key] > a[key] ? b : a));
  const lines = [
    ["brought", (name) => `${name} did the most cooking`],
    ["eaten", (name) => `${name} had the most helpings`],
    ["standby", (name) => `${name} kept the stove warm`],
  ]
    .filter(([key]) => first(key)[key] > 0)
    .map(([key, line]) => line(first(key).name));
  return lines.length > 0 ? `This week ${lines.join(", ")}.` : "";
}

let drawnBoard = "";

// --- One machine -----------------------------------------------------

/** How often to ask again while a machine's details are open. */
const DETAILS_MS = 5000;

let shown;

function drawMachine(machine) {
  if (!machine) {
    $("machine").close();
    return;
  }

  const { offer, building } = machine;
  const heard = machine.heard_ago < 1 ? "just now" : `${machine.heard_ago} s ago`;
  const facts = [
    ["Owner", machine.owner],
    ["Heartbeat", html("span", {}, html("i", { class: "light on" }), ` answered ${heard}`)],
    ["Connected", ago(Date.now() / 1000 - machine.since)],
    ["Building", building.length > 0 ? building.join(", ") : machine.paused ? "paused" : "nothing"],
    ["Builds at once", `${building.length} of ${offer.slots} taken`],
    ["CPU", `${offer.cpus} cores, each ${offer.speed.toFixed(1)} times the reference machine's`],
    ["Memory", gigabytes(offer.memory_mib)],
    ["Systems", offer.systems.join(", ")],
    ["Features", offer.features.join(", ") || "none"],
  ];
  $("machine-name").textContent = machine.name;
  $("machine-facts").replaceChildren(
    ...facts.flatMap(([name, value]) => [html("dt", {}, name), html("dd", {}, value)]),
  );
}

async function refreshMachine() {
  const { machines } = await api(path);
  drawMachine(machines.find(({ key }) => key === shown));
}

async function showMachine(key) {
  shown = key;
  await refreshMachine();
  $("machine").showModal();
}

$("machine-close").addEventListener("click", () => $("machine").close());
// A click beside the window is a click on the dialog itself.
$("machine").addEventListener("click", ({ target }) => {
  if (target === $("machine")) {
    $("machine").close();
  }
});
setInterval(() => $("machine").open && refreshMachine().catch(console.warn), DETAILS_MS);

async function draw() {
  const pool = await api(path);
  const colours = new Map(pool.members.map(({ name }, index) => [name, enamel(index)]));
  const colourOf = (name) => colours.get(name);

  document.title = `${pool.name} on Potluck`;
  $("title").textContent = pool.name;
  $("where").replaceChildren(html("a", { href: "/me" }, pool.you));

  // The table.
  const cpus = pool.machines.reduce((sum, { offer }) => sum + offer.cpus, 0);
  const count = pool.machines.length;
  $("summary").textContent =
    count === 0
      ? "The table is set and nobody has brought a machine yet."
      : `${count} machine${count > 1 ? "s" : ""} and ${cpus} cores from ${new Set(pool.machines.map(({ owner }) => owner)).size} of ${pool.members.length} members.`;
  $("pots").classList.toggle("managed", pool.admin);
  $("pots").replaceChildren(
    ...pool.machines.map((machine) => {
      const place = seat(machine, colourOf(machine.owner), () => showMachine(machine.key));
      if (pool.admin && !machine.yours) {
        place.append(sure("Send away", () => api(`${path}/remove-machine`, { key: machine.key })));
      }
      return place;
    }),
  );

  // The graph.
  const nodes = graphNodes(pool, colourOf);
  $("graph").toggleAttribute("hidden", nodes.length === 0);
  $("legend").hidden = nodes.length === 0;
  $("graph-note").textContent =
    nodes.length === 0
      ? "Nothing in the last half hour. Builds show up here as they start."
      : "What is needed first is on the left.";
  drawGraph($("graph"), nodes);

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
    ]),
  );
  if (board !== drawnBoard) {
    drawnBoard = board;
    const most = Math.max(...pool.members.flatMap((one) => [one.brought, one.eaten, one.standby]));
    const ranked = [...pool.members].sort((a, b) => b.credit - a.credit);
    $("board").replaceChildren(
      ...ranked.map((member) => boardRow(member, most, colourOf(member.name), pool.admin)),
    );
    $("awards").textContent = awards(pool.members);
  }

  // Ways in.
  const invite = `${location.origin}/join/${pool.invite}`;
  if ($("invite").dataset.link !== invite) {
    $("invite").dataset.link = invite;
    $("invite").replaceChildren(command(invite));
  }
  $("rotate-row").hidden = !pool.admin;
}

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
  $("summary").textContent =
    error.status === UNAUTHORIZED
      ? "This browser is not signed in. Open the invite you were sent, or run `potluck open` on one of your machines."
      : `${error.message}.`;
  document.querySelectorAll("main > section:not(.table)").forEach((section) => section.remove());
}
