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
  <a href="https://potluck.exe.xyz/how">How it works</a> ·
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

1. Add potluck to your flake and switch:

   ```nix
   {
     inputs.potluck.url = "github:fzakaria/potluck";

     outputs = { nixpkgs, potluck, ... }: {
       nixosConfigurations.my-machine = nixpkgs.lib.nixosSystem {
         modules = [
           ./configuration.nix
           potluck.nixosModules.default
           {
             services.potluck = {
               enable = true;

               # Leave this out to send builds and take none.
               lend = {
                 enable = true;
                 cpus = 4;
                 memory = "8G";
               };
             };
           }
         ];
       };
     };
   }
   ```

2. Start a potluck at <https://potluck.exe.xyz>, or open the invite
   somebody sent you.

3. Make the machine yours. Press "Make a code" on
   [your page](https://potluck.exe.xyz/me) and run what it shows:

   ```console
   $ sudo potluck join https://potluck.exe.xyz/code/...
   ```

4. Build as you always do:

   ```console
   $ nix build nixpkgs#hello
   ```

What your machine has no room for goes to the pool. `--max-jobs 0` sends
everything out.

There is nothing else to set. Nobody has to be in `trusted-users`, and
the machine that builds fetches what it can from its own caches, as if
`builders-use-substitutes` were on.

What you lend is a limit for all builds together, held by systemd. The
builds run through the machine's own Nix, in its own store.

### Commands

| command                 | what it does                                                  |
| ----------------------- | ------------------------------------------------------------- |
| `potluck join <link>`   | Join with an invite, or add this machine to the ones you have |
| `potluck open`          | Print a link that makes a browser or another machine yours    |
| `potluck invite`        | Print the invites of your potlucks                            |
| `potluck status`        | Show your machines, your potlucks and your credit             |
| `potluck create <name>` | Start a potluck from the terminal                             |

`create` also wants `--server https://potluck.exe.xyz`.

`join` and `create` need `sudo` on NixOS, because the key belongs to the
service. The others work for anybody in `wheel`.

`join` takes two kinds of link. An invite (`/join/...`) makes you a new
member. A code (`/code/...`) adds a machine or a browser to the member
you already are, so that all of them share one credit. A phone signs in
by scanning the QR code next to the link.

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
