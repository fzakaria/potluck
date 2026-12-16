# One program of the Rust workspace.
{ pkgs }:
{
  crate,
  description,
  buildInputs ? [ ],
}:
let
  lib = pkgs.lib;
in
pkgs.rustPlatform.buildRustPackage {
  pname = crate;
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [ pkgs.pkg-config ];
  inherit buildInputs;

  cargoBuildFlags = [ "--package=${crate}" ];
  cargoTestFlags = [
    "--package=${crate}"
    "--package=potluck-protocol"
  ];

  meta = {
    inherit description;
    license = lib.licenses.mit;
    mainProgram = crate;
    platforms = lib.platforms.linux;
  };
}
