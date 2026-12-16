# Design

A proposal, written after [milestone 0](milestone-0.md). Nothing below
the first section is built.

## The pieces

```
your machine                     the coordinator          a member's machine
┌───────────────────────────┐    ┌─────────────────┐     ┌──────────────────────┐
│ nix-daemon                │    │ members, queue, │     │ potluck worker       │
│   asks build-hook         │    │ credit, relay,  │     │   a container with   │
│ potluck hook ─► daemon ───┼───►│ the live page   │◄────┼── its own store      │
│                  │        │    └─────────────────┘     │   nix-daemon --stdio │
│                  └────────┼─── iroh, direct ──────────►│                      │
└───────────────────────────┘                            └──────────────────────┘
```

The hook is a short-lived program of root's. It asks the potluck daemon
over a socket, and the daemon keeps the connections open. In the spike
each build made its own endpoint, which cost 3 s every time.

The relay belongs on the coordinator's machine. Public relays are slow,
and tabs have no other way.

## Where a build goes

Asked in this order, for each build:

1. **This machine**, if it has a free slot and can do the build. The hook
   declines and nix-daemon builds it. No connection is made and nothing
   is copied, so localhost needs no special case.
2. **Your other machines.** Never counted, never queued behind others.
   On one network iroh finds the direct path between them.
3. **The pool**, by credit.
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

A tab earns little this way: at a sixteenth of a laptop's speed, an
hour on 2 cores is about 8 CPU-minutes. To make an open tab worth it, a
tab could also earn a small amount for each hour it is ready, with a
daily limit. That rewards showing up, and it can be farmed by somebody
in the club, which is the club's to settle.

The worker reports its own numbers. Under the trust model that is
enough.

## Signing in

The key is the member, and there is no account.

- `potluck join <code>` makes a key, takes a name, and asks for sudo
  once to set `build-hook`.
- `potluck open` prints a link that signs a browser in as that member.
- Somebody with only a browser opens the invite, picks a name, and the
  page makes a key and keeps it in the browser.

GitHub sign-in would add a way back in after losing a key, and a name
people recognise. It can come later, as something to link to a key.

## The leaderboard

Hours brought and eaten in the last seven days, and the credit that is
left. [The mock-up](../site/index.html) has it, with the machines as
pots on a table.
