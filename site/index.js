import { $, api, enamel, html, onSubmit, seat } from "./common.js";

// The table on the front page is set with made-up machines.
const EXAMPLE = [
  ["leviathan", "farid", 256, 512, ["firefox-147.0", "llvm-21.1.8"]],
  ["otter-box", "otter", 64, 128, ["webkitgtk-2.52"]],
  ["mini", "juniper", 10, 32, []],
  ["nyx", "farid", 16, 64, []],
  ["old-thinkpad", "wren", 8, 16, ["tzdata-2026c"]],
  ["raspberry-pi", "wren", 4, 8, ["man-pages-6.17"]],
];
const OWNERS = ["farid", "otter", "juniper", "wren"];
const MIB_PER_GIB = 1024;
const CPUS_PER_BUILD = 4;

$("pots").append(
  ...EXAMPLE.map(([name, owner, cpus, gib, building]) => {
    const offer = {
      cpus,
      memory_mib: gib * MIB_PER_GIB,
      slots: Math.floor(cpus / CPUS_PER_BUILD),
    };
    return seat({ name, owner, building, offer }, enamel(OWNERS.indexOf(owner)));
  }),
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
