# The program of spike (a): the tunnel's two ends and the build hook.
{ pkgs }:
let
  lib = pkgs.lib;
in
pkgs.rustPlatform.buildRustPackage {
  pname = "potluck-spike";
  version = "0.0.0";

  src = lib.fileset.toSource {
    root = ../spikes/tunnel;
    fileset = lib.fileset.unions [
      ../spikes/tunnel/Cargo.toml
      ../spikes/tunnel/Cargo.lock
      ../spikes/tunnel/src
    ];
  };
  cargoLock.lockFile = ../spikes/tunnel/Cargo.lock;

  meta = {
    description = "Nix's remote builder protocol over iroh";
    license = lib.licenses.mit;
    mainProgram = "potluck-spike";
    platforms = lib.platforms.linux;
  };
}
