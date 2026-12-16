// The build graph: derivations as boxes, from what is needed first, on
// the left, to what was asked for.
import { svg } from "./common.js";

const NODE = { width: 168, height: 46, across: 44, down: 12, bar: 4 };

/** The most letters of a name that fit in a box. */
const TITLE_LIMIT = 22;

const shorten = (text) => (text.length > TITLE_LIMIT ? `${text.slice(0, TITLE_LIMIT - 1)}…` : text);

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
 * nodes that are in the list.
 */
export function drawGraph(into, nodes) {
  if (nodes.length === 0) {
    into.replaceChildren();
    return;
  }

  const byId = new Map(nodes.map((node) => [node.id, node]));
  const laidOut = columns(nodes, byId);
  const rows = Math.max(1, ...laidOut.map((column) => column.length));
  const step = { x: NODE.width + NODE.across, y: NODE.height + NODE.down };
  const size = { x: laidOut.length * step.x - NODE.across + 2, y: rows * step.y - NODE.down + 2 };

  const at = new Map();
  laidOut.forEach((column, x) => {
    const top = (size.y - (column.length * step.y - NODE.down)) / 2;
    column.forEach((node, y) => at.set(node.id, { x: 1 + x * step.x, y: top + y * step.y }));
  });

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
      { transform: `translate(${x} ${y})`, class: `node ${node.state}` },
      svg("title", {}, `${node.title}: ${node.under}`),
      svg("rect", { width: NODE.width, height: NODE.height, rx: 9 }),
      svg("text", { x: 12, y: 19, class: "title" }, shorten(node.title)),
      svg("text", { x: 12, y: 35, class: "under" }, node.under),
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
}
