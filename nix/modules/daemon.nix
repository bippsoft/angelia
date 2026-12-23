# `services.angelia-daemon`, the NixOS module of ADR 0027 for the daemon. The
# daemon reads no configuration file yet, so this module sets its package, its
# user, its state directory and the tools of ADR 0032 on its `PATH`. With
# `coordinatorUrl` set, the unit runs `angelia-daemon run` under ADR 0045 and
# ADR 0047, which enrolls with the join token from `joinTokenFile` on the
# first start, rotates the stored daemon token on each later one, and stays
# connected to the coordinator. The issue that adds a
# daemon configuration adds `settings` and `*File` secrets in the shape
# `coordinator-options.nix` uses. `daemon-options.nix` holds the options this
# module shares with the nix-darwin and Home Manager modules.
#
# `nix/nixos.nix` sets the default `package` and `toolsPackage` from this flake.
{ config, lib, ... }:
let
  inherit (lib) mkOption types;

  cfg = config.services.angelia-daemon;

  defaultName = "angelia-daemon";

  # Refused tokens exit with this status, and retrying cannot help.
  refusedStatus = 2;

  run = [
    (lib.getExe cfg.package)
    "run"
    "--coordinator"
    cfg.coordinatorUrl
  ]
  ++ lib.optionals (cfg.name != null) [
    "--name"
    cfg.name
  ];
in
{
  imports = [ ./daemon-options.nix ];

  options.services.angelia-daemon = {
    user = mkOption {
      type = types.str;
      default = defaultName;
      description = ''
        User the daemon and its agents run as. The module creates the default
        user. Another name must already exist.
      '';
    };

    group = mkOption {
      type = types.str;
      default = defaultName;
      description = "Group of the daemon user. The module creates the default group.";
    };

    stateDir = mkOption {
      type = types.str;
      default = "/var/lib/angelia-daemon";
      description = ''
        Home directory of the daemon user, where agents keep their
        configuration. It must sit under `/var/lib`, since the unit creates it
        through `StateDirectory`.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = lib.hasPrefix "/var/lib/" cfg.stateDir;
        message = "services.angelia-daemon.stateDir must be under /var/lib, since the unit creates it as its StateDirectory.";
      }
    ];

    services.angelia-daemon.name = lib.mkDefault config.networking.hostName;

    users.users = lib.optionalAttrs (cfg.user == defaultName) {
      ${defaultName} = {
        isSystemUser = true;
        inherit (cfg) group;
        home = cfg.stateDir;
      };
    };

    users.groups = lib.optionalAttrs (cfg.group == defaultName) {
      ${defaultName} = { };
    };

    systemd.services.angelia-daemon = {
      description = "Angelia daemon";
      wantedBy = [ "multi-user.target" ];
      # The daemon dials out to its coordinator.
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];

      path = [ cfg.toolsPackage ];
      environment.HOME = cfg.stateDir;

      serviceConfig = {
        Type = "exec";
        ExecStart = if cfg.coordinatorUrl == null then lib.getExe cfg.package else lib.escapeShellArgs run;
        Restart = "on-failure";
        RestartSec = "5s";
        # A refused join or daemon token, or a revocation while connected,
        # needs the operator, so the unit stops.
        RestartPreventExitStatus = refusedStatus;
        LoadCredential = lib.optional (cfg.joinTokenFile != null) "joinToken:${cfg.joinTokenFile}";

        User = cfg.user;
        Group = cfg.group;
        StateDirectory = lib.removePrefix "/var/lib/" cfg.stateDir;
        StateDirectoryMode = "0700";
        WorkingDirectory = cfg.stateDir;
        UMask = "0077";

        # Agents run compilers, test suites and the bubblewrap wrapper around
        # `claude`, so this set leaves out the settings that would break them.
        # `MemoryDenyWriteExecute` stops the JIT in `claude` and Node,
        # `RestrictNamespaces` and `PrivateUsers` stop bubblewrap, and a
        # `SystemCallFilter` would deny the mounts bubblewrap makes. The
        # sandbox tiers of M3 revisit this set.
        CapabilityBoundingSet = [ "" ];
        AmbientCapabilities = [ "" ];
        NoNewPrivileges = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ProtectClock = true;
        ProtectHostname = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        SystemCallArchitectures = "native";
      };
    };
  };
}
