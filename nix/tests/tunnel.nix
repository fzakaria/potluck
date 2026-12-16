# Milestone 0, end to end and offline. Two machines sit behind two NATs
# and can reach only a relay between them. nix-daemon on the first
# builds on the second: in a rootless container there, not in that
# machine's own store.
#
#   client -- natA --+-- natB -- worker
#                    |
#                  relay
#
# The relay here speaks plain HTTP, without the QUIC service that tells
# a peer its public address, so the builds stay relayed. Punching a hole
# was measured on two real NATs instead (docs/milestone-0.md).
{
  pkgs,
  tunnel,
  worker-image,
  iroh-relay,
}:
let
  lib = pkgs.lib;

  vlan = {
    public = 1;
    clientHome = 2;
    workerHome = 3;
  };
  relayPort = 3340;
  relayUrl = "http://192.168.${toString vlan.public}.1:${toString relayPort}";

  # A home router: its inside may call out, and nothing may call in.
  nat = inside: number: {
    virtualisation.vlans = [
      vlan.public
      inside
    ];
    networking = {
      useDHCP = false;
      firewall.enable = true;
      interfaces.eth1.ipv4.addresses = lib.mkForce [
        {
          address = "192.168.${toString vlan.public}.${toString number}";
          prefixLength = 24;
        }
      ];
      interfaces.eth2.ipv4.addresses = lib.mkForce [
        {
          address = "192.168.${toString inside}.254";
          prefixLength = 24;
        }
      ];
      nat = {
        enable = true;
        externalInterface = "eth1";
        internalInterfaces = [ "eth2" ];
      };
    };
  };

  # A machine whose only way out is its router.
  home = inside: {
    virtualisation.vlans = [ inside ];
    networking = {
      useDHCP = false;
      interfaces.eth1.ipv4.addresses = lib.mkForce [
        {
          address = "192.168.${toString inside}.1";
          prefixLength = 24;
        }
      ];
      defaultGateway = lib.mkForce {
        address = "192.168.${toString inside}.254";
        interface = "eth1";
      };
    };
  };

  # Builds with no inputs: the test is of the way there and back.
  builds = pkgs.writeText "builds.nix" ''
    { name, features ? [ ] }:
    derivation {
      inherit name;
      system = "x86_64-linux";
      builder = "/bin/sh";
      args = [ "-c" "echo built > $out" ];
      requiredSystemFeatures = features;
    }
  '';

  ticket = "/var/lib/potluck/worker.ticket";
in
pkgs.testers.runNixOSTest {
  name = "potluck-tunnel";

  nodes = {
    relay = {
      virtualisation.vlans = [ vlan.public ];
      networking.useDHCP = false;
      networking.interfaces.eth1.ipv4.addresses = lib.mkForce [
        {
          address = "192.168.${toString vlan.public}.1";
          prefixLength = 24;
        }
      ];
      networking.firewall.allowedTCPPorts = [ relayPort ];
      systemd.services.relay = {
        wantedBy = [ "multi-user.target" ];
        serviceConfig.ExecStart = "${lib.getExe iroh-relay} --dev";
      };
    };

    natA = nat vlan.clientHome 2;
    natB = nat vlan.workerHome 3;

    client = {
      imports = [ (home vlan.clientHome) ];
      environment.systemPackages = [ tunnel ];
      systemd.tmpfiles.rules = [ "d /var/lib/potluck 0755 root root" ];
      nix.settings = {
        # Every build has to leave this machine.
        max-jobs = 0;
        substituters = lib.mkForce [ ];
        build-hook = lib.concatStringsSep " " [
          "${lib.getExe tunnel} hook"
          "--key /var/lib/potluck/client.key"
          "--relay ${relayUrl}"
          "--machine worker,x86_64-linux,big-parallel,${ticket}"
        ];
      };
    };

    worker = {
      imports = [ (home vlan.workerHome) ];
      virtualisation.memorySize = 2048;
      virtualisation.diskSize = 4096;
      virtualisation.podman.enable = true;
      environment.systemPackages = [ tunnel ];
      # Rootless, and alive with nobody logged in.
      users.users.potluck = {
        isNormalUser = true;
        linger = true;
      };
    };
  };

  testScript = ''
    BUILD = "nix-build ${builds} --no-out-link"

    def as_potluck(command):
        return f"su - potluck -c '{command}'"

    start_all()
    relay.wait_for_open_port(${toString relayPort})
    client.wait_for_unit("multi-user.target")
    worker.wait_for_unit("multi-user.target")

    with subtest("the two machines cannot reach each other"):
        client.succeed("ping -c 1 192.168.${toString vlan.public}.1")
        worker.succeed("ping -c 1 192.168.${toString vlan.public}.1")
        client.fail("ping -c 1 -W 2 192.168.${toString vlan.workerHome}.1")
        worker.fail("ping -c 1 -W 2 192.168.${toString vlan.clientHome}.1")

    with subtest("a worker starts as a rootless container"):
        member = client.succeed("potluck-spike id --key /var/lib/potluck/client.key").strip()
        worker.succeed(as_potluck("${worker-image} 2>/dev/null | podman load"))
        worker.succeed(as_potluck(
            "mkdir -p data && podman run -d --name worker"
            " --security-opt seccomp=unconfined --security-opt unmask=ALL"
            # No cache can be reached from here, and Nix would wait for one.
            ' -e "NIX_CONFIG=substituters ="'
            " -v ./data:/data localhost/potluck-worker:spike"
            f" serve --key /data/key --ticket-file /data/ticket --relay ${relayUrl} --allow {member}"
            " -- nix-daemon --stdio"
        ))
        worker.wait_for_file("/home/potluck/data/ticket")

    # What a coordinator will do: tell the client who to dial.
    ticket = worker.succeed("cat /home/potluck/data/ticket").strip()
    client.succeed(f"echo {ticket} > ${ticket}")

    with subtest("a build runs on the worker, and its output comes back"):
        out = client.succeed(f"{BUILD} --argstr name hello 2>/tmp/log").strip()
        client.succeed("grep potluck://worker /tmp/log")
        assert client.succeed(f"cat {out}").strip() == "built"

    with subtest("the build was in the container's store, not the host's"):
        worker.succeed(as_potluck(f"podman exec worker cat {out}"))
        worker.fail(f"test -e {out}")

    with subtest("a build that fits nobody fails at once"):
        client.fail(f"timeout 20 {BUILD} --argstr name nofit --arg features '[ \"quantum\" ]' || test $? = 124")

    with subtest("a build waits while the worker is busy"):
        client.succeed("touch /var/lib/potluck/worker.busy")
        client.execute(f"{BUILD} --argstr name waits >/tmp/waits 2>&1 &")
        client.sleep(8)
        client.fail("grep potluck://worker /tmp/waits")
        client.succeed("mv /var/lib/potluck/worker.busy /var/lib/potluck/worker.was-busy")
        client.wait_until_succeeds("grep -- -waits$ /tmp/waits", timeout=60)

    with subtest("a key that is not a member's gets nothing"):
        client.succeed("potluck-spike id --key /tmp/stranger.key")
        client.fail(
            "timeout 30 potluck-spike dial --key /tmp/stranger.key --relay ${relayUrl}"
            " --ticket-file ${ticket} </dev/null | grep ."
        )
        worker.succeed(as_potluck("podman logs worker 2>&1 | grep refused"))
  '';
}
