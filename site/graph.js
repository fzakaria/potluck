// The build graph: derivations as boxes, from what is needed first, on
// the left, to what was asked for.
import { svg } from "./common.js";

const NODE = { width: 168, height: 46, across: 44, down: 12, bar: 4 };

/** How many builds that have no lines go side by side. */
const LOOSE_ACROSS = 3;

/** Between a box's edge and its words. */
const PADDING = 12;

/** Cut a text that is on the page until it fits in its box. */
function fit(element) {
  const whole = element.textContent;
  let length = whole.length;
  while (length > 1 && element.getComputedTextLength() > NODE.width - 2 * PADDING) {
    length -= 1;
    element.textContent = `${whole.slice(0, length)}…`;
  }
}

// A node's column is the longest way to it from a node with no needs.
// Derivations cannot need each other in a circle, so the walk ends.
function columns(nodes, byId) {
  const known = new Map();
  const depth = (node) => {
    if (!known.has(node.id)) {
      const needs = node.needs.map((id) => depth(byId.get(id)));
      known.set(node.id, 1 + Math.max(-1, ...needs));
    }
    return known.get(node.id);
  };

  const result = [];
  for (const node of nodes) {
    (result[depth(node)] ??= []).push(node);
  }
  return result;
}

/**
 * Draw `nodes` into the SVG element `into`. A node is
 * `{ id, title, under, state, colour, needs }`, and `needs` names only
 * nodes that are in the list. A press on a node calls `open` with its id.
 */
export function drawGraph(into, nodes, open) {
  if (nodes.length === 0) {
    into.replaceChildren();
    return;
  }

  const byId = new Map(nodes.map((node) => [node.id, node]));
  // What has no line to anything goes below the rest, side by side.
  const needed = new Set(nodes.flatMap((node) => node.needs));
  const isLoose = (node) => node.needs.length === 0 && !needed.has(node.id);
  const loose = nodes.filter(isLoose);
  const laidOut = columns(
    nodes.filter((node) => !isLoose(node)),
    byId,
  );

  const rows = Math.max(0, ...laidOut.map((column) => column.length));
  const step = { x: NODE.width + NODE.across, y: NODE.height + NODE.down };
  const across = Math.max(laidOut.length, Math.min(loose.length, LOOSE_ACROSS));
  const looseRows = Math.ceil(loose.length / across);
  const linkedHeight = rows * step.y;
  const size = {
    x: across * step.x - NODE.across + 2,
    y: (rows + looseRows) * step.y - NODE.down + 2,
  };

  const at = new Map();
  laidOut.forEach((column, x) => {
    const top = 1 + (linkedHeight - column.length * step.y) / 2;
    column.forEach((node, y) => at.set(node.id, { x: 1 + x * step.x, y: top + y * step.y }));
  });
  loose.forEach((node, index) =>
    at.set(node.id, {
      x: 1 + (index % across) * step.x,
      y: 1 + linkedHeight + Math.floor(index / across) * step.y,
    }),
  );

  const edges = nodes.flatMap((node) =>
    node.needs.map((need) => {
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
    return svg(
      "g",
      {
        transform: `translate(${x} ${y})`,
        class: `node ${node.state}`,
        role: "button",
        tabindex: 0,
        click: () => open(node.id),
        keydown: (event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            open(node.id);
          }
        },
      },
      svg("title", {}, `${node.title}: ${node.under}`),
      svg("rect", { width: NODE.width, height: NODE.height, rx: 9 }),
      svg("text", { x: PADDING, y: 19, class: "title" }, node.title),
      svg("text", { x: PADDING, y: 35, class: "under" }, node.under),
      node.state === "building" &&
        svg("rect", {
          x: 10,
          y: NODE.height - NODE.bar - 1,
          width: 36,
          height: NODE.bar,
          rx: 2,
          fill: node.colour,
          class: "progress",
        }),
    );
  });

  into.setAttribute("viewBox", `0 0 ${size.x} ${size.y}`);
  // As wide as its boxes: a small graph is not blown up, and a large one
  // scrolls.
  into.style.width = `${size.x}px`;
  into.replaceChildren(...edges, ...boxes);
  into.querySelectorAll(".node text").forEach(fit);
}
