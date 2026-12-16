<p align="center">
  <img src="docs/img/mark.svg" width="64" height="64" alt="" />
</p>

<h1 align="center">potluck</h1>

<p align="center">
  <b>A club's machines, pooled into one Nix remote builder.</b>
</p>

<p align="center">
  <a href="#use">Use</a> ·
  <a href="#lend-a-machine">Lend a machine</a> ·
  <a href="#nixos">NixOS</a> ·
  <a href="#what-works">What works</a> ·
  <a href="docs/design.md">Design</a>
</p>

<p align="center">
  <a href="https://github.com/fzakaria/potluck/actions/workflows/ci.yml"><img src="https://github.com/fzakaria/potluck/actions/workflows/ci.yml/badge.svg?branch=main" alt="ci" /></a>
</p>

A potluck is a small group that pools its machines. Everybody's builds
go to whoever has a machine free. Lending CPU time earns credit, and
credit moves your own builds up the queue. A browser tab can join too,
as a small and slow worker.

**Only join with people you would give root to.** Nobody checks what a
member's machine built for you, and a member whose builds you take can
put any path into your Nix store.

## Use

Start a potluck at <https://potluck.exe.xyz>, or on a machine:

```console
$ nix run github:fzakaria/potluck -- create "Sunday builders" --server https://potluck.exe.xyz
$ nix run github:fzakaria/potluck -- join https://potluck.exe.xyz/join/sunday-builders-...
$ nix run github:fzakaria/potluck -- build nixpkgs#hello
```

`create` prints the invite to send to the others, and `join` takes it.
`build` is `nix build` with the pool behind it: what this machine has no
room for goes to the others. Nix takes a build hook only from a user in
`trusted-users`.

If you already joined in a browser, do not join again. Press "Make a
code" on your page and run the `link` command that it shows, and the
machine is yours as well. A phone signs in by scanning the same code.

## Lend a machine

```console
$ sudo potluck worker --cpus 4 --memory 8G
```

Builds run through this machine's own Nix, in its own store. systemd
holds all of them together to the limits.

A tab lends itself at `/tab`. It runs a small aarch64 Linux with Nix,
and needs Chrome or Edge.

## NixOS

```nix
{
  inputs.potluck.url = "github:fzakaria/potluck";

  # in the modules of a machine
  imports = [ inputs.potluck.nixosModules.default ];
  services.potluck = {
    enable = true;
    lend = {
      enable = true;
      cpus = 4;
      memory = "8G";
    };
  };
}
```

After the switch, run `sudo potluck join <invite>` once. Every `nix`
command then uses the pool. `nixosModules.server` is the coordinator,
for running your own.

## What works

| What                                                | Tested by          |
| --------------------------------------------------- | ------------------ |
| Create, invite, join, build between two NATed homes | `checks.pool-vm`   |
| Waiting for a busy machine, failing if nobody fits  | `checks.pool-vm`   |
| Stopping a build, removing a member, a new invite   | `checks.pool-vm`   |
| Credit for builds and for being ready, who is first | `checks.credit-vm` |
| A tab that builds                                   | by hand, see below |

The tab is the least finished part. A one-line aarch64 derivation took
8 s there, inputs included. Compiling `hello` did not finish in nine
minutes.

## Hacking

```console
$ nix develop
$ nix flake check              # the Rust tests, and the two VM tests
$ nix fmt                      # before committing
$ nix run .#deploy -- <ssh host> <url>
```

[docs/milestone-0.md](docs/milestone-0.md) has the measurements from
before any of this was built.

## Credits

[iroh] carries the streams, and n0's public relays introduce the
machines. [unkernel] is the Linux in the tab. [tribuchet] solves a
neighbouring problem with Nix's `external-builders`.

## License

MIT, please see [LICENSE](LICENSE).

[iroh]: https://www.iroh.computer
[unkernel]: https://github.com/pithings/unkernel
[tribuchet]: https://github.com/Mic92/tribuchet
