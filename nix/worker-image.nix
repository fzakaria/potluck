# The worker as one OCI image: Nix with a store of its own, and the
# tunnel's serving end. The host's Nix store is never mounted into it.
#
# The image is made for the architecture of `guestPkgs`, so that the
# aarch64 image is the same description as the x86-64 one.
{
  pkgs,
  guestPkgs,
  tunnel,
  architecture,
}:
let
  nixConf = guestPkgs.writeTextDir "etc/nix/nix.conf" ''
    experimental-features = nix-command
    # Builds are separated from each other inside the container too.
    sandbox = true
    sandbox-fallback = false
    # Root in the container is an ordinary user outside, with no second
    # user to build as.
    build-users-group =
    substituters = https://cache.nixos.org
    trusted-public-keys = cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=
  '';

  accounts = guestPkgs.runCommand "accounts" { } ''
    mkdir -p $out/etc $out/root
    echo 'root:x:0:0:root:/root:/bin/sh' > $out/etc/passwd
    echo 'root:x:0:' > $out/etc/group
  '';
in
pkgs.dockerTools.streamLayeredImage {
  name = "potluck-worker";
  tag = "spike";
  inherit architecture;
  includeNixDB = true;

  contents = [
    guestPkgs.nix
    guestPkgs.busybox
    guestPkgs.cacert
    tunnel
    nixConf
    accounts
  ];
  extraCommands = "mkdir -m 1777 -p tmp";

  config = {
    Entrypoint = [ "/bin/potluck-spike" ];
    Env = [
      "PATH=/bin"
      "HOME=/root"
      "NIX_SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt"
    ];
    Volumes."/nix" = { };
  };
}
