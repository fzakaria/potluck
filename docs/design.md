# Design

A proposal, written after [milestone 0](milestone-0.md). Nothing below
the first section is built.

## The pieces

```
your machine                     the coordinator          a member's machine
┌───────────────────────────┐    ┌─────────────────┐     ┌──────────────────────┐
│ nix-daemon                │    │ members, queue, │     │ potluck worker       │
│   asks build-hook         │    │ credit, and     │     │   a container with   │
│ potluck hook ─► daemon ───┼───►│ the live page   │◄────┼── its own store      │
│                  │        │    └─────────────────┘     │   nix-daemon --stdio │
│                  └────────┼─── iroh, direct ──────────►│                      │
└───────────────────────────┘                            └──────────────────────┘
```

The hook is a short-lived program of root's. It asks the potluck daemon
over a socket, and the daemon keeps the connections open. In the spike
each build made its own endpoint, which cost 3 s every time.

There is no relay of our own. iroh's public relays introduce two
machines, as Tailscale's DERP servers do, and carry the traffic when no
direct path opens. Workers fetch what they can from caches, so little
is left to carry. The relay's address is a setting, because n0 offers
the public ones for hobby use, with no promise of uptime.

## Where a build goes

Asked in this order, for each build:

1. **This machine**, if it has a free slot and can do the build. The hook
   declines and nix-daemon builds it. No connection is made and nothing
   is copied, so localhost needs no special case.
2. **Your other machines.** Never counted, never queued behind others.
   On one network iroh finds the direct path between them.
3. **The pool**, by credit. A worker that already has the output is
   asked first, and answers without building.
4. Nobody fits: decline, and Nix says which features are missing.
   Somebody fits but is busy: postpone.

An owner's builds come before guests' on the owner's machine.

How soon a build leaves is `max-jobs`, which people already know. A
laptop with `max-jobs = 2` sends out the third build.

## Credit

The unit is a CPU-second on a reference machine. A worker measures the
CPU time of a build and the coordinator multiplies it by the worker's
speed, from a short benchmark when the worker joins. Without that
factor a tab would earn 16 times what a laptop does for the same build.

- The worker's owner gains it, the one who asked loses it.
- Credit halves every week, debt too.
- The queue is ordered by credit. Credit never refuses a build: if a
  machine is free, the member deepest in debt gets it.
- A failed build costs what it used. A build lost because the worker
  left costs nothing, and earns nothing.

Being available earns too. A member with at least one machine or tab
ready gets 15 CPU-minutes of credit for each hour of it.

- It is paid once per member, however many machines or tabs are ready.
  Paid by capacity, an idle 256-thread server would earn more than
  everybody who builds, and ten tabs would earn ten times one.
- It is a quarter of one reference CPU. A tab with 2 CPUs at a sixteenth
  of a laptop's speed earns 7.5 CPU-minutes for an hour of building, so
  for a tab most of the credit is for being there.
- The weekly halving limits it: a member who is always ready levels off
  near 61 CPU-hours.
- Ready means a worker that answers and has finished a small test build.

The worker reports its own numbers. Under the trust model that is
enough.

## Members, machines and keys

A member is a record at the coordinator: a name and a list of keys. The
credit belongs to the member. Each machine and each browser has its own
key, and no key is ever copied.

- **An invite** makes a new member. `potluck join <code>` makes a key,
  takes a name, and asks for sudo once to set `build-hook`.
- **A link code** adds a key to an existing member. `potluck link` prints
  one on a machine that is already in, and the next machine or browser
  uses it. That is how a desktop, a laptop and a tab earn for one
  person.
- **A lost key** is replaced by a link code from another of the member's
  machines, or from an admin. No login is needed for that. GitHub could
  become a third way later.

## Admins

Whoever creates a potluck is its admin and can name more.

- **Invites** work once and expire after seven days. An admin can make
  one that works many times, and can revoke any of them. An invite is
  used only to join, so revoking one does not touch anybody who is in.
- **Removing** a machine or a member takes the keys off the list that
  the coordinator sends to every worker. Workers close their connections
  and stop their builds.
- **What they built** stays in other people's stores. A leaked invite
  therefore lets in somebody whose outputs others run. The coordinator
  records which machine built each output, so an admin can list
  what a removed member built and everybody can delete those paths.

## Limits on a machine

`potluck worker --cpus 4 --memory 8G`, or the same in the NixOS module.
The limit is put on the container, so it holds for everything a build
starts. The machine's own setting is the most it ever gives. The page
can lower it or pause the machine, and cannot raise it.

## Several potlucks

One key can be in several. Credit is separate in each, because it is a
debt between the people there.

- A machine can work for several. Its limit covers all of them together.
- Each potluck has its own container and store on the machine. A client
  can put any path into a worker's store, so with one store, members of
  one potluck could change what another's builds use.
- Your builds go to your potlucks in the order you list them.

## Your page

Apart from the live page of each potluck, a page for each member:

- every machine and tab, with its limit, what it is doing and when it
  was last seen, and buttons to pause, lower the limit or remove it;
- the capacity offered in total;
- for each potluck, what was contributed and used, and the credit left.

## The leaderboard

Hours brought and eaten in the last seven days, and the credit that is
left. [The mock-up](../site/index.html) has it, with the machines as
pots on a table.
