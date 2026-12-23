# `services.angelia-daemon`, the nix-darwin module of ADR 0027 for the daemon.
# It runs the daemon as a launchd agent of `system.primaryUser`, per ADR 0006
# and ADR 0041, so agents run as that user in that user's home with the
# user's own `claude` and `codex` logins. The NixOS options `user`, `group`
# and `stateDir` have no counterpart here.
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
in
{
  imports = [ ./daemon-options.nix ];

  config = lib.mkIf cfg.enable {
    launchd.user.agents.angelia-daemon = {
      command = lib.getExe (user.daemonLauncher pkgs cfg);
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
