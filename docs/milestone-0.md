# Milestone 0: what the spikes found

Measured on 2026-12-15. The laptop is a 16-thread x86-64 on a home
connection. Leviathan has 256 threads, in another network. Each is
behind a NAT of its own. Both are also on a tailnet, so the tunnel was
bound to the physical interface, and the address of every direct path
was checked to be the public one.

Both spikes work. Three things in the brief should change, and each has
a section below:

1. The client side should be a `build-hook`, not machines entries with
   a ProxyCommand.
2. Two sides have to meet on the relay first and go direct after.
3. Whoever builds fetches the inputs from a cache, and the client sends
   only what no cache has. With that, a relay of our own is not needed.

## Spike (a): a build through two NATs

A hook on the laptop, `nix-daemon --stdio` in a rootless container on
Leviathan, and an iroh stream between them. The output was in the
container's store and not in Leviathan's own.

| `hello` with a name no cache has         | time           |
| ---------------------------------------- | -------------- |
| on the laptop                            | 15.3 s         |
| Leviathan, plain `ssh-ng` over Tailscale | 24.1 s         |
| Leviathan, hook and iroh                 | 22.9 s, 21.6 s |

The first run of the hook also filled an empty store from
cache.nixos.org. These are single runs.

| path               | round trip    | 40 MB of random input |
| ------------------ | ------------- | --------------------- |
| direct, NAT to NAT | 100 to 104 ms | 18.7 s, 16.1 s        |
| n0's public relay  | 238 to 265 ms | 326 s, 326 s          |
| `scp`, to compare  |               | 13.2 s                |

The times for 40 MB include connecting and a small build. Both relayed
runs come to 125 kB/s, which is 1 Mbit/s to the digit. That looks like
a limit set on the relay. [n0's documentation][limits] confirms there is
one for each connection, does not give the figure, and calls the public
relays fit for development and hobby use.

[limits]: https://docs.iroh.computer/relays/rate-limiting

### Workers fetch their own inputs

Measured on 2026-12-16, one run each, a salted `hello` on Leviathan. An
empty store is a new volume. "Sent" is everything the laptop's network
interface sent meanwhile.

| path   | worker's store | inputs from         | time  | sent   |
| ------ | -------------- | ------------------- | ----- | ------ |
| direct | empty          | the worker's caches | 25 s  | < 1 MB |
| direct | empty          | the laptop          | 116 s | 405 MB |
| relay  | empty          | the worker's caches | 62 s  | 2 MB   |
| relay  | filled         | the worker's caches | 22 s  | < 1 MB |

The setting is `builders-use-substitutes`, which Nix has off by default
and this laptop has on. The hook now turns it on for its worker. Even a
pair that never gets a direct path can then use the public relay, as
long as the inputs are in a cache.

Two more things worked through the same tunnel:

- **A remote store.** `nix build --eval-store auto --store` with the
  tunnel's address built `hello` in 22 s and sent 3 MB. The laptop
  fetches no inputs and keeps no output. One worker does the whole
  graph.
- **A result the worker already had.** Asked for that same derivation
  through the hook, the worker returned the output in 9 s and did not
  build.

### The dialer must not send first

With the worker's public address in hand, iroh sends there at once. In
every such dial between these two machines the connection stayed on the
relay. Raw UDP sockets showed why:

| who sends first | packets through |
| --------------- | --------------- |
| Leviathan       | all             |
| both at once    | all             |
| the laptop      | none            |

Leviathan's NAT sees a packet nobody asked for, and then refuses the
flow. When the dialer knows the relay's address alone, iroh's own
exchange has the worker send first. That opened a direct path in six
dials of six, also through podman's network. So the coordinator should
hand out a worker's key and relay, and leave its addresses out.

### The ProxyCommand stops the whole build

Nix's hook connects to the machine before it answers `# accept`
(`build-remote.cc`), and nix-daemon waits for the answer with a blocking
read (`derivation-building-goal.cc`). A dial that waits in a queue
therefore stops every other build of that client. A dial that fails
fast has its machine disabled until the client's build is over.

One build that has to wait 20 s for the pool, beside one that the laptop
could do at once:

| mechanism                      | the local build starts | the pool's build starts |
| ------------------------------ | ---------------------- | ----------------------- |
| machines entry, dial waits     | after 25 s             | after 25 s              |
| `build-hook`, answers postpone | after 2 s              | after 26 s              |

`build-hook` is an ordinary setting. The hook is asked about each build
and is told the system, the derivation's path and the features. It can
answer accept, postpone or decline. Ours makes the decision, then hands
the build to Nix's own hook with one machine in its list, so the
builder protocol is still Nix's alone. No ssh is involved, no host
keys, and no entry per capability class. A build that fits nobody fails
in 1.4 s with Nix's own message.

What the hook costs:

- It is undocumented for this use. The protocol is a few strings and
  has to be tested against each Nix release. 2.35.6 was tested.
- It replaces the whole list of machines. People who have builders in
  `/etc/nix/machines`, as this laptop does, need the hook to fall
  through to Nix's for those. That is not written.
- nix-daemon asks again every 5 s after a postpone, so a free worker can
  sit idle that long.

### The worker's container

- The image is 66 MB compressed. It runs rootless, and Nix's sandbox
  works inside it with `--security-opt seccomp=unconfined` and
  `--security-opt unmask=ALL`. A seccomp profile that allows only what
  Nix needs would be better; tribuchet has one to learn from.
- The features a worker advertises and `system-features` in its Nix have
  to be the same list. When they differed, the build was accepted and
  then failed.
- Rootless containers die when their user logs out, unless the user
  lingers. A worker has to be a system service.
- A client that is killed is noticed only when the connection times out.
  The daemon should keep one connection and reset the stream instead.

## Spike (b): a build in a tab

Stock nix-daemon on the laptop, building on `nix-daemon --stdio` in a
headless Chromium under tabc.

- tabc's guest is **aarch64**, on every host. trynix has a second engine,
  QEMU compiled to WebAssembly, whose guest is x86_64. By trynix's own
  measurements a Python loop takes 28.8 s there and 8.7 s on unkernel. No
  build was tried on it. Its machine has 512 MB and no network device.
- It has 2 CPUs unless told otherwise, and at most 16.

| build                                                 | time     |
| ----------------------------------------------------- | -------- |
| one file, no compiler, with the tab's boot            | 2.6 s    |
| `hello`, inputs already in the tab's image            | 4 m 52 s |
| `hello`, empty tab, all inputs sent over a pipe       | 4 m 12 s |
| the same aarch64 `hello` under the laptop's qemu-user | 4 m 40 s |
| x86_64 `hello`, native on the laptop                  | 15.3 s   |

A tab is 16 to 19 times slower than the laptop, and about as fast as
qemu-user. For a club with no ARM machine, that makes tabs useful.

**Memory.** A guest can have up to 4 GiB. Asked for 8, tabc gave 1 GiB
without saying so. Under tabc the writable store is a file system in
that memory, and it gets half: 493 MB of the default 1 GiB, 2 GB of 4.
`hello` and its 438 MB of inputs only just fit in 493 MB.

**Reload.** The store under tabc is gone after a reload. unkernel's data
disk in the origin private file system is not: 200 MB written to it were
there after the reload, the disk is 4 GB, and the second boot took
85 ms. `nix run .#reload` repeats the test. Nix has not been run with
its store on that disk yet. That is the first thing to try in
milestone 5.

**Inputs.** What `hello` needs to build is 438 MB, which would take 58
minutes at the public relay's 125 kB/s. A tab does not have to use the
relay for them: cache.nixos.org allows requests from any page, and
trynix already fetches closures from there inside the page, at 10 to
17 MB/s in its own measurements. The relay is left with derivations,
inputs no cache has, and outputs. Nix in a tab has not been connected to
such a fetch yet.

## external-builders

Looked at in the Nix 2.35 source and in tribuchet. It would not make the
main path better:

- It takes every build of a system, after the hook has declined. It
  cannot pick by feature, postpone, or leave a build to this machine.
- Each build holds one of the client's own `max-jobs` while it runs
  elsewhere.
- It hands over the builder, arguments and environment, so the worker
  has to be its own sandbox. Tribuchet wrote one. The brief rules that
  out.

It does have one use here: a machine could give its own aarch64 builds
to a tab. At qemu-user's speed there is little reason to.

## The test

`nix build .#checks.x86_64-linux.tunnel-vm` runs five NixOS machines:
a client and a worker behind a NAT each, and a relay. It shows that the
two cannot reach each other, that a build through the root-owned
nix-daemon comes back, that the output was in the container's store
alone, the postpone and the decline, and that an unknown key is refused.
The script takes 50 s.

The relay there has no address discovery, so the VM test covers the
relayed path only. The direct path is covered by the measurements above.

## Not done

- A phone was not tried. All tab numbers are from a laptop's headless
  Chromium.
- One pair of NATs was measured, so "relay first" is shown to be needed
  there, not everywhere.
- No timing was repeated enough to give a spread.
