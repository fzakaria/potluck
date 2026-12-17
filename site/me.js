import {
  gigabytes,
  $,
  ago,
  api,
  command,
  cpuTime,
  credit,
  html,
  live,
  install,
  UNAUTHORIZED,
} from "./common.js";

function machineRow(machine) {
  const { key, name, offer, online, paused, building, seen } = machine;
  const size = offer && `${offer.cpus} cores, ${gigabytes(offer.memory_mib)}`;
  const lent = offer && `${size}, ${offer.slots} at once, ${offer.systems.join(" and ")}`;
  const state = !online
    ? `offline, last seen ${ago(Date.now() / 1000 - seen)}`
    : paused
      ? "paused"
      : !offer
        ? "online, sends builds and takes none"
        : building.length > 0
          ? `building ${building.join(", ")}`
          : "ready";

  const pause = html(
    "button",
    { type: "button", class: "quiet", click: () => api("machine/pause", { key, paused: !paused }) },
    paused ? "Resume" : "Pause",
  );
  return html(
    "li",
    {},
    html("i", { class: `light ${online ? (paused ? "paused" : "on") : "off"}` }),
    html("div", {}, html("b", {}, name), html("span", {}, state), lent && html("span", {}, lent)),
    html(
      "div",
      { class: "actions" },
      (offer || paused) && pause,
      sure("Remove", () => api("machine/remove", { key })),
    ),
  );
}

/** A button that asks once more before it acts. */
function sure(label, act) {
  const button = html("button", { type: "button", class: "quiet" }, label);
  button.addEventListener("click", () => {
    if (button.dataset.sure) {
      act();
      return;
    }
    button.dataset.sure = "yes";
    button.textContent = `${label}, really?`;
  });
  return button;
}

async function draw() {
  const me = await api("me");
  $("name").textContent = me.name;

  const ready = me.machines.filter(({ offer, paused }) => offer && !paused);
  const cpus = ready.reduce((sum, { offer }) => sum + offer.cpus, 0);
  const memory = ready.reduce((sum, { offer }) => sum + offer.memory_mib, 0);
  $("capacity").textContent =
    ready.length === 0
      ? "None of your machines is taking builds."
      : `You are lending ${cpus} cores and ${gigabytes(memory)} on ${ready.length} machine${ready.length > 1 ? "s" : ""}.`;

  $("machines").replaceChildren(
    ...(me.machines.length > 0
      ? me.machines.map(machineRow)
      : [html("li", { class: "small" }, "None yet. Make a code below and use it on a machine.")]),
  );

  $("waiting").textContent =
    me.waiting.length > 0 ? `Waiting to be let in: ${me.waiting.join(", ")}.` : "";

  const cells = (tag, ...values) => html("tr", {}, ...values.map((value) => html(tag, {}, value)));
  $("potlucks").replaceChildren(
    cells("th", "Potluck", "Built for others", "Ready", "Others built", "Credit"),
    ...me.potlucks.map((one) =>
      cells(
        "td",
        html("a", { href: `/p/${one.slug}` }, one.name),
        cpuTime(one.brought),
        cpuTime(one.standby),
        cpuTime(one.eaten),
        credit(one.credit),
      ),
    ),
  );
}

$("make-code").addEventListener("click", async () => {
  const { code, qr } = await api("code", {});
  const link = `${location.origin}/code/${code}`;
  $("new-code").replaceChildren(
    html("p", { class: "small" }, "On a phone, scan this with the camera:"),
    html("img", {
      class: "qr",
      src: `data:image/svg+xml,${encodeURIComponent(qr)}`,
      alt: "The link below, as a QR code",
    }),
    html("p", { class: "small" }, "Or open the link in the other browser:"),
    command(link),
    html("p", { class: "small" }, "On a machine, run:"),
    command(`potluck join ${link}`),
    install(),
  );
});

try {
  await draw();
  $("known").hidden = false;
  live(draw);
} catch (error) {
  if (error.status !== UNAUTHORIZED) {
    throw error;
  }
  $("stranger").hidden = false;
  $("open-command").append(command("potluck open"));
}
