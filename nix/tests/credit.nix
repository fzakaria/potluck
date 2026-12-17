# One small machine and two people who want it at once. Dora lends it.
# Both of the others have eaten from the pool before, Carl more than Bea.
{
  pkgs,
  self,
  iroh-relay,
}:
let
  network = import ./network.nix { inherit pkgs self iroh-relay; };

  guest = vlan: {
    imports = [ (network.home vlan) ];
    nix.settings.max-jobs = 0;
  };
in
pkgs.testers.runNixOSTest {
  name = "potluck-credit";

  nodes = {
    public = network.public;
    routerB = network.router 2;
    routerC = network.router 3;
    routerD = network.router 4;
    bea = guest 2;
    carl = guest 3;
    dora = {
      imports = [ (network.home 4) ];
      services.potluck.lend = {
        enable = true;
        jobs = 1;
      };
    };
  };

  testScript = ''
    import json

    BUILD = "nix-build ${network.builds} --no-out-link"
    SERVER = "${network.serverUrl}"
    CURL = "curl -sf -b /tmp/jar -c /tmp/jar -H 'content-type: application/json'"

    def busy(rounds):
        return f"i=0; while [ $i -lt {rounds} ]; do i=$((i+1)); done; echo built > $out"

    def pool():
        return json.loads(public.succeed(f"{CURL} {SERVER}/api/potluck/club"))

    def member(name):
        return next(one for one in pool()["members"] if one["name"] == name)

    start_all()
    public.wait_for_open_port(8080)
    public.wait_for_open_port(3340)
    for machine in [bea, carl, dora]:
        machine.wait_for_unit("multi-user.target")
        # Not before its router is up.
        machine.wait_until_succeeds("ping -c 1 -W 2 ${network.homeAddress 1}", timeout=120)

    out = dora.succeed(f"potluck create Club --as dora --server {SERVER}")
    invite = out.strip().splitlines()[-1].split(": ")[1]
    code = dora.succeed("potluck open").strip().split("/")[-1]
    public.succeed(f"{CURL} {SERVER}/api/sign-in -d '{{\"code\": \"{code}\"}}'")
    public.succeed(f"{CURL} {SERVER}/api/potluck/club/door -d '{{\"door\": \"anyone\"}}'")
    bea.succeed(f"potluck join {invite} --as bea")
    carl.succeed(f"potluck join {invite} --as carl")
    dora.wait_until_succeeds("potluck status | grep 'lends'")
    for machine in [bea, carl]:
        machine.wait_until_succeeds("potluck status | grep online")

    with subtest("an idle machine earns by being there"):
        public.wait_until_succeeds(f"{CURL} {SERVER}/api/potluck/club | jq -e '.members[] | select(.name == \"dora\").standby > 0'", timeout=60)
        assert member("bea")["credit"] == 0

    with subtest("a build moves credit from the one who asked to the owner"):
        carl.succeed(f"{BUILD} --argstr name big --argstr script '{busy(20000000)}'")
        dora_now, carl_now = member("dora"), member("carl")
        assert carl_now["eaten"] > 1, carl_now
        assert abs(carl_now["eaten"] - dora_now["brought"]) < 1e-6
        assert abs(carl_now["credit"] + carl_now["eaten"]) < 0.01 * carl_now["eaten"]

    with subtest("the page shows the build, its cost and its machine"):
        job = pool()["jobs"][0]
        assert job["name"] == "big" and job["worker"] == "dora" and job["outcome"] == "built", job
        assert job["cost"] > 1

    with subtest("the one with more credit goes first, though the other asked first"):
        dora_busy = f"{BUILD} --argstr name first --argstr script '{busy(60000000)}'"
        carl.execute(f"{dora_busy} >/tmp/first 2>&1 &")
        carl.wait_until_succeeds("grep \"on 'dora\" /tmp/first")
        # One at a time there, so both of these have to wait.
        carl.execute(f"{BUILD} --argstr name carls >/tmp/carls 2>&1 &")
        public.wait_until_succeeds(f"{CURL} {SERVER}/api/potluck/club | jq -e '.queue | length == 1'")
        bea.execute(f"{BUILD} --argstr name beas --argstr script '{busy(20000000)}' >/tmp/beas 2>&1 &")
        public.wait_until_succeeds(f"{CURL} {SERVER}/api/potluck/club | jq -e '.queue | length == 2'")
        assert [one["member"] for one in pool()["queue"]] == ["bea", "carl"]

        carl.wait_until_succeeds("grep -- -first$ /tmp/first", timeout=300)
        bea.wait_until_succeeds("grep -- -beas$ /tmp/beas", timeout=300)
        carl.wait_until_succeeds("grep -- -carls$ /tmp/carls", timeout=300)
        names = [job["name"] for job in pool()["jobs"]]
        assert names == ["carls", "beas", "first", "big"], names

    with subtest("the pages do not show a potluck to strangers"):
        public.fail(f"curl -sf {SERVER}/api/potluck/club")
  '';
}
