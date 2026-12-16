# The coordinator. It speaks plain HTTP, and a proxy in front of it has
# the certificate.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.potluck-server;
  packages = self.packages.${pkgs.stdenv.hostPlatform.system};
  inherit (lib) types mkOption mkEnableOption;
in
{
  options.services.potluck-server = {
    enable = mkEnableOption "the coordinator of potlucks";

    listen = mkOption {
      type = types.str;
      default = "127.0.0.1:8080";
      description = "The address and port to listen on.";
    };

    url = mkOption {
      type = types.str;
      example = "https://potluck.example";
      description = "The address people use.";
    };

    relay = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "The iroh relay for tabs. The default is n0's public ones.";
    };
  };

  config = lib.mkIf cfg.enable {
    systemd.services.potluck-server = {
      description = "The coordinator of potlucks";
      wantedBy = [ "multi-user.target" ];
      environment = {
        POTLUCK_LISTEN = cfg.listen;
        POTLUCK_URL = cfg.url;
        POTLUCK_SITE = "${packages.site}";
        POTLUCK_DATABASE = "/var/lib/potluck-server/potluck.db";
      }
      // lib.optionalAttrs (cfg.relay != null) { POTLUCK_RELAY = cfg.relay; };
      serviceConfig = {
        ExecStart = lib.getExe packages.potluck-server;
        DynamicUser = true;
        StateDirectory = "potluck-server";
        Restart = "always";
      };
    };
  };
}
