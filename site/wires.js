// What talks to what during one build, a step at a time. Each step says
// which wires carry something, and which way.
import { $, svg } from "./common.js";

const BOX = { width: 122, height: 46 };
const NODES = {
  coordinator: { x: 200, y: 34, title: "coordinator", under: "knows who is in" },
  relay: { x: 200, y: 152, title: "relay", under: "run by n0" },
  cache: { x: 337, y: 34, title: "cache.nixos.org", under: "inputs" },
  yourRouter: { x: 63, y: 226, title: "your router", under: "lets calls out" },
  theirRouter: { x: 337, y: 226, title: "their router", under: "lets calls out" },
  you: { x: 63, y: 322, title: "your laptop", under: "runs nix build" },
  friend: { x: 337, y: 322, title: "otter-box", under: "has room" },
};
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
const DIRECT = {
  out: ["yourDoor", "direct", "-theirDoor"],
  home: ["theirDoor", "-direct", "-yourDoor"],
};
const RELAYED = {
  out: ["yourDoor", "yourRelay", "-theirRelay", "-theirDoor"],
  home: ["theirDoor", "theirRelay", "-yourRelay", "-yourDoor"],
};

const STEPS = [
  {
    title: "Everybody calls out",
    text: () =>
      "Each machine opens a connection to the coordinator and one to a relay, and keeps both open. Home routers allow calls going out, so nobody has to forward a port.",
    flows: () => both("yourDoor", "theirDoor", "yourLine", "theirLine", "yourRelay", "theirRelay"),
  },
  {
    title: "Who has room?",
    text: () =>
      "Your laptop is full. It tells the coordinator what it wants to build, and hears back: otter-box, its public key, and the relay it is on. Otter-box is told to expect your key. The coordinator sees package names and never the files.",
    flows: () => [...both("yourDoor", "yourLine"), "-theirLine", "-theirDoor"],
  },
  {
    title: "Meet on the relay",
    text: () =>
      "Your laptop calls otter-box through the relay, which works behind any router. The two check each other's keys and encrypt everything between them. The relay passes on bytes that it cannot read, as a DERP server does for Tailscale.",
    flows: () => both("yourDoor", "theirDoor", "yourRelay", "theirRelay"),
  },
  {
    title: "Punch a hole",
    text: (strict) =>
      strict
        ? "Over the relay, each side tells the other its public address, and both send there at once. This router picks a new port for every destination, so the packets miss each other. The relay stays."
        : "Over the relay, each side tells the other its public address, and both send there at once. To each router, what comes in now looks like the answer to what just went out, so it lets it through.",
    flows: () => both("yourDoor", "theirDoor", "direct"),
    missed: (strict) => strict,
  },
  {
    title: "Build",
    text: (strict) =>
      `The recipe goes ${strict ? "over the relay" : "straight to otter-box"}, and Nix there fetches what the build needs from the public cache. Your laptop sends only what the cache does not have.`,
    flows: (strict) => [...(strict ? RELAYED : DIRECT).out, "-inputs", "-theirDoor"],
  },
  {
    title: "Bring it home",
    text: (strict) =>
      `The result comes back ${strict ? "over the relay" : "the same direct way"} into your Nix store. Otter-box reports how much CPU time it spent, and the coordinator moves that much credit from you to Otter.`,
    flows: (strict) => [...(strict ? RELAYED : DIRECT).home, "theirLine"],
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
    svg("rect", {
      x: -BOX.width / 2,
      y: -BOX.height / 2,
      width: BOX.width,
      height: BOX.height,
      rx: 9,
    }),
    svg("text", { y: -2, class: "title" }, title),
    svg("text", { y: 14, class: "under" }, under),
  );
}

let at = 0;

function show() {
  const strict = $("strict").checked;
  const step = STEPS[at];
  const flows = new Set(step.flows(strict));
  const missed = step.missed?.(strict) ?? false;

  for (const line of $("wires").querySelectorAll("[data-flow]")) {
    line.classList.toggle("on", flows.has(line.dataset.flow));
  }
  for (const wire of $("wires").querySelectorAll("[data-wire]")) {
    const { wire: name } = wire.dataset;
    wire.classList.toggle("missed", missed && name === "direct");
  }

  $("wire-count").textContent = `${at + 1} of ${STEPS.length}`;
  $("wire-title").textContent = step.title;
  $("wire-text").textContent = step.text(strict);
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
$("strict").addEventListener("change", show);
show();
