# Two homes and one potluck, offline. Alice starts it and her machine
# takes no builds of its own accord; Bob joins with the invite and lends
# his machine.
{
  pkgs,
  self,
  iroh-relay,
}:
let
  network = import ./network.nix { inherit pkgs self iroh-relay; };
  aliceVlan = 2;
  bobVlan = 3;
in
pkgs.testers.runNixOSTest {
  name = "potluck-pool";

  nodes = {
    public = network.public;
    routerA = network.router aliceVlan;
    routerB = network.router bobVlan;

    alice = {
      imports = [ (network.home aliceVlan) ];
      # Every build has to leave this machine.
      nix.settings.max-jobs = 0;
      # As on other systems, where nix-daemon finds a shell and no Nix.
      systemd.services.nix-daemon.environment.PATH = pkgs.lib.mkForce (
        pkgs.lib.makeBinPath [
          pkgs.bash
          pkgs.coreutils
        ]
      );
      # Somebody whom Nix does not trust with settings.
      users.users.ann.isNormalUser = true;
    };

    bob = {
      imports = [ (network.home bobVlan) ];
      virtualisation.cores = 2;
      services.potluck.lend = {
        enable = true;
        cpus = 1;
        memory = "900M";
        jobs = 1;
      };
      nix.settings.system-features = [ "big-parallel" ];
    };
  };

  testScript = ''
    BUILD = "nix-build ${network.builds} --no-out-link"
    SERVER = "${network.serverUrl}"
    CURL = "curl -sf -b /tmp/jar -c /tmp/jar -H 'content-type: application/json'"
    PAGE = f"{SERVER}/api/potluck/sunday-builders"

    def let_in(name):
        """Press the button on the potluck's page, in Alice's browser."""
        waiting = public.succeed(f"{CURL} {PAGE} | jq -e '.knocks[] | select(.name == \"{name}\").member'").strip()
        public.succeed(f"{CURL} {PAGE}/let-in -d '{{\"member\": {waiting}}}'")

    start_all()
    public.wait_for_unit("potluck-server")
    public.wait_for_open_port(8080)
    public.wait_for_open_port(3340)
    alice.wait_for_unit("multi-user.target")
    bob.wait_for_unit("multi-user.target")

    with subtest("the two homes cannot reach each other"):
        # Not before the routers are up.
        alice.wait_until_succeeds("ping -c 1 -W 2 ${network.homeAddress 1}", timeout=120)
        bob.wait_until_succeeds("ping -c 1 -W 2 ${network.homeAddress 1}", timeout=120)
        alice.fail("ping -c 1 -W 2 ${network.homeAddress bobVlan}")
        bob.fail("ping -c 1 -W 2 ${network.homeAddress aliceVlan}")

    with subtest("one command starts a potluck, and one joins it"):
        out = alice.succeed(f"potluck create 'Sunday builders' --as alice --server {SERVER}")
        invite = out.strip().splitlines()[-1].split(": ")[1]
        assert invite.startswith(f"{SERVER}/join/sunday-builders-"), invite
        bob.succeed(f"potluck join {invite} --as bob | grep 'has to let you in'")
        alice.wait_until_succeeds("potluck status | grep 'alice: online'")
        bob.wait_until_succeeds("potluck status | grep 'lends 1 CPUs, 1 builds at once'")

    with subtest("a newcomer gets no builds until somebody lets them in"):
        bob.succeed("potluck status | grep 'Sunday builders: waiting to be let in'")
        alice.fail("potluck test")
        bob.fail(f"potluck invite | grep {invite}")
        code = alice.succeed("potluck open").strip().split("/")[-1]
        public.succeed(f"{CURL} {SERVER}/api/sign-in -d '{{\"code\": \"{code}\"}}'")
        let_in("bob")
        bob.succeed(f"potluck invite | grep {invite}")

    with subtest("a stranger sees the totals of a listed potluck, and nothing else"):
        listed = public.wait_until_succeeds(f"curl -sf {SERVER}/api/listed | grep Sunday", timeout=60)
        for secret in ["alice", "bob", "join", invite.split("/")[-1]]:
            assert secret not in listed, listed
        public.succeed(f"echo '{listed.strip()}' | jq -e '.listed[0].members == 2 and .listed[0].machines == [1] and .totals.potlucks == 1'")

    with subtest("a question asked without the service leaves the worker online"):
        bob.succeed("potluck --socket /tmp/none status | grep 'lends 1 CPUs'")
        bob.succeed("potluck status | grep 'lends 1 CPUs'")

    with subtest("a second machine joins as alice, and not as somebody new"):
        link = alice.succeed("potluck open").strip()
        second = "potluck --state /tmp/second --socket /tmp/none"
        alice.succeed(f"{second} join {link} | grep \"This machine is alice's now\"")
        alice.succeed(f"{second} status | grep -x alice")
        alice.fail(f"{second} join {link}")

    with subtest("a build runs on the friend's machine, and its output comes back"):
        out = alice.succeed(f"{BUILD} --argstr name hello 2>/tmp/log").strip()
        alice.succeed("grep \"on 'bob (bob's)'\" /tmp/log")
        assert alice.succeed(f"cat {out}").strip() == "built"
        bob.succeed(f"test -e {out}")

    with subtest("plain nix build uses the pool"):
        alice.succeed("nix --extra-experimental-features nix-command build --no-link -f ${network.builds} --argstr name plain")
        bob.succeed("ls /nix/store | grep -- -plain$")

    with subtest("potluck test names the machine that built, or says that there is none"):
        alice.succeed("potluck test >/tmp/test 2>&1")
        alice.succeed("grep \"on 'bob (bob's)'\" /tmp/test && grep 'The pool works' /tmp/test")
        # Every time is a new build.
        alice.succeed("potluck test 2>&1 | grep \"on 'bob (bob's)'\"")
        bob.fail("potluck test >/tmp/test 2>&1")
        bob.succeed("grep 'no other machine' /tmp/test")

    with subtest("a restarted worker gets the next build at once"):
        # Alice still has her connection to the worker from before.
        bob.succeed("systemctl restart potluck")
        bob.wait_until_succeeds("potluck status | grep 'lends 1 CPUs'", timeout=60)
        alice.succeed("timeout 5 potluck test")

    with subtest("somebody outside trusted-users builds with the pool too"):
        alice.fail("nix config show trusted-users --extra-experimental-features nix-command | grep -w ann")
        alice.succeed("su - ann -c 'nix --extra-experimental-features nix-command build --no-link -f ${network.builds} --argstr name untrusted'")
        bob.succeed("ls /nix/store | grep -- -untrusted$")

    with subtest("without the module, a worker asks sudo and keeps its owner's key"):
        zoe = "su - zoe -c"
        public.succeed(f"{zoe} 'potluck join {invite} --as zoe'")
        let_in("zoe")
        public.succeed(f"{zoe} 'POTLUCK_RELAY=${network.relayUrl} potluck worker --cpus 1 --memory 500M' >/tmp/worker 2>&1 &")
        public.wait_until_succeeds(f"{zoe} 'potluck status' | grep 'lends 1 CPUs'", timeout=60)
        public.succeed("systemctl show 'run-*.scope' -p MemoryMax | grep 524288000")
        public.succeed("pkill -f 'potluck worker'")
        # The question comes from the machine too, and does not count.
        public.wait_until_succeeds(f"{zoe} 'potluck status' | grep ': offline'", timeout=60)

    with subtest("without the module, potluck build needs nothing running"):
        relay = "POTLUCK_RELAY=${network.relayUrl}"
        arguments = "--max-jobs 0 --no-link -f ${network.builds} --argstr name"
        public.succeed(f"{zoe} '{relay} potluck build {arguments} wrapped'")
        bob.succeed("ls /nix/store | grep -- -wrapped$")

    with subtest("without the module, plain nix build takes the hook as an option"):
        potluck = "potluck --socket /tmp/potluck.sock"
        public.succeed(f"{zoe} '{relay} {potluck} daemon' >/tmp/daemon 2>&1 &")
        public.wait_for_file("/tmp/potluck.sock")
        public.succeed(f"{zoe} 'nix --extra-experimental-features nix-command build {arguments} raw --option build-hook \"$(which potluck) --socket /tmp/potluck.sock hook\"'")
        bob.succeed("ls /nix/store | grep -- -raw$")
        public.succeed("pkill -f 'potluck.sock daemon'")

    with subtest("a build gets no more of the machine than was lent"):
        out = alice.succeed(f"{BUILD} --argstr name cores --argstr script 'echo $NIX_BUILD_CORES > $out' 2>/dev/null").strip()
        assert alice.succeed(f"cat {out}").strip() == "1"
        bob.succeed("systemctl show potluck -p CPUQuotaPerSecUSec | grep =1s")
        bob.succeed("systemctl show potluck -p MemoryMax | grep 943718400")

    with subtest("a build that fits nobody fails at once, and names the feature"):
        alice.fail(f"timeout 20 {BUILD} --argstr name nofit --arg features '[ \"quantum\" ]' 2>/tmp/log || test $? = 124")
        alice.succeed("grep quantum /tmp/log")
        alice.succeed(f"{BUILD} --argstr name fits --arg features '[ \"big-parallel\" ]'")

    with subtest("a build waits while the friend's machine is busy, and nothing else does"):
        slow = "i=0; while [ $i -lt 60000000 ]; do i=$((i+1)); done; echo built > $out"
        alice.execute(f"{BUILD} --argstr name slow --argstr script '{slow}' >/tmp/slow 2>&1 &")
        alice.wait_until_succeeds("grep \"on 'bob\" /tmp/slow")
        alice.execute(f"{BUILD} --argstr name waits >/tmp/waits 2>&1 &")
        alice.sleep(7)
        alice.fail("grep \"on 'bob\" /tmp/waits")
        # A build this machine can do does not wait for the pool.
        alice.succeed(f"timeout 5 {BUILD} --argstr name local --option max-jobs 1")

    with subtest("stopping a build stops it on the friend's machine too"):
        # The brackets keep pgrep from finding its own command line.
        bob.succeed("pgrep -f '[i] -lt 60000000'")
        alice.succeed("pkill -f 'argstr name slow'")
        bob.wait_until_fails("pgrep -f '[i] -lt 60000000'", timeout=30)
        alice.wait_until_succeeds("grep -- -waits$ /tmp/waits", timeout=30)

    with subtest("a friend's machine goes away in the middle of a build"):
        alice.execute(f"{BUILD} --argstr name lost --argstr script '{slow}' >/tmp/lost 2>&1 &")
        alice.wait_until_succeeds("grep \"on 'bob\" /tmp/lost")
        bob.succeed("systemctl kill --signal=KILL potluck")
        alice.wait_until_fails("pgrep -f 'argstr name [l]ost'", timeout=120)
        print("LOST:", alice.succeed("cat /tmp/lost"))
        alice.wait_until_succeeds(f"timeout 30 {BUILD} --argstr name after", timeout=120)

    with subtest("the coordinator restarts, and everybody comes back"):
        public.succeed("systemctl restart potluck-server")
        alice.wait_until_succeeds("potluck status | grep 'bob\\|alice: online'", timeout=60)
        alice.wait_until_succeeds(f"timeout 30 {BUILD} --argstr name again", timeout=120)

    with subtest("the old invite stops working when an admin changes it"):
        code = alice.succeed("potluck open").strip().split("/")[-1]
        curl = "curl -sf -b /tmp/jar -c /tmp/jar -H 'content-type: application/json'"
        public.succeed(f"{curl} {SERVER}/api/sign-in -d '{{\"code\": \"{code}\"}}'")
        public.succeed(f"{curl} {SERVER}/api/potluck/sunday-builders/invite -d '{{}}'")
        public.fail(f"curl -sf {SERVER}/api/invite/{invite.split('/')[-1]}")

    with subtest("a removed member builds nothing, and is told so"):
        members = f"{curl} {SERVER}/api/potluck/sunday-builders | jq '.members[] | select(.name == \"bob\").id'"
        bob_id = public.succeed(members).strip()
        public.succeed(f"{curl} {SERVER}/api/potluck/sunday-builders/remove-member -d '{{\"member\": {bob_id}}}'")
        alice.fail(f"timeout 20 {BUILD} --argstr name alone || test $? = 124")
  '';
}
