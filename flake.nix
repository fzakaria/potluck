{
  description = "A club's machines, pooled into one Nix remote builder";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    # Runs a container in a browser tab: the worker of spike (b).
    tabc.url = "github:fzakaria/tabc";
    tabc.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs =
    {
      self,
      nixpkgs,
      tabc,
    }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};

      # A tab's guest is aarch64 on every host.
      guestPkgs = nixpkgs.legacyPackages.aarch64-linux;

      # GNU hello under a name the binary cache does not have, so that
      # asking for it is asking for a build.
      uncached = hello: hello.overrideAttrs { pname = "potluck-hello"; };
    in
    {
      packages.${system} = {
        # the tunnel and the build hook of spike (a)
        tunnel = import ./nix/tunnel.nix { inherit pkgs; };

        # the worker, as a script that writes its OCI image to stdout
        worker-image = import ./nix/worker-image.nix {
          inherit pkgs;
          inherit (self.packages.${system}) tunnel;
          guestPkgs = pkgs;
          architecture = "amd64";
        };

        hello = uncached pkgs.hello;
        hello-tab = uncached guestPkgs.hello;

        # the smallest build there is: one shell, one file
        trivial-tab = derivation {
          name = "potluck-trivial";
          system = "aarch64-linux";
          builder = "${guestPkgs.busybox-sandbox-shell}/bin/busybox";
          args = [
            "sh"
            "-c"
            "echo built in a tab > $out"
          ];
        };

        # the tab worker, bare and with hello's build inputs in its store
        tab-bundle = import ./spikes/tab/bundle.nix { inherit pkgs guestPkgs; };
        tab-bundle-preloaded = import ./spikes/tab/bundle.nix {
          inherit pkgs guestPkgs;
          preload = [ (uncached guestPkgs.hello).inputDerivation ];
        };

        tabc = tabc.packages.${system}.tabc;
      };
    };
}
