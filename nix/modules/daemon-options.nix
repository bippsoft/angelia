# The `services.angelia-daemon` options and assertions the NixOS, nix-darwin
# and Home Manager modules share, per ADR 0036 and ADR 0041. The NixOS module
# adds the dedicated user, `developerUser` and the state directory, which a
# user's own agent does not need. With `coordinatorUrl` set, each module runs `angelia-daemon
# run` under ADR 0045 and ADR 0047.
{ config, lib, ... }:
let
  inherit (lib) mkOption types;

  cfg = config.services.angelia-daemon;
in
{
  options.services.angelia-daemon = {
    enable = lib.mkEnableOption "angelia-daemon, which hosts agent sessions on a development host";

    package = mkOption {
      type = types.package;
      defaultText = lib.literalExpression "angelia.packages.\${system}.angelia-daemon";
      description = "The daemon package.";
    };

    toolsPackage = mkOption {
      type = types.package;
      defaultText = lib.literalExpression "angelia.packages.\${system}.daemon-tools";
      description = ''
        The `claude`, `codex`, `jj`, `git` and `direnv` binaries the daemon
        runs, put first on its `PATH`. The daemon starts `claude` and `codex`
        from its `bin` only, and never from the `PATH` of a task environment.
        The default holds the unfree `claude` binary of ADR 0032.
      '';
    };

    coordinatorUrl = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "https://coordinator.example:8470";
      description = ''
        Base URL of the coordinator. When set, the service runs
        `angelia-daemon run`, which exchanges the join token for a daemon
        token on the first start and rotates the daemon token on each later
        start and every 24 hours. It then stays connected to the coordinator
        and dials again with backoff when the connection is lost. The daemon
        opens no listening port.
      '';
    };

    joinTokenFile = mkOption {
      type = types.nullOr (
        types.addCheck types.str (lib.hasPrefix "/")
        // {
          description = "absolute path";
        }
      );
      default = null;
      example = "/run/secrets/angelia-join-token";
      description = ''
        File holding a join token the owner minted on the coordinator. It is
        read only until the daemon holds a token in its state directory. The
        token works once, so the file can be removed with this option after
        the first start. Under systemd, on NixOS and in a Home Manager user
        unit, the file reaches the daemon as the credential `joinToken`, so
        only the service manager needs to read it. Under launchd the daemon
        reads the file itself, so the user it runs as must be able to read
        it. It must not be in the Nix store.
      '';
    };

    name = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = ''
        Name the coordinator shows for this daemon. The NixOS and nix-darwin
        modules default it to `networking.hostName`. Under Home Manager it
        has no default, and the daemon enrolls without a name.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.joinTokenFile == null || !lib.hasPrefix "${builtins.storeDir}/" cfg.joinTokenFile;
        message = "services.angelia-daemon.joinTokenFile points into ${builtins.storeDir}, which is world-readable, so the secret was evaluated into the store. Point it at a file placed at run time, such as by sops-nix or agenix.";
      }
      {
        assertion = cfg.joinTokenFile == null || cfg.coordinatorUrl != null;
        message = "services.angelia-daemon.joinTokenFile is set but services.angelia-daemon.coordinatorUrl is not, so nothing would use the token.";
      }
    ];
  };
}
