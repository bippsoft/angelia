# `services.angelia-coordinator`, the nix-darwin module of ADR 0027 for the
# coordinator. It runs the coordinator as a launchd agent of
# `system.primaryUser`, per ADR 0006 and ADR 0041. The options and their
# assertions come from `coordinator-options.nix`, so they match the NixOS
# module except for the default `stateDir`.
#
# `nix/user-modules.nix` sets the default `package` from this flake.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  shared = import ./coordinator-options.nix { inherit lib; };
  user = import ./user-services.nix { inherit lib; };

  cfg = config.services.angelia-coordinator;

  home = user.primaryUserHome config;
in
{
  imports = [
    (shared.module {
      stateDir = {
        default = "${home}/Library/Application Support/angelia-coordinator";
        defaultText = lib.literalMD "`Library/Application Support/angelia-coordinator` in the home of `system.primaryUser`";
        description = user.stateDirDescription;
      };
      secretNote = user.launchdSecretNote;
    })
  ];

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ (user.ownerBootstrap pkgs cfg) ];

    launchd.user.agents.angelia-coordinator = {
      command = "${lib.getExe cfg.package} --config ${cfg.configFile}";
      serviceConfig =
        user.launchdJob {
          name = "angelia-coordinator";
          inherit home;
        }
        // {
          Umask = user.coordinatorUmask;
        };
    };
  };
}
