<p align="center">
  <img src="docs/img/mark.svg" width="64" height="64" alt="" />
</p>

<h1 align="center">potluck</h1>

<p align="center">
  <b>A club's machines, pooled into one Nix remote builder.</b>
</p>

<p align="center">
  <a href="#getting-started">Getting started</a> ·
  <a href="docs/non-nixos.md">What about non-NixOS?</a> ·
  <a href="https://nixpotluck.dev/how">How it works</a> ·
  <a href="docs/design.md">Design</a>
</p>

<p align="center">
  <a href="https://github.com/fzakaria/potluck/actions/workflows/ci.yml"><img src="https://github.com/fzakaria/potluck/actions/workflows/ci.yml/badge.svg?branch=main" alt="ci" /></a>
</p>

A potluck is a small group that pools its machines. Everybody's builds
go to whoever has a machine free. Lending CPU time earns credit, and
credit moves your own builds up the queue.

**Only join with people you would give root to.** Nobody checks what a
member's machine built for you, and a member whose builds you take can
put any path into your Nix store.

## Getting started

These steps are for NixOS. [What about non-NixOS?](docs/non-nixos.md)

1. Add the flake input `github:fzakaria/potluck`, put
   `potluck.nixosModules.default` in your modules, and switch to:

   ```nix
   services.potluck.enable = true;

   # To take builds as well as send them.
   services.potluck.lend.enable = true;
   services.potluck.lend.cpus = 4;
   services.potluck.lend.memory = "8G";
   ```

2. Start a potluck at <https://nixpotluck.dev>, or open the invite
   somebody sent you.

3. Make the machine yours. Press "Make a code" on
   [your page](https://nixpotluck.dev/me) and run what it shows:

   ```console
   $ sudo potluck join https://nixpotluck.dev/code/...
   ```

4. Build as you always do:

   ```console
   $ nix build nixpkgs#hello
   ```

What your machine has no room for goes to the pool. `--max-jobs 0` sends
everything out.

### Commands

| command                 | what it does                                                  |
| ----------------------- | ------------------------------------------------------------- |
| `potluck join <link>`   | Join with an invite, or add this machine to the ones you have |
| `potluck open`          | Print a link that makes a browser or another machine yours    |
| `potluck invite`        | Print the invites of your potlucks                            |
| `potluck status`        | Show your machines, your potlucks and your credit             |
| `potluck test`          | Have another machine build something tiny, to see it works    |
| `potluck create <name>` | Start a potluck from the terminal                             |

`create` also wants `--server https://nixpotluck.dev`. The site lists
new potlucks by name and size; `--hidden` keeps yours off.

`join` and `create` need `sudo` on NixOS, because the key belongs to the
service. The others work for anybody in `wheel`.

To join a potluck, use the invite a member sent you (`/join/...`). In
most potlucks somebody then has to let you in, on the potluck's page. To add
another machine or your phone to yourself, make a code on
[your page](https://nixpotluck.dev/me) (`/code/...`). Everything you add
shares your credit. A phone can scan the code.

### Your own coordinator

`nixosModules.server` runs one, behind a proxy that has the certificate:

```nix
services.potluck-server = {
  enable = true;
  url = "https://potluck.example";
};
```

## Hacking

```console
$ nix develop
$ nix flake check              # the Rust tests, and the two VM tests
$ nix fmt                      # before committing
$ nix run .#deploy -- <ssh host> <url>
```

## License

MIT, please see [LICENSE](LICENSE).
