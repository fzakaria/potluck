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

      rust = import ./nix/rust.nix { inherit pkgs; };

      # GNU hello under a name the binary cache does not have, so that
      # asking for it is asking for a build.
      uncached = hello: hello.overrideAttrs { pname = "potluck-hello"; };
    in
    {
      packages.${system} = {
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

        # what runs on every machine
        potluck = rust {
          crate = "potluck";
          description = "Pool a club's machines into one Nix remote builder";
        };
        default = self.packages.${system}.potluck;

        # the coordinator of every potluck
        potluck-server = rust {
          crate = "potluck-server";
          description = "The coordinator of every potluck, and their pages";
          buildInputs = [ pkgs.sqlite ];
        };

        # the pages
        site = import ./nix/site.nix {
          inherit pkgs;
          tab = self.packages.${system}.tab-assets;
        };

        # what a lent tab downloads
        tab-assets = import ./nix/tab.nix {
          inherit pkgs guestPkgs;
          unkernel = "${tabc.packages.${system}.share}/unkernel";
        };

        # puts the coordinator and its pages on a machine over ssh
        deploy = import ./nix/deploy.nix {
          inherit pkgs;
          inherit (self.packages.${system}) site;
          server = self.packages.${system}.potluck-server;
        };

        # the relay both sides of the VM test meet on
        iroh-relay = import ./nix/iroh-relay.nix { inherit pkgs; };
      };

      nixosModules = {
        # a machine that builds with the pool, and for it if told to lend
        default = import ./nix/module.nix self;
        # the coordinator
        server = import ./nix/server-module.nix self;
      };

      apps.${system} = {
        # `nix run .#deploy -- <ssh host> <url>`
        deploy = {
          type = "app";
          program = pkgs.lib.getExe self.packages.${system}.deploy;
        };

        # `nix run .#reload`: does a tab's store survive a reload?
        reload = {
          type = "app";
          program = "${pkgs.writeShellScript "potluck-reload" ''
            exec ${pkgs.python3}/bin/python3 ${./spikes/tab/reload}/serve.py \
              ${./spikes/tab/reload} ${tabc.packages.${system}.share}/unkernel ${pkgs.chromium}/bin/chromium
          ''}";
        };
      };

      checks.${system} = {
        inherit (self.packages.${system}) potluck potluck-server site;

        # a build from one home to another, and who may have it
        pool-vm = import ./nix/tests/pool.nix {
          inherit pkgs self;
          inherit (self.packages.${system}) iroh-relay;
        };

        # who goes first when machines are short, and what a build costs
        credit-vm = import ./nix/tests/credit.nix {
          inherit pkgs self;
          inherit (self.packages.${system}) iroh-relay;
        };
      };

      formatter.${system} = import ./nix/formatter.nix { inherit pkgs; };

      devShells.${system}.default = pkgs.mkShell {
        packages = [
          pkgs.cargo
          pkgs.clippy
          pkgs.rustc
          pkgs.rustfmt
          # the tab's module
          pkgs.lld
          pkgs.wasm-bindgen-cli_0_2_126
        ];
        # ring has C code, and the wrapped clang adds flags for the host.
        CC_wasm32_unknown_unknown = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
        AR_wasm32_unknown_unknown = "${pkgs.llvmPackages.llvm}/bin/llvm-ar";
      };
    };
}
