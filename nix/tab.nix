# What a lent tab downloads: unkernel, the tab's iroh module, and a disk
# image with an aarch64 Nix. The directory is served under its own store
# hash, so a browser may keep the files for ever.
{
  pkgs,
  guestPkgs,
  unkernel,
}:
let
  lib = pkgs.lib;

  target = "wasm32-unknown-unknown";

  module = pkgs.rustPlatform.buildRustPackage {
    pname = "potluck-tab";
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

    nativeBuildInputs = [
      pkgs.lld
      # The version of the wasm-bindgen library in Cargo.lock.
      pkgs.wasm-bindgen-cli_0_2_126
    ];
    # ring has C code, and the wrapped clang adds flags for the host.
    CC_wasm32_unknown_unknown = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
    AR_wasm32_unknown_unknown = "${pkgs.llvmPackages.llvm}/bin/llvm-ar";

    buildPhase = ''
      runHook preBuild
      cargo build --package potluck-tab --target ${target} --profile wasm --offline
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      wasm-bindgen --target web --no-typescript --out-dir $out \
        target/${target}/wasm/potluck_tab.wasm
      runHook postInstall
    '';
    doCheck = false;
  };

  closure = pkgs.closureInfo {
    rootPaths = [
      guestPkgs.nix
      guestPkgs.busybox
    ];
  };

  nixConf = pkgs.writeText "nix.conf" ''
    experimental-features = nix-command
    # The tab is the sandbox.
    sandbox = false
    build-users-group =
    build-hook =
    max-jobs = 1
    # The page answers for this host with fetch(), from the cache itself.
    substituters = http://cache.nixos.org
    trusted-public-keys = cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=
    # Without a network the client sends everything, and soon.
    connect-timeout = 5
    download-attempts = 2
    # The disk has 4 GB. Below the first figure, collect garbage until
    # there is as much free as the second.
    min-free = 1000000000
    max-free = 2500000000
  '';

  # Nix with a registered closure. The page lays its own disk over it.
  disk =
    pkgs.runCommand "potluck-tab-disk"
      {
        nativeBuildInputs = [
          pkgs.nix
          pkgs.erofs-utils
        ];
      }
      ''
        mkdir -p root/nix/store root/nix/var/nix root/etc root/bin

        # The closure, where its programs expect to find each other.
        while read -r path; do
          cp -a "$path" root/nix/store/
        done < ${closure}/store-paths

        # The guest's Nix knows that the paths are valid.
        export NIX_STATE_DIR=$TMPDIR/state
        nix-store --load-db < ${closure}/registration
        cp -r $NIX_STATE_DIR/db root/nix/var/nix/db
        chmod -R u+w root/nix/var

        for tool in ${guestPkgs.busybox}/bin/* ${guestPkgs.nix}/bin/*; do
          ln -sf "$tool" root/bin/
        done
        cp ${nixConf} root/etc/nix.conf

        mkfs.erofs -zlz4hc,12 -C65536 -T1 --all-root $out root
      '';
in
pkgs.runCommand "potluck-tab-assets" { passthru = { inherit module disk; }; } ''
  mkdir $out
  cp -r ${unkernel} $out/unkernel
  cp ${module}/potluck_tab.js ${module}/potluck_tab_bg.wasm $out/
  cp ${disk} $out/nix.erofs
''
