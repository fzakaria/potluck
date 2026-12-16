// Draws the page from EXAMPLE. Text goes in as text, never as markup:
// in the real page the names are typed by members.
const SVG = "http://www.w3.org/2000/svg";
const TICK_MS = 1000;
const PROGRESS_PER_TICK = 0.012;

const $ = (id) => document.getElementById(id);
const colourOf = (name) =>
  `var(--${EXAMPLE.members.find((member) => member.name === name)?.colour ?? "muted"})`;
const machine = (name) => EXAMPLE.machines.find((one) => one.name === name);

function html(tag, attributes = {}, ...children) {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  element.append(...children);
  return element;
}

function svg(tag, attributes = {}, ...children) {
  const element = document.createElementNS(SVG, tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  element.append(...children);
  return element;
}

// --- The table -------------------------------------------------------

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

function pot(one) {
  const width = POT.least + POT.perDoubling * Math.log2(one.cores);
  const height = width * POT.height;
  const left = (170 - width) / 2;
  const top = 150 - height;
  const colour = colourOf(one.owner);
  const picture = svg("svg", STAND);

  if (one.building) picture.append(steam(85, top - width * 0.19 - 6));

  picture.append(
    svg("path", {
      d: `M${left - 9} ${top + height * 0.25}h12M${left + width - 3} ${top + height * 0.25}h12`,
      stroke: colour,
      "stroke-width": 7,
      "stroke-linecap": "round",
    }),
    svg("path", {
      d: `M${left} ${top}h${width}v${height * 0.7}a${height * 0.3} ${height * 0.3} 0 0 1-${height * 0.3} ${height * 0.3}H${left + height * 0.3}a${height * 0.3} ${height * 0.3} 0 0 1-${height * 0.3}-${height * 0.3}z`,
      fill: colour,
    }),
    svg("path", { d: `M${left} ${top}h${width}v6H${left}z`, class: "rim" }),
    svg("path", {
      d: `M${left + 1} ${top - 1}a${width / 2 - 1} ${width * 0.16} 0 0 1 ${width - 2} 0z`,
      fill: colour,
      class: one.building ? "lid rattling" : "lid",
    }),
    svg("circle", { cx: 85, cy: top - width * 0.16 - 2, r: 4, class: "knob" }),
  );
  return picture;
}

function teacup(one) {
  const colour = colourOf(one.owner);
  const picture = svg("svg", STAND);
  if (one.building) picture.append(steam(85, 102));

  picture.append(
    svg("ellipse", { cx: 85, cy: 146, rx: 36, ry: 5, class: "saucer" }),
    svg("path", { d: "M106 116c16-4 16 18-2 16", fill: "none", stroke: colour, "stroke-width": 5 }),
    svg("path", { d: "M62 110h46v12a22 22 0 0 1-22 22h-2a22 22 0 0 1-22-22z", fill: colour }),
    svg("path", { d: "M62 110h46v5H62z", class: "rim" }),
  );
  return picture;
}

$("pots").append(
  ...EXAMPLE.machines.map((one) =>
    html(
      "li",
      {},
      one.tab ? teacup(one) : pot(one),
      html("b", {}, one.name),
      html("span", {}, `${one.owner}, ${one.cores} cores`),
      html("span", { class: "system" }, one.system),
      html("span", { class: one.building ? "busy" : "idle" }, one.building ?? "free"),
    ),
  ),
);

// --- The graph -------------------------------------------------------

const NODE = { width: 138, height: 46, across: 48, down: 14, ring: 5 };

// A node's column is the longest way to it from a node with no needs.
function columns(nodes) {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const depth = (node) => 1 + Math.max(-1, ...(node.needs ?? []).map((id) => depth(byId.get(id))));
  const result = [];
  for (const node of nodes) (result[depth(node)] ??= []).push(node);
  return result;
}

function drawGraph({ nodes, owner, root }) {
  $("graph-owner").textContent = owner;
  $("graph-root").textContent = root;

  const laidOut = columns(nodes);
  const rows = Math.max(...laidOut.map((column) => column.length));
  const step = { x: NODE.width + NODE.across, y: NODE.height + NODE.down };
  const size = { x: laidOut.length * step.x - NODE.across + 2, y: rows * step.y - NODE.down + 2 };

  const at = new Map();
  laidOut.forEach((column, x) => {
    const top = (size.y - (column.length * step.y - NODE.down)) / 2;
    column.forEach((node, y) => at.set(node.id, { x: 1 + x * step.x, y: top + y * step.y }));
  });

  const edges = nodes.flatMap((node) =>
    (node.needs ?? []).map((need) => {
      const from = at.get(need);
      const to = at.get(node.id);
      const start = { x: from.x + NODE.width, y: from.y + NODE.height / 2 };
      const end = { x: to.x, y: to.y + NODE.height / 2 };
      const bend = NODE.across / 2;
      return svg("path", {
        d: `M${start.x} ${start.y}C${start.x + bend} ${start.y} ${end.x - bend} ${end.y} ${end.x} ${end.y}`,
        class: "edge",
      });
    }),
  );

  const boxes = nodes.map((node) => {
    const { x, y } = at.get(node.id);
    const group = svg("g", { transform: `translate(${x} ${y})`, class: `node ${node.state}` });
    group.append(svg("rect", { width: NODE.width, height: NODE.height, rx: 9 }));

    const title = svg("text", { x: 12, y: 19, class: "title" }, node.id);
    const builder = node.by ? machine(node.by) : null;
    const under = builder ? builder.name : "waiting";
    group.append(title, svg("text", { x: 12, y: 35, class: "under" }, under));

    if (node.state === "building") {
      const bar = svg("rect", {
        x: 0,
        y: NODE.height - NODE.ring,
        width: NODE.width * node.progress,
        height: NODE.ring,
        rx: 2.5,
        fill: colourOf(builder.owner),
        class: "progress",
      });
      node.bar = bar;
      group.append(bar);
    }
    return group;
  });

  const graph = $("graph");
  graph.setAttribute("viewBox", `0 0 ${size.x} ${size.y}`);
  graph.style.minWidth = `${size.x}px`;
  graph.append(...edges, ...boxes);
}

drawGraph(EXAMPLE.graph);

// --- The lists -------------------------------------------------------

$("queue").append(
  ...EXAMPLE.queue.map(({ member, wants, why }) =>
    html(
      "li",
      { style: `--who: ${colourOf(member)}` },
      html("b", {}, member),
      html("code", {}, wants),
      html("span", {}, why),
    ),
  ),
);

const most = Math.max(...EXAMPLE.members.flatMap(({ brought, ate }) => [brought, ate]));

$("board").append(
  ...EXAMPLE.members.map(({ name, brought, ate, credit }) => {
    const bar = (kind, hours) =>
      html(
        "span",
        { class: `bar ${kind}` },
        html("i", { style: `width: ${(hours / most) * 100}%` }),
        html("em", {}, `${hours} h ${kind}`),
      );
    return html(
      "li",
      { style: `--who: ${colourOf(name)}` },
      html("b", {}, name),
      html("span", { class: "bars" }, bar("brought", brought), bar("ate", ate)),
      html("strong", {}, credit > 0 ? `+${credit}` : `${credit}`),
    );
  }),
);

$("awards").textContent =
  "This week: juniper set the table, otter had seconds, and wren's phone built 31 man pages.";

// --- What moves ------------------------------------------------------

$("bring").addEventListener("click", ({ target }) => {
  const cooking = target.getAttribute("aria-pressed") === "false";
  target.setAttribute("aria-pressed", String(cooking));
  target.textContent = cooking ? "Stop" : "Start cooking in this tab";
  $("bring-status").textContent = cooking
    ? "In the mock-up nothing starts. Here the page would show its build and what it earned."
    : "Uses 2 cores and up to 1 GB of memory until you close the tab.";
});

if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
  setInterval(() => {
    for (const node of EXAMPLE.graph.nodes) {
      if (!node.bar) continue;
      node.progress = node.progress >= 0.96 ? 0.05 : node.progress + PROGRESS_PER_TICK;
      node.bar.setAttribute("width", NODE.width * node.progress);
    }
  }, TICK_MS);
}
