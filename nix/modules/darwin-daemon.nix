# `services.angelia-daemon`, the nix-darwin module of ADR 0027 for the daemon.
# It runs the daemon as a launchd agent of `system.primaryUser`, per ADR 0006
# and ADR 0041, so agents run as that user in that user's home with the
# user's own `claude` and `codex` logins. The NixOS options `user`, `group`,
# `developerUser` and `stateDir` have no counterpart here. With `coordinatorUrl` set, the
# agent runs `angelia-daemon run` under ADR 0045 and ADR 0047 with its token
# in `~/Library/Application Support/angelia-daemon`.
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

  home = user.primaryUserHome config;

  launcher = lib.getExe (user.daemonLauncher pkgs cfg);

  run = user.launchdRun pkgs (
    user.daemonRunArgs {
      inherit cfg launcher;
      stateDir = user.daemonStateDir {
        inherit home;
        isDarwin = true;
      };
      readJoinTokenFile = true;
    }
  );
in
{
  imports = [ ./daemon-options.nix ];

  config = lib.mkIf cfg.enable {
    services.angelia-daemon.name = lib.mkDefault config.networking.hostName;

    launchd.user.agents.angelia-daemon = {
      command = if cfg.coordinatorUrl == null then launcher else lib.getExe run;
      serviceConfig =
        user.launchdJob {
          name = "angelia-daemon";
          inherit home;
        }
        // {
          WorkingDirectory = home;
        };
    };
  };
}
