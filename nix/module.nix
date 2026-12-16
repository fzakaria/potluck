# A machine in a potluck. After the switch, `sudo potluck join <invite>`
# once, and Nix asks the pool for what this machine has no room for.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.potluck;
  inherit (lib) types mkOption mkEnableOption;

  socket = "/run/potluck/socket";
  percentPerCpu = 100;

  flag = name: value: lib.optionals (value != null) [ "--${name}=${toString value}" ];
in
{
  options.services.potluck = {
    enable = mkEnableOption "building with the machines of a potluck";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.potluck;
      defaultText = lib.literalExpression "potluck.packages.\${system}.potluck";
      description = "The potluck program.";
    };

    prefer = mkOption {
      type = types.enum [
        "here"
        "pool"
      ];
      default = "here";
      description = "Who gets a build that this machine and the pool both have room for.";
    };

    relay = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "https://relay.example";
      description = "The iroh relay to meet other machines on. The default is n0's public ones.";
    };

    group = mkOption {
      type = types.str;
      default = "wheel";
      description = "The group that may use the `potluck` command without sudo.";
    };

    lend = {
      enable = mkEnableOption ''
        building for the other members. They can put any path into this
        machine's Nix store, as with every Nix remote builder, so lend
        to people you would give root
      '';

      cpus = mkOption {
        type = types.nullOr types.ints.positive;
        default = null;
        description = "Lend at most this many CPUs. The default is all of them.";
      };

      memory = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "8G";
        description = "Lend at most this much memory.";
      };

      jobs = mkOption {
        type = types.nullOr types.ints.positive;
        default = null;
        description = "How many builds at once. The default is one for every 4 CPUs.";
      };
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];

    nix.settings.build-hook = "${lib.getExe cfg.package} --socket ${socket} hook --prefer ${cfg.prefer}";

    systemd.services.potluck = {
      description = "Build with the machines of a potluck";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];
      path = [ config.nix.package ];

      serviceConfig = {
        ExecStart = lib.escapeShellArgs (
          [
            (lib.getExe cfg.package)
            "--socket=${socket}"
            "daemon"
            "--group=${cfg.group}"
          ]
          ++ flag "relay" cfg.relay
          ++ lib.optionals cfg.lend.enable (
            [ "--lend" ]
            ++ flag "cpus" cfg.lend.cpus
            ++ flag "memory" cfg.lend.memory
            ++ flag "jobs" cfg.lend.jobs
          )
        );
        StateDirectory = "potluck";
        StateDirectoryMode = "0700";
        RuntimeDirectory = "potluck";
        Restart = "always";
        RestartSec = 5;
      }
      # Builds run inside this service, so its limits are theirs.
      // lib.optionalAttrs (cfg.lend.cpus != null) {
        CPUQuota = "${toString (cfg.lend.cpus * percentPerCpu)}%";
      }
      // lib.optionalAttrs (cfg.lend.memory != null) {
        MemoryMax = cfg.lend.memory;
      };
    };
  };
}
