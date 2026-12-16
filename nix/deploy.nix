# `nix run .#deploy -- <ssh host> <url>`: put the coordinator on a machine
# that has systemd and ssh, and need not have Nix. The programs go there
# as the store paths that they are, so the path at the foot of every page
# is a true one.
{
  pkgs,
  server,
  site,
}:
let
  closure = pkgs.closureInfo {
    rootPaths = [
      server
      site
    ];
  };

  port = 8000;
in
pkgs.writeShellApplication {
  name = "potluck-deploy";
  runtimeInputs = [
    pkgs.gnutar
    pkgs.openssh
    pkgs.zstd
  ];
  text = ''
    host=''${1:?usage: deploy <ssh host> <url>}
    url=''${2:?usage: deploy <ssh host> <url>}

    # Store paths never change, so the ones that are there are kept.
    tar --create --zstd --absolute-names --files-from=${closure}/store-paths |
      ssh "$host" 'sudo tar --extract --zstd --absolute-names --skip-old-files'

    ssh "$host" 'sudo tee /etc/systemd/system/potluck.service >/dev/null' < <(cat <<UNIT
    [Unit]
    Description=The coordinator of every potluck
    After=network-online.target
    Wants=network-online.target

    [Service]
    ExecStart=${pkgs.lib.getExe server}
    Environment=POTLUCK_LISTEN=0.0.0.0:${toString port}
    Environment=POTLUCK_URL=$url
    Environment=POTLUCK_SITE=${site}
    Environment=POTLUCK_DATABASE=/var/lib/potluck/potluck.db
    DynamicUser=true
    StateDirectory=potluck
    ProtectHome=true
    Restart=always

    [Install]
    WantedBy=multi-user.target
    UNIT
    )

    ssh "$host" 'sudo systemctl daemon-reload &&
      sudo systemctl enable potluck &&
      sudo systemctl restart potluck &&
      sleep 1 && systemctl is-active potluck'
  '';
}
