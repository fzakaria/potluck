<p align="center">
  <img src="docs/img/mark.svg" width="64" height="64" alt="" />
</p>

<h1 align="center">potluck</h1>

<p align="center">
  <b>A club's machines, pooled into one Nix remote builder.</b>
</p>

<p align="center">
  <a href="#what-works">What works</a> ·
  <a href="#try-the-spikes">Try the spikes</a> ·
  <a href="docs/milestone-0.md">Findings</a> ·
  <a href="docs/design.md">Design</a>
</p>

A potluck is a small group that pools its machines. Everybody's builds
go to whoever has a machine free. Lending CPU time earns credit, and
credit moves your own builds up the queue. A browser tab can join too,
as a small and slow worker.

You run builds from your own potluck only, and you accept its outputs
unchecked. Join with people you would give a shell to.

## What works

Milestone 0: the two spikes that had to work first. There is no
coordinator yet, nothing to join, and no credit.

- A build goes from one machine to another through two NATs, over
  [iroh], into a container with its own store.
- A build runs in a browser tab, on the aarch64 Linux of [unkernel],
  under [tabc].

[docs/milestone-0.md](docs/milestone-0.md) has the measurements and what
they change. [docs/design.md](docs/design.md) has the proposal for the
rest.

## Try the spikes

```console
$ nix flake check              # the tests, and two NATed machines in VMs
$ nix run .#reload             # does a tab's store survive a reload?
$ nix build .#site             # a mock-up of the live page
$ nix fmt                      # before committing
```

## Credits

[iroh] carries the streams. [tribuchet] solves a neighbouring problem
with Nix's `external-builders`, and its container taught this one what
Nix's sandbox needs.

## License

MIT, please see [LICENSE](LICENSE).

[iroh]: https://www.iroh.computer
[tabc]: https://github.com/fzakaria/tabc
[unkernel]: https://github.com/pithings/unkernel
[tribuchet]: https://github.com/Mic92/tribuchet
