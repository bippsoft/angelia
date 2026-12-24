# `services.angelia-coordinator`, the NixOS module of ADR 0027 for the
# coordinator. Its options and their assertions live in
# `coordinator-options.nix`, shared with the nix-darwin and Home Manager
# modules, and this file adds the systemd unit of ADR 0036 and the owner
# bootstrap wrapper of ADR 0039, which needs the unit's `DynamicUser`.
#
# `nix/nixos.nix` sets the default `package` from this flake.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  shared = import ./coordinator-options.nix { inherit lib; };

  cfg = config.services.angelia-coordinator;

  # `angelia-coordinator owner bootstrap` in a transient unit as the service's
  # dynamic user, with its state directory and credentials. Run as root
  # directly, the command would leave root-owned files in the state directory
  # and could not read the credential. Secrets reach it on standard input.
  ownerBootstrap = pkgs.writeShellApplication {
    name = "angelia-coordinator-owner-bootstrap";
    runtimeInputs = [ config.systemd.package ];
    text = ''
      exec systemd-run ${
        lib.escapeShellArgs (
          [
            "--quiet"
            "--wait"
            "--pipe"
            "--collect"
            "--service-type=exec"
            "--property=DynamicUser=yes"
            "--property=User=angelia-coordinator"
            "--property=StateDirectory=${lib.removePrefix "/var/lib/" cfg.settings.stateDir}"
            "--property=StateDirectoryMode=0700"
            "--property=UMask=0077"
          ]
          ++ map (credential: "--property=LoadCredential=${credential}") (shared.loadCredential cfg.settings)
          ++ [
            "--"
            (lib.getExe cfg.package)
            "--config"
            "${cfg.configFile}"
            "owner"
            "bootstrap"
          ]
        )
      } "$@"
    '';
  };
in
{
  imports = [
    (shared.module {
      stateDir = {
        default = "/var/lib/angelia-coordinator";
        description = ''
          Directory holding the SQLite database. It must sit under
          `/var/lib`, since the unit creates it through `StateDirectory`, on a
          persistent local disk whose fsync reaches the disk.
        '';
      };
      secretNote = "The file is passed to the unit through systemd `LoadCredential`, so only the service manager needs to read it.";
    })
  ];

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = lib.hasPrefix "/var/lib/" cfg.settings.stateDir;
        message = "services.angelia-coordinator.settings.stateDir must be under /var/lib, since the unit creates it as its StateDirectory.";
      }
    ];

    environment.systemPackages = [ ownerBootstrap ];

    systemd.services.angelia-coordinator = {
      description = "Angelia coordinator";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];

      serviceConfig = {
        Type = "exec";
        ExecStart = "${lib.getExe cfg.package} --config ${cfg.configFile}";
        Restart = "on-failure";
        RestartSec = "5s";

        DynamicUser = true;
        StateDirectory = lib.removePrefix "/var/lib/" cfg.settings.stateDir;
        StateDirectoryMode = "0700";
        # Each credential is named for its secret, which is where the coordinator looks first.
        LoadCredential = shared.loadCredential cfg.settings;
        UMask = "0077";

        CapabilityBoundingSet = [ "" ];
        AmbientCapabilities = [ "" ];
        NoNewPrivileges = true;
        PrivateUsers = true;
        PrivateTmp = true;
        PrivateDevices = true;
        DevicePolicy = "closed";
        ProtectSystem = "strict";
        ProtectHome = true;
        ProtectClock = true;
        ProtectHostname = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectProc = "invisible";
        ProcSubset = "pid";
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        RemoveIPC = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
          "~@resources"
        ];
        SystemCallErrorNumber = "EPERM";
      };
    };
  };
}
