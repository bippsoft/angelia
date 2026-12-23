# `services.angelia-daemon`, the Home Manager module of ADR 0027 for the
# daemon. It runs the daemon as a launchd agent on macOS and as a systemd
# user unit on Linux, per ADR 0041, so agents run as the user in the user's
# home with the user's own `claude` and `codex` logins. The NixOS options
# `user`, `group` and `stateDir` have no counterpart here.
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

  launcher = lib.getExe (user.daemonLauncher pkgs cfg);
in
{
  imports = [ ./daemon-options.nix ];

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      (lib.mkIf pkgs.stdenv.hostPlatform.isDarwin {
        launchd.agents.angelia-daemon = {
          enable = true;
          config =
            user.launchdJob {
              name = "angelia-daemon";
              home = config.home.homeDirectory;
            }
            // {
              ProgramArguments = [ launcher ];
              WorkingDirectory = config.home.homeDirectory;
            };
        };
      })

      (lib.mkIf (!pkgs.stdenv.hostPlatform.isDarwin) {
        systemd.user.services.angelia-daemon = {
          Unit.Description = "Angelia daemon";

          # A user unit starts in the user's home and inherits the user's umask.
          Service = {
            Type = "exec";
            ExecStart = launcher;
            Restart = "on-failure";
            RestartSec = "5s";
          };

          Install.WantedBy = [ "default.target" ];
        };
      })
    ]
  );
}
