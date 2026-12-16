# The worker of spike (b), as an OCI bundle that tabc runs in a browser
# tab: Nix with a store of its own, for the tab's aarch64 guest.
#
# `preload` names store paths that the bundle also carries, registered
# in its Nix database. A build's inputs go there when the spike is to
# time the build and not the copying of inputs.
{
  pkgs,
  guestPkgs,
  preload ? [ ],
}:
let
  closure = pkgs.closureInfo {
    rootPaths = [
      guestPkgs.nix
      guestPkgs.busybox
    ]
    ++ preload;
  };

  nixConf = pkgs.writeText "nix.conf" ''
    experimental-features = nix-command
    # The tab is the sandbox: one guest, one build, and the guest is
    # thrown away with the connection.
    sandbox = false
    build-users-group =
    # The client sends what is missing. The guest has no network.
    substitute = false
  '';

  config = {
    ociVersion = "1.0.2";
    hostname = "potluck-tab";
    root.path = "rootfs";
    process = {
      terminal = false;
      user = {
        uid = 0;
        gid = 0;
      };
      args = [
        "nix-daemon"
        "--stdio"
      ];
      env = [
        "PATH=/bin"
        "HOME=/root"
      ];
      cwd = "/";
    };
  };
in
pkgs.runCommand "potluck-tab-bundle" { nativeBuildInputs = [ pkgs.nix ]; } ''
  root=$out/rootfs
  mkdir -p $root/nix/store $root/nix/var/nix $root/etc/nix $root/tmp $root/root $root/bin

  # The closure, where its binaries expect to find each other.
  while read -r path; do
    cp -a "$path" $root/nix/store/
  done < ${closure}/store-paths

  # The guest's Nix knows the paths are valid.
  export NIX_STATE_DIR=$TMPDIR/state
  nix-store --load-db < ${closure}/registration
  cp -r $NIX_STATE_DIR/db $root/nix/var/nix/db
  chmod -R u+w $root/nix/var

  for tool in ${guestPkgs.busybox}/bin/* ${guestPkgs.nix}/bin/*; do
    ln -sf "$tool" $root/bin/
  done

  cp ${nixConf} $root/etc/nix/nix.conf
  echo 'root:x:0:0:root:/root:/bin/sh' > $root/etc/passwd
  echo 'root:x:0:' > $root/etc/group
  cp ${pkgs.writeText "config.json" (builtins.toJSON config)} $out/config.json
''
