// Spike (b): does a tab's Nix store survive a reload? The page boots the
// guest, writes a path into /nix/store and one onto the persistent disk,
// reloads itself, and looks for both.
import { createKernel } from "/unkernel/web.mjs";

const IN_MEMORY = "/nix/store/potluck-in-memory";
const ON_DISK = "/data/nix/store/potluck-on-disk";
const STAGE = "stage";

const report = (text) => fetch("/report", { method: "POST", body: text });

async function shell(vm, script) {
  const { stdout, stderr, exitCode } = await vm.exec("sh", ["-c", script]);
  return `exit ${exitCode}: ${`${stdout}${stderr}`.trim().replaceAll("\n", " | ")}`;
}

try {
  const started = performance.now();
  const vm = await createKernel({
    worker: true,
    memoryMiB: 1024,
    disks: [{ kind: "data", template: "bundled", backend: "opfs" }],
  });
  const look = `uname -m; ls ${IN_MEMORY} ${ON_DISK}; df -m /data | tail -1`;

  if (sessionStorage.getItem(STAGE) === null) {
    const write = `mkdir -p /nix/store /data/nix/store
      echo memory > ${IN_MEMORY}
      dd if=/dev/zero of=${ON_DISK} bs=1M count=200 2>&1 | tail -1
      time sync`;
    await report(`isolated: ${crossOriginIsolated}`);
    await report(`write: ${await shell(vm, write)}`);
    await report(`before the reload: ${await shell(vm, look)}`);
    const { quota, usage } = await navigator.storage.estimate();
    await report(`origin storage: ${usage / 1e6} MB used of ${quota / 1e6} MB`);

    sessionStorage.setItem(STAGE, "reloaded");
    location.reload();
  } else {
    await report(`booted again in ${Math.round(performance.now() - started)} ms with scripts`);
    await report(`after the reload: ${await shell(vm, look)}`);
    await report("done");
  }
} catch (error) {
  await report(`failed: ${error.stack ?? error}`);
  await report("done");
}
