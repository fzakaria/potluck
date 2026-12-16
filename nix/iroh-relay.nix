# iroh's relay at the version of the library the tunnel links. nixpkgs
# carries one from before iroh 1.0.
{ pkgs }:
pkgs.rustPlatform.buildRustPackage rec {
  pname = "iroh-relay";
  version = "1.7.0";

  src = pkgs.fetchCrate {
    inherit pname version;
    hash = "sha256-mqXLSG0EzJpHkMqY4dF78VUIkV+gF53z518+tbGGOxs=";
  };
  cargoLock.lockFile = "${src}/Cargo.lock";

  buildFeatures = [ "server" ];

  # The tests want a network.
  doCheck = false;

  meta.mainProgram = "iroh-relay";
}
