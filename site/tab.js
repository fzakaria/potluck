// Lend this tab: a small Linux in the page, with a Nix of its own, that
// builds for the pool.
//
// The page is the worker. It speaks to the coordinator, takes clients'
// streams from its iroh endpoint, and joins each to a nix-daemon in the
// guest. The guest has no network but one host name, the binary cache's,
// which the page answers with fetch().
import { $, api, command, cpuTime, html, live, RUN, UNAUTHORIZED } from "./common.js";

const ASSETS = "@assets@";
const KEY = "potluck-key";

/** The host that the guest's Nix asks, and who answers. */
const CACHE_ROUTES = { "cache.nixos.org": "https://cache.nixos.org" };

/** Memory for the guest, and for it on a device that has 8 GB or more. */
const MEMORY_MIB = { usual: 1024, large: 2048 };
const LARGE_DEVICE_GB = 8;
const MOST_CPUS = 4;

/** How long a job may take to be announced, or to stop. */
const EXPECT_MS = 10_000;
const STOP_MS = 20_000;
const RECONNECT_MS = 3_000;

const status = (text) => ($("status").textContent = text);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// --- The guest -------------------------------------------------------

// Mounts the image with Nix, and lays the persistent disk over it. What
// a build leaves behind is there for the next visit. A new image starts
// with an empty disk, since the old one's database is about other paths.
const SETUP = `
set -e
version=${ASSETS.split("/").pop()}
mkdir -p /base /nix
for disk in /sys/class/block/wd*; do
  mount -t erofs -o ro /dev/\${disk##*/} /base 2>/dev/null && [ -d /base/nix/store ] && break
  umount /base 2>/dev/null || true
done
[ -d /base/nix/store ]
mkdir -p /data/potluck
for old in /data/potluck/*; do
  [ "$old" = "/data/potluck/$version" ] || rm -rf "$old"
done
mkdir -p /data/potluck/$version/upper /data/potluck/$version/work
mount -t overlay overlay /nix \\
  -o lowerdir=/base/nix,upperdir=/data/potluck/$version/upper,workdir=/data/potluck/$version/work
`;

const ENVIRONMENT = {
  PATH: "/base/bin:/bin:/usr/bin:/sbin:/usr/sbin",
  NIX_CONF_DIR: "/base/etc",
  HOME: "/root",
};

// A loop in the guest's shell, timed. Measured against the hello build: a
// laptop's tab takes 17 times as long as the laptop, and runs the loop
// in REFERENCE_MS.
const SPEED_TEST = "i=0; while [ $i -lt 100000 ]; do i=$((i+1)); done";
const REFERENCE_MS = 1000;
const REFERENCE_SPEED = 1 / 17;

async function boot(cpus, memoryMiB) {
  const { createKernel, checkSupport } = await import(`${ASSETS}/unkernel/web.mjs`);
  const support = await checkSupport();
  if (!support.ok) {
    throw new Error(
      "this browser cannot run the guest. Chrome and Edge can, on a computer or Android",
    );
  }

  const vm = await createKernel({
    worker: true,
    cpus,
    memoryMiB,
    disks: [
      { kind: "http", url: new URL(`${ASSETS}/nix.erofs`, location.href).href, readOnly: true },
      { kind: "data", template: "bundled", backend: "opfs" },
    ],
    net: {
      kind: "net",
      // Nothing is behind this address: whatever is not the cache fails.
      backend: { kind: "wisp", servers: `wss://${location.host}/nowhere/`, routes: CACHE_ROUTES },
    },
  });

  const { exitCode, stderr } = await vm.exec("sh", ["-c", SETUP]);
  if (exitCode !== 0) {
    throw new Error(`the guest did not start: ${stderr.trim()}`);
  }
  return vm;
}

async function measureSpeed(vm) {
  const started = performance.now();
  await vm.exec("sh", ["-c", SPEED_TEST]);
  return (REFERENCE_SPEED * REFERENCE_MS) / (performance.now() - started);
}

/** The CPU-seconds in the second line of the shell's `times`. */
export function childSeconds(times) {
  const children = times.trim().split("\n")[1] ?? "";
  return [...children.matchAll(/(\d+)m([\d.]+)s/g)].reduce(
    (sum, [, minutes, seconds]) => sum + Number(minutes) * 60 + Number(seconds),
    0,
  );
}

/** Join a job's stream to a nix-daemon, and give the CPU time it used. */
async function build(vm, job, cores, cancelled) {
  const times = `/tmp/times-${job.id}`;
  const guest = await vm.spawn("sh", ["-c", `nix-daemon --stdio; times > ${times}`], {
    pty: false,
    env: { ...ENVIRONMENT, NIX_CONFIG: `cores = ${cores}` },
  });
  guest.stderr.cancel();

  // A client that leaves, or that is done, ends the daemon's input, and
  // the daemon stops its build and ends.
  const input = guest.stdin.getWriter();
  const upload = (async () => {
    const reader = job.reader();
    for (;;) {
      const bytes = await Promise.race([reader.read().catch(() => undefined), cancelled]);
      if (!bytes) {
        break;
      }
      await input.write(bytes);
    }
    await input.close();
    await Promise.race([guest.ended, sleep(STOP_MS).then(() => guest.kill("KILL"))]);
  })().catch(() => {});

  const writer = job.writer();
  for await (const bytes of guest.stdout) {
    await writer.write(bytes).catch(() => {});
  }
  await guest.ended;
  try {
    writer.finish();
  } catch {
    // The client has left.
  }
  await upload;

  const { stdout } = await vm.exec("sh", ["-c", `cat ${times}; rm -f ${times}`]);
  return childSeconds(stdout);
}

// --- The coordinator -------------------------------------------------

/**
 * Stay connected to the coordinator. `offer()` says what the tab lends
 * now, and `heard` gets every message that is not part of signing in.
 */
function stayConnected(tab, name, offer, heard) {
  let socket;
  let question = 0;
  const answers = new Map();
  const say = (message) => {
    if (socket?.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify(message));
    }
  };
  const ask = (body) =>
    new Promise((resolve) => {
      question += 1;
      answers.set(question, resolve);
      say({ type: "ask", id: question, question: body });
    });

  async function welcome(message) {
    // A new tab becomes one more of the signed-in member's machines.
    if (!message.member) {
      const { code } = await api("code", {});
      const answer = await ask({ type: "link", code });
      if (answer.type !== "joined") {
        throw new Error(answer.reason);
      }
    }
    say({ type: "offer", ...offer() });
    heard({ type: "connected" });
  }

  function connect() {
    socket = new WebSocket(`${location.origin.replace("http", "ws")}/api/socket`);
    socket.onmessage = async ({ data }) => {
      const message = JSON.parse(data);
      if (message.type === "challenge") {
        say({ type: "hello", key: tab.key(), signature: [...tab.sign(message.nonce)], name });
      } else if (message.type === "welcome") {
        await welcome(message).catch((error) => heard({ type: "refused", reason: error.message }));
      } else if (message.type === "answer") {
        answers.get(message.id)?.(message.answer);
        answers.delete(message.id);
      } else {
        heard(message);
      }
    };
    socket.onclose = () => {
      heard({ type: "disconnected" });
      setTimeout(connect, RECONNECT_MS);
    };
  }
  connect();
  return say;
}

// --- The worker ------------------------------------------------------

function load() {
  const saved = localStorage.getItem(KEY);
  return saved ? new Uint8Array(JSON.parse(saved)) : undefined;
}

const deviceName = () => {
  const system = navigator.userAgentData?.platform || "browser";
  return `tab on ${system}`;
};

async function lend() {
  status("Getting a small Linux and Nix. The first time that is about 60 MB.");
  const cpus = Math.max(1, Math.min(MOST_CPUS, Math.floor(navigator.hardwareConcurrency / 2)));
  const memory = navigator.deviceMemory >= LARGE_DEVICE_GB ? MEMORY_MIB.large : MEMORY_MIB.usual;

  const { relay } = await api("tab");
  const wasm = await import(`${ASSETS}/potluck_tab.js`);
  await wasm.default();
  const [vm, tab] = await Promise.all([
    boot(cpus, memory),
    wasm.Tab.start(load(), relay ?? undefined),
  ]);
  localStorage.setItem(KEY, JSON.stringify([...tab.secret()]));

  status("Finding out how fast this device is.");
  const speed = await measureSpeed(vm);

  const expected = new Map();
  const running = new Map();
  const offer = () => ({
    systems: ["aarch64-linux"],
    features: [],
    slots: 1,
    cpus,
    memory_mib: memory,
    speed,
    relay: tab.relay(),
    kind: "tab",
    running: [...running.keys()],
  });

  const say = stayConnected(tab, deviceName(), offer, (message) => {
    switch (message.type) {
      case "connected":
        status("Ready. Builds come by themselves. Keep this tab open.");
        break;
      case "disconnected":
        status("Lost the server. Trying again.");
        break;
      case "refused":
        status(`The server refused this tab: ${message.reason}.`);
        break;
      case "expect":
        expected.set(message.job, message.client);
        break;
      case "cancel":
        expected.delete(message.job);
        running.get(message.job)?.();
        break;
    }
  });

  // The key that comes has to be the one the coordinator named.
  async function isExpected(id, client) {
    for (const end = performance.now() + EXPECT_MS; performance.now() < end; await sleep(50)) {
      if (expected.get(id) === client) {
        expected.delete(id);
        return true;
      }
    }
    return false;
  }

  async function serve(client, job) {
    if (!(await isExpected(job.id, client.key()))) {
      client.close("nobody told me of you");
      return;
    }

    const cancelled = new Promise((resolve) => running.set(job.id, () => resolve(undefined)));
    say({ type: "started", job: job.id });
    let seconds = 0;
    try {
      seconds = await build(vm, job, cpus, cancelled);
    } finally {
      running.delete(job.id);
      say({ type: "ended", job: job.id, cpu_seconds: seconds });
    }
  }

  (async () => {
    for (let client; (client = await tab.accept());) {
      const one = client;
      (async () => {
        for (let job; (job = await one.accept());) {
          serve(one, job).catch((error) => console.error("a job failed:", error));
        }
      })();
    }
  })();

  return tab.key();
}

/** Show what this tab is doing and what its member has earned. */
async function draw(key) {
  const me = await api("me");
  const here = me.machines.find((machine) => machine.key === key);
  const building = here?.building ?? [];
  $("cup").classList.toggle("cooking", building.length > 0);
  $("building").textContent =
    building.length > 0
      ? `Building ${building.join(", ")}.`
      : here?.offer
        ? "Nothing to build right now."
        : "";
  $("earned").replaceChildren(
    ...me.potlucks.map((one) =>
      html(
        "li",
        {},
        html("a", { href: `/p/${one.slug}`, target: "_blank" }, one.name),
        ` ${cpuTime(one.brought)} built and ${cpuTime(one.standby)} ready this week`,
      ),
    ),
  );
}

// A phone that locks its screen stops the page.
async function stayAwake() {
  await navigator.wakeLock?.request("screen").catch(() => {});
}

$("start").addEventListener("click", async () => {
  $("start").hidden = true;
  try {
    // Two tabs would fight over one disk and one key.
    const held = await new Promise((resolve) =>
      navigator.locks.request("potluck-tab", { ifAvailable: true }, (lock) => {
        resolve(lock !== null);
        return lock && new Promise(() => {});
      }),
    );
    if (!held) {
      throw new Error("another tab of this browser is lent already");
    }

    const key = await lend();
    stayAwake();
    document.addEventListener("visibilitychange", () => !document.hidden && stayAwake());
    await draw(key);
    live(() => draw(key));
  } catch (error) {
    console.error(error);
    status(`That did not work: ${error.message ?? error}.`);
  }
});

const me = await api("me").catch((error) => error);
if (me.status === UNAUTHORIZED) {
  $("start").hidden = true;
  status("This browser is not signed in. Open an invite first, or on a machine that is in, run:");
  $("sign-in").append(command(`${RUN} open`));
} else if (new URLSearchParams(location.search).has("start")) {
  $("start").click();
}
