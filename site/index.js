import { $, api, enamel, html, onSubmit, seat } from "./common.js";

// The table on the front page is set with made-up machines.
const EXAMPLE = [
  ["leviathan", "farid", 256, "x86_64-linux", ["firefox-147.0", "llvm-21.1.8"]],
  ["otter-box", "otter", 64, "x86_64-linux", ["webkitgtk-2.52"]],
  ["mini", "juniper", 10, "aarch64-linux", []],
  ["nyx", "farid", 16, "x86_64-linux", []],
  ["old-thinkpad", "wren", 4, "x86_64-linux", ["tzdata-2026c"]],
  ["wren's phone", "wren", 2, "aarch64-linux", ["man-pages-6.17"], "tab"],
];
const OWNERS = ["farid", "otter", "juniper", "wren"];

$("pots").append(
  ...EXAMPLE.map(([name, owner, cpus, system, building, kind]) =>
    seat(
      { name, owner, building, offer: { cpus, kind, systems: [system] } },
      enamel(OWNERS.indexOf(owner)),
    ),
  ),
);

onSubmit($("create"), async (fields) => {
  const { slug } = await api("create", fields);
  location.href = `/p/${slug}`;
});

// People paste the whole link as often as the code.
onSubmit($("join"), async ({ invite }) => {
  location.href = `/join/${encodeURIComponent(invite.trim().split("/").pop())}`;
});

const me = await api("me").catch(() => null);
if (me) {
  document.querySelectorAll(".newcomer").forEach((field) => field.remove());
  $("yours").hidden = me.potlucks.length === 0;
  $("potlucks").append(
    ...me.potlucks.map(({ slug, name }) => html("li", {}, html("a", { href: `/p/${slug}` }, name))),
  );
}
