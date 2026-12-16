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
  <a href="#build-without-nixos">Without NixOS</a> ·
  <a href="#nixos">NixOS</a> ·
  <a href="https://potluck.exe.xyz/how">How it works</a> ·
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

`create` prints the invite to send to the others. `build` is
`nix build` with the pool behind it, and needs nothing installed or
configured. There are [other ways to build](#build-without-nixos), and a
[module for NixOS](#nixos).

What your machine has no room for goes to the pool. `--max-jobs 0` sends
everything out.

### Add your other machines

An invite makes a new member. To add a machine to the member you already
are, take a link from your page ("Make a code") or from `potluck open`,
and give it to `join`:

```console
$ nix run github:fzakaria/potluck -- join https://potluck.exe.xyz/code/...
```

Both machines then share one credit. A phone signs in by scanning the QR
code next to the link.

## Lend a machine

```console
$ nix run github:fzakaria/potluck -- worker --cpus 4 --memory 8G
```

It asks sudo for root. Builds run through this machine's own Nix, in its
own store. systemd holds all of them together to the limits.

A tab lends itself at `/tab`. It runs a small aarch64 Linux with Nix,
and needs Chrome or Edge.

## Build without NixOS

Nix decides where a build goes by asking a program, its `build-hook`.
Potluck is such a program. Any Nix on Linux will do, and the options
below differ only in who starts what. The first two need you to be in
`trusted-users`, since Nix lets nobody else choose the hook.

```console
$ nix profile install github:fzakaria/potluck
$ potluck join <link>
```

**For one command.** `potluck build` starts what it needs, runs
`nix build` with your arguments, and stops again:

```console
$ potluck build nixpkgs#hello
```

**With plain nix build, and no configuration.** Keep the daemon running
in one terminal. It holds the connections open, because Nix starts the
hook afresh for every build:

```console
$ potluck --socket /tmp/potluck.sock daemon
```

and name the hook in the other:

```console
$ nix build nixpkgs#hello \
    --option build-hook "$(which potluck) --socket /tmp/potluck.sock hook"
```

The same option works for `nix develop`, `nix-build` and the rest.

**For every command and every user.** Install potluck for the whole
machine and run the daemon as a service:

```console
$ sudo nix profile install --profile /nix/var/nix/profiles/default github:fzakaria/potluck
```

```ini
# /etc/systemd/system/potluck.service
[Unit]
Description=Build with the machines of a potluck
Wants=network-online.target
After=network-online.target

[Service]
ExecStart=/nix/var/nix/profiles/default/bin/potluck daemon --group sudo
Environment=PATH=/nix/var/nix/profiles/default/bin:/usr/bin:/bin
StateDirectory=potluck
RuntimeDirectory=potluck
Restart=always

[Install]
WantedBy=multi-user.target
```

```ini
# /etc/nix/nix.conf
build-hook = /nix/var/nix/profiles/default/bin/potluck hook
```

```console
$ sudo systemctl daemon-reload
$ sudo systemctl enable --now potluck
$ sudo systemctl restart nix-daemon
$ sudo /nix/var/nix/profiles/default/bin/potluck join <link>
```

The service has a key of its own, so it joins once more. Use a link from
`potluck open` for that, and the machine stays yours. With
`daemon --lend --cpus 4 --jobs 1` and `CPUQuota=400%` in the unit it
takes builds as well.

`--builders` and `/etc/nix/machines` keep working, and those machines
are asked before the pool. The pool itself cannot go there: that list is
fixed, and the pool changes with who is online and whose turn it is.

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

## Hacking

```console
$ nix develop
$ nix flake check              # the Rust tests, and the two VM tests
$ nix fmt                      # before committing
$ nix run .#deploy -- <ssh host> <url>
```

## License

MIT, please see [LICENSE](LICENSE).
