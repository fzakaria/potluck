// What talks to what during one build, a step at a time. Each step says
// which wires carry something, and which way.
import { $, svg } from "./common.js";

// Where each thing stands. Its words are under its icon.
const NODES = {
  coordinator: { x: 200, y: 28, title: "coordinator", under: "knows who is in" },
  relay: { x: 200, y: 146, title: "relay", under: "run by n0" },
  cache: { x: 340, y: 28, title: "cache.nixos.org", under: "inputs" },
  yourRouter: { x: 60, y: 240, title: "your router", under: "lets calls out" },
  theirRouter: { x: 340, y: 240, title: "their router", under: "lets calls out" },
  you: { x: 60, y: 346, title: "your laptop", under: "runs nix build" },
  friend: { x: 340, y: 346, title: "otter-box", under: "has room" },
};

// Drawn around 0 0, about 40 wide.
const ROUTER = "M-19-1h38v15h-38zM-12-1v-15M12-1v-15M-11 7h1M-3 7h1M5 7h8";
const ICONS = {
  coordinator: "M-15-15h30v34h-30zM-7-19h14v8h-14zM-9-3l2 2 4-4M1-3h8M-9 7l2 2 4-4M1 7h8",
  relay: "M-18 0a18 18 0 1 0 36 0a18 18 0 1 0-36 0M-9-5h17l-5-5M9 5h-17l5 5",
  cache: "M-16-13a16 6 0 0 1 32 0v26a16 6 0 0 1-32 0zM-16-13a16 6 0 0 0 32 0M-16 0a16 6 0 0 0 32 0",
  yourRouter: ROUTER,
  theirRouter: ROUTER,
  you: "M-16-16h32v23h-32zM-22 7h44l-4 7h-36z",
  friend: "M-14-19h28v38h-28zM-8-11h16M-8-4h16M-8 11h1M6 11h2",
};
const LABEL = { title: 34, under: 48 };
const MACHINES = new Set(["you", "friend"]);

// Each wire is drawn from its first end to its second.
const WIRES = {
  yourDoor: ["you", "yourRouter"],
  theirDoor: ["friend", "theirRouter"],
  yourLine: ["yourRouter", "coordinator"],
  theirLine: ["theirRouter", "coordinator"],
  yourRelay: ["yourRouter", "relay"],
  theirRelay: ["theirRouter", "relay"],
  direct: ["yourRouter", "theirRouter"],
  inputs: ["theirRouter", "cache"],
};

// A wire's name alone carries from its first end to its second. With a
// minus sign in front it carries the other way, and both is both.
const both = (...wires) => wires.flatMap((wire) => [wire, `-${wire}`]);

const STEPS = [
  {
    title: "Everybody calls out",
    text: "Each machine opens a connection to the coordinator and one to a relay, and keeps both open. Home routers allow calls going out, so nobody has to forward a port.",
    flows: both("yourDoor", "theirDoor", "yourLine", "theirLine", "yourRelay", "theirRelay"),
  },
  {
    title: "Who has room?",
    text: "Your laptop is full. It tells the coordinator what it wants to build, and hears back: otter-box, its public key, and the relay it is on. Otter-box is told to expect your key. The coordinator sees package names and never the files.",
    flows: [...both("yourDoor", "yourLine"), "-theirLine", "-theirDoor"],
  },
  {
    title: "Meet on the relay",
    text: "Your laptop calls otter-box through the relay, which works behind any router. The two check each other's keys and encrypt everything between them. The relay passes on bytes that it cannot read, as a DERP server does for Tailscale.",
    flows: both("yourDoor", "theirDoor", "yourRelay", "theirRelay"),
  },
  {
    title: "Punch a hole",
    text: "Over the relay, each side tells the other its public address, and both send there at once. To each router, what comes in now looks like the answer to what just went out, so it lets it through. From here the two talk directly.",
    flows: both("yourDoor", "theirDoor", "direct"),
  },
  {
    title: "When the hole does not open",
    text: "Some routers pick a new port for every destination, and then the packets miss each other. Nothing breaks: the two stay on the relay, still encrypted, only slower. Builds cope well with that, because little has to travel, as the next step shows.",
    flows: both("yourDoor", "theirDoor", "yourRelay", "theirRelay", "direct"),
    missed: true,
  },
  {
    title: "Build",
    text: "The recipe goes to otter-box, and Nix there fetches what the build needs from the public cache. Your laptop sends only what the cache does not have.",
    flows: ["yourDoor", "direct", "-theirDoor", "-inputs"],
  },
  {
    title: "Bring it home",
    text: "The result comes back the same way into your Nix store. Otter-box reports how much CPU time it spent, and the coordinator moves that much credit from you to Otter.",
    flows: ["theirDoor", "-direct", "-yourDoor", "theirLine"],
  },
];

function drawWire([name, [from, to]]) {
  const [a, b] = [NODES[from], NODES[to]];
  const line = (more) => svg("line", { x1: a.x, y1: a.y, x2: b.x, y2: b.y, ...more });
  return svg(
    "g",
    { "data-wire": name },
    line({ class: "wire" }),
    line({ class: "carries", "data-flow": name }),
    line({ class: "carries back", "data-flow": `-${name}` }),
  );
}

function drawNode([id, { x, y, title, under }]) {
  return svg(
    "g",
    { transform: `translate(${x} ${y})`, class: MACHINES.has(id) ? "place machine" : "place" },
    svg("path", { d: ICONS[id], class: "icon" }),
    svg("text", { y: LABEL.title }, title),
    svg("text", { y: LABEL.under, class: "under" }, under),
  );
}

let at = 0;

function show() {
  const step = STEPS[at];
  const flows = new Set(step.flows);

  for (const line of $("wires").querySelectorAll("[data-flow]")) {
    line.classList.toggle("on", flows.has(line.dataset.flow));
  }
  for (const wire of $("wires").querySelectorAll("[data-wire]")) {
    const { wire: name } = wire.dataset;
    wire.classList.toggle("missed", Boolean(step.missed) && name === "direct");
  }

  $("wire-count").textContent = `${at + 1} of ${STEPS.length}`;
  $("wire-title").textContent = step.title;
  $("wire-text").textContent = step.text;
  $("wire-back").disabled = at === 0;
  $("wire-next").textContent = at === STEPS.length - 1 ? "Start over" : "Next";
}

$("wires").append(...Object.entries(WIRES).map(drawWire), ...Object.entries(NODES).map(drawNode));
$("wire-back").addEventListener("click", () => {
  at -= 1;
  show();
});
$("wire-next").addEventListener("click", () => {
  at = (at + 1) % STEPS.length;
  show();
});
show();
