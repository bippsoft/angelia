# `services.angelia-daemon`, the Home Manager module of ADR 0027 for the
# daemon. It runs the daemon as a launchd agent on macOS and as a systemd
# user unit on Linux, per ADR 0041, so agents run as the user in the user's
# home with the user's own `claude` and `codex` logins. The NixOS options
# `user`, `group`, `developerUser` and `stateDir` have no counterpart here. With
# `coordinatorUrl` set, the service runs `angelia-daemon run` under ADR 0045
# and ADR 0047 with its token in `~/Library/Application Support/angelia-daemon`
# on macOS and in `$XDG_STATE_HOME/angelia-daemon` on Linux.
#
# `nix/user-modules.nix` sets the default `package` and `toolsPackage` from
# this flake.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  user = import ./user-services.nix { inherit lib; };

  cfg = config.services.angelia-daemon;

  inherit (pkgs.stdenv.hostPlatform) isDarwin;

  launcher = lib.getExe (user.daemonLauncher pkgs cfg);

  runArgs = user.daemonRunArgs {
    inherit cfg launcher;
    stateDir = user.daemonStateDir {
      inherit isDarwin;
      home = config.home.homeDirectory;
      inherit (config.xdg) stateHome;
    };
    readJoinTokenFile = isDarwin;
  };

  dials = cfg.coordinatorUrl != null;
in
{
  imports = [ ./daemon-options.nix ];

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      (lib.mkIf isDarwin {
        launchd.agents.angelia-daemon = {
          enable = true;
          config =
            user.launchdJob {
              name = "angelia-daemon";
              home = config.home.homeDirectory;
            }
            // {
              ProgramArguments = [
                (if dials then lib.getExe (user.launchdRun pkgs runArgs) else launcher)
              ];
              WorkingDirectory = config.home.homeDirectory;
            };
        };
      })

      (lib.mkIf (!isDarwin) {
        systemd.user.services.angelia-daemon = {
          Unit.Description = "Angelia daemon";

          # A user unit starts in the user's home and inherits the user's umask.
          Service = {
            Type = "exec";
            ExecStart = if dials then lib.escapeShellArgs runArgs else launcher;
            Restart = "on-failure";
            RestartSec = "5s";
            # A refused join or daemon token, or a revocation while connected,
            # needs the user, so the unit stops.
            RestartPreventExitStatus = user.daemonRefusedStatus;
          }
          // lib.optionalAttrs (cfg.joinTokenFile != null || cfg.githubTokenFile != null) {
            LoadCredential =
              lib.optional (cfg.joinTokenFile != null) "joinToken:${cfg.joinTokenFile}"
              ++ lib.optional (cfg.githubTokenFile != null) "githubToken:${cfg.githubTokenFile}";
          };

          Install.WantedBy = [ "default.target" ];
        };
      })
    ]
  );
}
