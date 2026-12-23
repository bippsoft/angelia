# `services.angelia-coordinator`, the Home Manager module of ADR 0027 for the
# coordinator. It runs the coordinator as a launchd agent on macOS and as a
# systemd user unit on Linux, per ADR 0041. The options and their assertions
# come from `coordinator-options.nix`, so they match the NixOS module except
# for the default `stateDir`.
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

  inherit (pkgs.stdenv.hostPlatform) isDarwin;

  home = config.home.homeDirectory;
in
{
  imports = [
    (shared.module {
      stateDir = {
        default =
          if isDarwin then
            "${home}/Library/Application Support/angelia-coordinator"
          else
            "${config.xdg.stateHome}/angelia-coordinator";
        defaultText = lib.literalExpression ''
          if pkgs.stdenv.hostPlatform.isDarwin then
            "''${config.home.homeDirectory}/Library/Application Support/angelia-coordinator"
          else
            "''${config.xdg.stateHome}/angelia-coordinator"
        '';
        description = user.stateDirDescription;
      };
      secretNote = "On Linux the file is passed to the user unit through systemd `LoadCredential`, so only the user's service manager needs to read it. On macOS the coordinator reads the file at start, so the user must be able to read it.";
    })
  ];

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      { home.packages = [ (user.ownerBootstrap pkgs cfg) ]; }

      (lib.mkIf isDarwin {
        launchd.agents.angelia-coordinator = {
          enable = true;
          config =
            user.launchdJob {
              name = "angelia-coordinator";
              inherit home;
            }
            // {
              ProgramArguments = [
                (lib.getExe cfg.package)
                "--config"
                "${cfg.configFile}"
              ];
              Umask = user.coordinatorUmask;
            };
        };
      })

      (lib.mkIf (!isDarwin) {
        systemd.user.services.angelia-coordinator = {
          Unit.Description = "Angelia coordinator";

          Service = {
            Type = "exec";
            ExecStart = "${lib.getExe cfg.package} --config ${cfg.configFile}";
            Restart = "on-failure";
            RestartSec = "5s";
            # Each credential is named for its secret, which is where the coordinator looks first.
            LoadCredential = shared.loadCredential cfg.settings;
            UMask = "0077";
          };

          Install.WantedBy = [ "default.target" ];
        };
      })
    ]
  );
}
