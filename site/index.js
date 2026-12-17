import {
  $,
  api,
  count,
  cpuTime,
  enamel,
  html,
  listing,
  listingBox,
  onSubmit,
  plainPot,
  seat,
} from "./common.js";

// The table on the front page is set with made-up machines.
const EXAMPLE = [
  ["big-tower", "alice", 256, 512, ["firefox-147.0", "llvm-21.1.8"]],
  ["workstation", "bob", 64, 128, ["webkitgtk-2.52"]],
  ["mini", "charlie", 10, 32, []],
  ["laptop", "alice", 16, 64, []],
  ["old-laptop", "dana", 8, 16, ["tzdata-2026c"]],
  ["raspberry-pi", "dana", 4, 8, ["man-pages-6.17"]],
];
const OWNERS = ["alice", "bob", "charlie", "dana"];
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

$("listing").replaceWith(listingBox({ name: "listed", checked: true }));

onSubmit($("create"), async ({ listed, ...fields }) => {
  const { slug } = await api("create", { ...fields, listing: listing(listed) });
  location.href = `/p/${slug}`;
});

// People paste the whole link as often as the code.
onSubmit($("join"), async ({ invite }) => {
  location.href = `/join/${encodeURIComponent(invite.trim().split("/").pop())}`;
});

// --- The public list -------------------------------------------------

/** How many of a potluck's pots fit in its row. */
const POTS_SHOWN = 6;

/** With fewer potlucks than this, nobody needs a count. */
const WORTH_COUNTING = 5;

/** CPU time below this many seconds is left out. */
const WORTH_SAYING = 60;

function listedRow({ name, members, machines, systems, week }, index) {
  const cores = Math.round(machines.reduce((sum, cpus) => sum + cpus, 0));
  const facts = [
    count(members, "member"),
    count(machines.length, "machine"),
    systems.join(", "),
    `${count(week.builds, "build")} this week`,
    week.cost >= WORTH_SAYING && `${cpuTime(week.cost)} of CPU time`,
  ].filter(Boolean);
  return html(
    "li",
    {},
    html("div", {}, html("b", {}, name), html("span", { class: "small" }, facts.join(" · "))),
    html(
      "div",
      { class: "few-pots" },
      ...machines.slice(0, POTS_SHOWN).map((cpus) => plainPot(cpus, enamel(index))),
    ),
    html("strong", {}, count(cores, "core")),
  );
}

api("listed")
  .then(({ totals, listed }) => {
    $("largest").hidden = listed.length === 0;
    $("listed").append(...listed.map(listedRow));
    if (totals.potlucks >= WORTH_COUNTING) {
      $("totals").textContent =
        `${totals.potlucks} potlucks so far. ${totals.active} of them built something this week.`;
    }
  })
  .catch(console.warn);

const me = await api("me").catch(() => null);
if (me) {
  document.querySelectorAll(".newcomer").forEach((field) => field.remove());
  $("yours").hidden = me.potlucks.length === 0;
  $("potlucks").append(
    ...me.potlucks.map(({ slug, name }) => html("li", {}, html("a", { href: `/p/${slug}` }, name))),
  );
}
