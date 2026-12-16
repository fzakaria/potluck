# What about non-NixOS?

Any Nix on Linux will do, on x86_64 or ARM. Turn flakes on, and the
cache that has potluck ready built:

```ini
# /etc/nix/nix.conf
experimental-features = nix-command flakes
extra-substituters = https://potluck.cachix.org
extra-trusted-public-keys = potluck.cachix.org-1:kKQuFH3Qba1r6UKfl3mEv5W6/IYAcDBbV1jIc9mTkmY=
```

Restart nix-daemon, then install potluck and join:

```console
$ nix profile install github:fzakaria/potluck
$ potluck join <link>
```

The link is an invite, or a code from
[your page](https://potluck.exe.xyz/me) if you are in a potluck already.

## Build

Nix decides where a build goes by asking a program, its `build-hook`,
and potluck is such a program. There are three ways to name it. The
first two need you to be in `trusted-users`, since Nix lets nobody else
choose the hook.

### One command at a time

`potluck build` is `nix build` with the hook set. It starts what it
needs and stops it again:

```console
$ potluck build nixpkgs#hello
```

`potluck test` has another machine build something tiny, and says which
one did.

### Plain nix build, with no configuration

Keep the daemon running in one terminal. It holds the connections open,
because Nix starts the hook afresh for every build:

```console
$ potluck --socket /tmp/potluck.sock daemon
```

and name the hook in the other:

```console
$ nix build nixpkgs#hello \
    --option build-hook "$(which potluck) --socket /tmp/potluck.sock hook"
```

The same option works for `nix develop`, `nix-build` and the rest.

### Every command, for every user

Install potluck for the whole machine and run the daemon as a service:

```console
$ sudo -i nix profile install --profile /nix/var/nix/profiles/default github:fzakaria/potluck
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
`potluck open` for that, and the machine stays yours.

## Lend the machine

```console
$ potluck worker --cpus 4 --memory 8G
```

It asks sudo for root, takes builds until you stop it, and holds all of
them together to the limits. They run through the machine's own Nix, in
its own store.

To lend from the service instead, give its daemon
`--lend --cpus 4 --memory 8G`, and put `CPUQuota=400%` and
`MemoryMax=8G` in the unit.

## Other builders

`--builders` and `/etc/nix/machines` keep working, and those machines
are asked before the pool. The pool itself cannot go there: that list is
fixed, and the pool changes with who is online and whose turn it is.
