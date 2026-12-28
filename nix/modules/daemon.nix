# `services.angelia-daemon`, the NixOS module of ADR 0027 for the daemon. The
# daemon reads no configuration file yet, so this module sets its package, its
# user, its state directory and the tools of ADR 0032 on its `PATH`. The unit
# runs as the dedicated `angelia-daemon` user, or as the developer user named
# by `developerUser` with that user's home bound into it, per ADR 0036. With
# `coordinatorUrl` set, the unit runs `angelia-daemon run` under ADR 0045 and
# ADR 0047, which enrolls with the join token from `joinTokenFile` on the
# first start, rotates the stored daemon token on each later one, and stays
# connected to the coordinator. `signersFile` names the keys that may sign a
# landing, and `githubTokenFile` reaches the daemon as the credential
# `githubToken`, under ADR 0076. The issue that adds a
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

  # The fallbacks apply only to an undeclared user, which fails an
  # assertion, so evaluation reaches the assertion instead of a missing
  # attribute.
  developer = cfg.developerUser;
  developerHome = config.users.users.${developer}.home or "/home/${developer}";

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
  ]
  ++ lib.optionals (cfg.signersFile != null) [
    "--signers-file"
    "${cfg.signersFile}"
  ];
in
{
  imports = [ ./daemon-options.nix ];

  options.services.angelia-daemon = {
    developerUser = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "alice";
      description = ''
        Developer user the daemon and its agents run as, in place of the
        dedicated user. The user must be declared in `users.users`. The unit
        binds that user's home into its namespace read-write and runs there
        with `HOME` set to it, so agents use the user's own `claude` and
        `codex` logins and can register repositories the user owns under
        `/home`. Other homes stay hidden. The daemon token stays in
        `stateDir`, which systemd hands to this user.
      '';
    };

    user = mkOption {
      type = types.str;
      default = if developer == null then defaultName else developer;
      defaultText = lib.literalExpression ''if developerUser == null then "${defaultName}" else developerUser'';
      description = ''
        User the daemon and its agents run as. The module creates the default
        user. Another name must already exist. With `developerUser` set, this
        must equal it.
      '';
    };

    group = mkOption {
      type = types.str;
      default =
        if developer == null then defaultName else config.users.users.${developer}.group or "users";
      defaultText = lib.literalExpression ''if developerUser == null then "${defaultName}" else config.users.users.''${developerUser}.group'';
      description = "Group of the daemon user. The module creates the default group.";
    };

    stateDir = mkOption {
      type = types.str;
      default = "/var/lib/angelia-daemon";
      description = ''
        Directory holding the daemon token, the enrollment record and the
        repository registry. Without `developerUser` it is also the home of
        the daemon user, where agents keep their configuration. It must sit
        under `/var/lib`, since the unit creates it through `StateDirectory`,
        and systemd gives it to the user the unit runs as.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = lib.hasPrefix "/var/lib/" cfg.stateDir;
        message = "services.angelia-daemon.stateDir must be under /var/lib, since the unit creates it as its StateDirectory.";
      }
      {
        assertion = developer == null || config.users.users ? ${developer};
        message = "services.angelia-daemon.developerUser names ${toString developer}, who is not declared in users.users, so the module cannot find the home to bind.";
      }
      {
        assertion = developer == null || cfg.user == developer;
        message = "services.angelia-daemon.user is ${cfg.user} but developerUser is ${toString developer}. Set only developerUser.";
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

      # `nix` builds the flake devShells of task environments under ADR 0062.
      path = [
        cfg.toolsPackage
        config.nix.package
      ];
      environment.HOME = if developer == null then cfg.stateDir else developerHome;
      # Agents start only from the tools package, under ADR 0065.
      environment.ANGELIA_DAEMON_AGENT_DIR = "${cfg.toolsPackage}/bin";

      serviceConfig = {
        Type = "exec";
        ExecStart = if cfg.coordinatorUrl == null then lib.getExe cfg.package else lib.escapeShellArgs run;
        Restart = "on-failure";
        RestartSec = "5s";
        # A refused join or daemon token, or a revocation while connected,
        # needs the operator, so the unit stops.
        RestartPreventExitStatus = refusedStatus;
        LoadCredential =
          lib.optional (cfg.joinTokenFile != null) "joinToken:${cfg.joinTokenFile}"
          ++ lib.optional (cfg.githubTokenFile != null) "githubToken:${cfg.githubTokenFile}";

        User = cfg.user;
        Group = cfg.group;
        StateDirectory = lib.removePrefix "/var/lib/" cfg.stateDir;
        StateDirectoryMode = "0700";
        WorkingDirectory = if developer == null then cfg.stateDir else developerHome;
        # The daemon writes its own files with mode 0600 whatever the umask.
        # A developer's agents write into the developer's repositories, so
        # they get the usual umask there.
        UMask = if developer == null then "0077" else "0022";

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
      }
      // lib.optionalAttrs (developer != null) {
        # A developer user's home is bound back over a read-only tmpfs on
        # `/home`, `/root` and `/run/user`, so the agents reach that home and
        # no other.
        ProtectHome = "tmpfs";
        BindPaths = [ developerHome ];
      };
    };
  };
}
