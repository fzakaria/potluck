# Homes behind their own routers, and the one place they all can reach.
#
#   home -- router --+-- router -- home
#                    |
#                  public: the coordinator and a relay
#
# The relay speaks plain HTTP, without the QUIC service that tells a peer
# its public address, so here every build stays relayed. Punching a hole
# was measured between real NATs instead (docs/design.md).
{
  pkgs,
  self,
  iroh-relay,
}:
let
  lib = pkgs.lib;

  publicVlan = 1;
  relayPort = 3340;
  serverPort = 8080;

  address = vlan: number: "192.168.${toString vlan}.${toString number}";
  static =
    vlan: number:
    lib.mkForce [
      {
        address = address vlan number;
        prefixLength = 24;
      }
    ];
  routerNumber = 254;
in
rec {
  serverUrl = "http://${address publicVlan 1}:${toString serverPort}";
  relayUrl = "http://${address publicVlan 1}:${toString relayPort}";

  # The address of the machine in a home.
  homeAddress = vlan: address vlan 1;

  public = {
    imports = [ self.nixosModules.server ];
    virtualisation.vlans = [ publicVlan ];
    networking.useDHCP = false;
    networking.interfaces.eth1.ipv4.addresses = static publicVlan 1;
    networking.firewall.allowedTCPPorts = [
      relayPort
      serverPort
    ];
    # Somebody with no service, who uses the program as it is.
    users.users.zoe = {
      isNormalUser = true;
      extraGroups = [ "wheel" ];
    };
    security.sudo.wheelNeedsPassword = false;
    nix.settings.trusted-users = [ "zoe" ];
    nix.settings.substituters = lib.mkForce [ ];
    environment.systemPackages = [
      self.packages.${pkgs.stdenv.hostPlatform.system}.potluck
      pkgs.sqlite
      pkgs.jq
    ];
    services.potluck-server = {
      enable = true;
      listen = "0.0.0.0:${toString serverPort}";
      url = serverUrl;
    };
    systemd.services.relay = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${lib.getExe iroh-relay} --dev";
    };
  };

  # A home's router: its inside may call out, and nothing may call in.
  router = vlan: {
    virtualisation.vlans = [
      publicVlan
      vlan
    ];
    networking = {
      useDHCP = false;
      firewall.enable = true;
      interfaces.eth1.ipv4.addresses = static publicVlan vlan;
      interfaces.eth2.ipv4.addresses = static vlan routerNumber;
      nat = {
        enable = true;
        externalInterface = "eth1";
        internalInterfaces = [ "eth2" ];
      };
    };
  };

  # A machine whose only way out is its router, with potluck installed.
  home = vlan: {
    imports = [ self.nixosModules.default ];
    virtualisation.vlans = [ vlan ];
    networking = {
      useDHCP = false;
      interfaces.eth1.ipv4.addresses = static vlan 1;
      defaultGateway = lib.mkForce {
        address = address vlan routerNumber;
        interface = "eth1";
      };
    };
    # No cache can be reached from here, and Nix would wait for one.
    nix.settings.substituters = lib.mkForce [ ];
    services.potluck = {
      enable = true;
      relay = relayUrl;
    };
  };

  # Builds with no inputs: the tests are of the way there and back.
  builds = pkgs.writeText "builds.nix" ''
    { name, script ? "echo built > $out", features ? [ ] }:
    derivation {
      inherit name;
      system = "x86_64-linux";
      builder = "/bin/sh";
      args = [ "-c" script ];
      requiredSystemFeatures = features;
    }
  '';
}
