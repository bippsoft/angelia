# `services.angelia-coordinator`, the NixOS module of ADR 0027 for the
# coordinator. `settings` renders to the TOML file of ADR 0033 with the same
# camelCase keys, and secrets follow ADR 0012 and ADR 0036.
#
# `nix/nixos.nix` sets the default `package` from this flake.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib) mkOption types;

  cfg = config.services.angelia-coordinator;

  settingsFormat = pkgs.formats.toml { };

  # Each secret by its `*File` key and the systemd credential ADR 0033 gives it.
  secrets = [
    {
      file = [ "bootstrapTokenFile" ];
      credential = "bootstrapToken";
    }
    {
      file = [
        "database"
        "passwordFile"
      ];
      credential = "database.password";
    }
    {
      file = [
        "tls"
        "keyFile"
      ];
      credential = "tls.key";
    }
  ];

  showKey = lib.concatStringsSep ".";
  optionName = key: "services.angelia-coordinator.settings.${showKey key}";

  # A string rather than a path, so a path literal cannot copy the secret into
  # the store. A string holding a store path is caught by the assertions.
  secretFile =
    description:
    mkOption {
      type = types.nullOr (
        types.addCheck types.str (lib.hasPrefix "/")
        // {
          description = "absolute path";
        }
      );
      default = null;
      example = "/run/secrets/angelia-coordinator";
      description = ''
        ${description} The file is passed to the unit through systemd
        `LoadCredential`, so only the service manager needs to read it. It must
        not be in the Nix store.
      '';
    };

  nullable =
    type: description:
    mkOption {
      type = types.nullOr type;
      default = null;
      inherit description;
    };

  setSecrets = lib.filter (secret: secret.path != null) (
    map (secret: secret // { path = lib.attrByPath secret.file null cfg.settings; }) secrets
  );

  # TOML has no null, and an unset key keeps the coordinator's own default.
  # Derivations are kept whole so they render as their store path.
  dropNulls =
    attrs:
    lib.mapAttrs (
      _: value: if lib.isAttrs value && !lib.isDerivation value then dropNulls value else value
    ) (lib.filterAttrs (_: value: value != null) attrs);

  configFile = settingsFormat.generate "angelia-coordinator.toml" (dropNulls cfg.settings);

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
          ++ map (secret: "--property=LoadCredential=${secret.credential}:${secret.path}") setSecrets
          ++ [
            "--"
            (lib.getExe cfg.package)
            "--config"
            "${configFile}"
            "owner"
            "bootstrap"
          ]
        )
      } "$@"
    '';
  };

  databaseUrl = cfg.settings.database.url;
  urlHasPassword =
    url:
    builtins.match "[^:/]+://[^/@]*:[^/@]*@.*" url != null
    || builtins.match ".*[?&]password=.*" url != null;
in
{
  options.services.angelia-coordinator = {
    enable = lib.mkEnableOption "angelia-coordinator, which joins daemons into one system";

    package = mkOption {
      type = types.package;
      defaultText = lib.literalExpression "angelia.packages.\${system}.angelia-coordinator";
      description = "The wrapped coordinator package, which carries the web client.";
    };

    configFile = mkOption {
      type = types.path;
      readOnly = true;
      default = configFile;
      defaultText = lib.literalMD "the TOML file rendered from `settings`";
      description = "The file passed to `angelia-coordinator --config`.";
    };

    settings = mkOption {
      default = { };
      description = ''
        The coordinator configuration of ADR 0033, rendered to TOML. Keys
        without an option here pass through unchanged, and the coordinator
        rejects a key it does not know. An option left at `null` is omitted,
        so the coordinator's own default applies.
      '';
      type = types.submodule {
        freeformType = settingsFormat.type;

        options = {
          stateDir = mkOption {
            type = types.str;
            default = "/var/lib/angelia-coordinator";
            description = ''
              Directory holding the SQLite database. It must sit under
              `/var/lib`, since the unit creates it through `StateDirectory`.
            '';
          };

          listenAddress = nullable types.str "Socket address to listen on. The coordinator defaults to `127.0.0.1:8470`.";

          webDir = nullable types.path "Directory of the web build. The package wrapper sets the bundled build.";

          bootstrapTokenFile = secretFile ''
            File holding the bootstrap token for the local owner account, at
            least 32 bytes long. Without it the coordinator generates a token
            and logs it once. `angelia-coordinator-owner-bootstrap
            --password-file -` sets the owner password with this token, read
            from its credential, and the password from standard input. With a
            generated token, pass `--token-file - --password-file -` and give
            the token and the password on two lines.
          '';

          database = {
            url = nullable types.str ''
              Postgres URL with the `postgres` or `postgresql` scheme and no
              password. Leave it unset to use SQLite in `stateDir`.
            '';
            passwordFile = secretFile "File holding the password for the role in `database.url`.";
          };

          tls = {
            certificate = nullable types.path "Certificate chain in PEM form. The certificate is public, so it may be a store path.";
            keyFile = secretFile "File holding the private key that matches `tls.certificate`.";
          };

          otlp.endpoint = nullable types.str "Base URL of an OTLP/HTTP collector with the `http` scheme. Export is off when unset.";

          log = {
            filter = nullable types.str "An `EnvFilter` directive. The coordinator defaults to `info`.";
            format = nullable (types.enum [
              "text"
              "json"
            ]) "Log line format. The coordinator defaults to `text`.";
          };
        };
      };
    };
  };

  config = lib.mkIf cfg.enable {
    assertions =
      map (secret: {
        assertion = !lib.hasPrefix "${builtins.storeDir}/" secret.path;
        message = "${optionName secret.file} points into ${builtins.storeDir}, which is world-readable, so the secret was evaluated into the store. Point it at a file placed at run time, such as by sops-nix or agenix.";
      }) setSecrets
      ++ map (secret: {
        assertion = !lib.hasAttrByPath (lib.splitString "." secret.credential) cfg.settings;
        message = "${optionName (lib.splitString "." secret.credential)} holds a secret, which would be written to the store. Set ${optionName secret.file} to the path of a file holding it.";
      }) secrets
      ++ [
        {
          assertion = databaseUrl == null || !urlHasPassword databaseUrl;
          message = "services.angelia-coordinator.settings.database.url contains a password, which would be written to the store. Remove it and set services.angelia-coordinator.settings.database.passwordFile.";
        }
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
        ExecStart = "${lib.getExe cfg.package} --config ${configFile}";
        Restart = "on-failure";
        RestartSec = "5s";

        DynamicUser = true;
        StateDirectory = lib.removePrefix "/var/lib/" cfg.settings.stateDir;
        StateDirectoryMode = "0700";
        # Each credential is named for its secret, which is where the coordinator looks first.
        LoadCredential = map (secret: "${secret.credential}:${secret.path}") setSecrets;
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
