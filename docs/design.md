# Design

## The pieces

```
your machine                     the coordinator          a member's machine
┌───────────────────────────┐    ┌─────────────────┐     ┌──────────────────────┐
│ nix-daemon                │    │ members, queue, │     │ potluck service      │
│   asks build-hook         │    │ credit, and     │     │   nix-daemon --stdio │
│ potluck hook ─► service ──┼───►│ the pages       │◄────┼── in the machine's   │
│                  │        │    └─────────────────┘     │   own store          │
│                  └────────┼─── iroh, direct ──────────►│                      │
└───────────────────────────┘                            └──────────────────────┘
```

The hook is a short-lived program of root's. It asks the potluck service
over a socket, and the service keeps the connections open.

A worker has no container and no store of its own. Nix sandboxes the
builds, and a potluck is a group of people who trust each other. The
cost is that a member can put any path into a worker's store, as with
every Nix remote builder, which is as good as root there.

There is no relay of our own. iroh's public relays introduce two
machines, as Tailscale's DERP servers do, and carry the traffic when no
direct path opens. Workers fetch what they can from caches, so little
is left to carry. The relay's address is a setting, because n0 offers
the public ones for hobby use, with no promise of uptime.

## Where a build goes

Asked in this order, for each build:

1. **This machine**, if it has a free slot and can do the build.
2. **The builders in `/etc/nix/machines`**, if one fits.
3. **The pool.** An owner does not queue at home. Otherwise the member
   with the most credit goes first. Among free machines, one that has
   the output already is taken, then the fastest, then the one with the
   most room.
4. Nobody fits: decline, and Nix says which features are missing.
   Somebody fits but is busy: postpone, and Nix asks again in 5 s.

`potluck build --prefer pool` skips the first step.

## Credit

The unit is a CPU-second on a reference machine. A worker measures the
CPU time of a build and the coordinator multiplies it by the worker's
speed, from a short benchmark. The worker runs it when it starts and
every ten minutes, and goes by the best result, since a busy machine can
only look slower than it is. Without that factor an old machine would earn more than a fast one for the same build.

- The worker's owner gains it, the one who asked loses it.
- Credit halves every week, debt too.
- The queue is ordered by credit. Credit never refuses a build: if a
  machine is free, the member deepest in debt gets it.
- A build lost because the worker left costs nothing, and earns nothing.
  Nix reports it as failed and does not try again by itself.

Being ready earns too: a tenth of what the free CPUs would earn by
building, at that machine's speed. Cores count here and threads do not,
since a second thread on a core adds little. A server with 128 cores
that nobody uses still earns far more than an idle laptop. The weekly
halving limits both.

The worker reports its own numbers. Under the trust model that is
enough.

## Members, machines and keys

A member is a record at the coordinator: a name and a list of keys. The
credit belongs to the member. Each machine and each browser has its own
key, and no key is ever copied.

- **The invite** makes a new member. One link serves the whole potluck.
  It lets somebody ask, and a member lets them in. Until then they see
  the potluck's name, build for nobody and get nothing built.
- **A link code** adds a key to an existing member. `potluck open` prints
  one on a machine that is already in, and so does a member's page.
  `potluck join` takes it like an invite. It
  works once, for ten minutes. That is how a desktop and a laptop earn for one
  person.
- **A lost key** is replaced by a link code from another of the member's
  machines or browsers.

## Admins

Whoever creates a potluck is its admin and can name more.

- **The invite** can be changed. The old link stops working, and nobody
  who is in notices.
- **Who lets people in** is any member at first. An admin can keep that
  for admins, or let in anyone with the link. Potlucks from before this
  choice let in anyone until an admin changes it.
- **Removing** a machine or a member stops their builds and gives them
  no more.
- **What they built** stays in other people's stores. Nothing takes it
  back.

## Limits on a machine

`potluck worker --cpus 4 --memory 8G`, or the same in the NixOS module.
The limits are systemd's, on the service that the builds run inside. The
member's page can pause a machine, and cannot change its limits.

## Several potlucks

A member can be in several, with the same machines. Credit is separate
in each, because it is a debt between the people there. Builds go to a
member's potlucks in the order they were joined.

## Your page

Apart from the live page of each potluck, a page for each member:

- every machine, with its limits and what it is doing, and
  buttons to pause or remove it;
- the capacity offered in total;
- for each potluck, what was contributed and used, and the credit left.

## The leaderboard

Hours brought and eaten in the last seven days, and the credit that is
left, on the potluck's page.

## Why it is built this way

Measured in December 2026 between a laptop and a server in another
network, each behind its own NAT, building a `hello` that no cache has.

**A build hook, and not a line in `/etc/nix/machines`.** Nix connects to
a builder from that list before it goes on with anything else. While one
build waited 20 s for a busy pool, another that the laptop could have
done at once waited too:

| mechanism                      | the local build starts | the pool's build starts |
| ------------------------------ | ---------------------- | ----------------------- |
| a machines entry that waits    | after 25 s             | after 25 s              |
| `build-hook`, which can say no | after 2 s              | after 26 s              |

The price is that Nix documents the setting but not the few strings that
go over it, so each Nix release has to be tested. A waiting build is
asked about every 5 s, and a machine can be idle for that long.

**Workers fetch inputs from the caches.** The hook turns
`builders-use-substitutes` on. With an empty store on the worker, the
build took 25 s and the laptop sent less than 1 MB. With the laptop
sending the inputs it took 116 s and 405 MB.

**Machines meet on the relay first.** A dial straight to the server's
public address never left the relay, because the server's NAT refuses a
flow that the outside starts. When the dialer knows only the relay, the
server sends first, and six dials of six became direct. The coordinator
therefore hands out a machine's key and its relay, and no addresses.
