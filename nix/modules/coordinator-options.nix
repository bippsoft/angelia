# The `services.angelia-coordinator` options and assertions the NixOS,
# nix-darwin and Home Manager modules share, per ADR 0036 and ADR 0041.
# `settings` renders to the TOML file of ADR 0033 with the same camelCase keys,
# and secrets follow ADR 0012.
#
# `module` takes the default and description of `settings.stateDir` and a
# sentence on how each `*File` reaches the coordinator, since both differ by
# service manager. `loadCredential` gives each set secret as the
# `ID:PATH` value systemd `LoadCredential` takes.
{ lib }:
let
  inherit (lib) mkOption types;

  # Each secret by its `*File` key and the credential name ADR 0033 gives it.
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

  setSecrets =
    settings:
    lib.filter (secret: secret.path != null) (
      map (secret: secret // { path = lib.attrByPath secret.file null settings; }) secrets
    );

  showKey = lib.concatStringsSep ".";
  optionName = key: "services.angelia-coordinator.settings.${showKey key}";

  urlHasPassword =
    url:
    builtins.match "[^:/]+://[^/@]*:[^/@]*@.*" url != null
    || builtins.match ".*[?&]password=.*" url != null;

  # TOML has no null, and an unset key keeps the coordinator's own default.
  # Derivations are kept whole so they render as their store path.
  dropNulls =
    attrs:
    lib.mapAttrs (
      _: value: if lib.isAttrs value && !lib.isDerivation value then dropNulls value else value
    ) (lib.filterAttrs (_: value: value != null) attrs);
in
{
  loadCredential =
    settings: map (secret: "${secret.credential}:${secret.path}") (setSecrets settings);

  module =
    { stateDir, secretNote }:
    {
      config,
      pkgs,
      ...
    }:
    let
      cfg = config.services.angelia-coordinator;

      settingsFormat = pkgs.formats.toml { };

      # A string rather than a path, so a path literal cannot copy the secret
      # into the store. A string holding a store path is caught by the assertions.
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
          description = "${lib.trim description} ${secretNote} It must not be in the Nix store.";
        };

      nullable =
        type: description:
        mkOption {
          type = types.nullOr type;
          default = null;
          inherit description;
        };

      databaseUrl = cfg.settings.database.url;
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
          default = settingsFormat.generate "angelia-coordinator.toml" (dropNulls cfg.settings);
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
              stateDir =
                mkOption {
                  type = types.str;
                  inherit (stateDir) default description;
                }
                // lib.optionalAttrs (stateDir ? defaultText) { inherit (stateDir) defaultText; };

              listenAddress = nullable types.str "Socket address to listen on. The coordinator defaults to `127.0.0.1:8470`.";

              trustedProxies = nullable (types.listOf types.str) ''
                Addresses and CIDR ranges of reverse proxies, such as
                `127.0.0.1` or `10.0.0.0/8`. For a request from one of them, the
                client address for the per-address login limit and the log comes
                from `Forwarded` or `X-Forwarded-For`, and a request carrying
                both uses the proxy's own address. Headers from any other peer
                are ignored. The coordinator trusts no proxy by default.
              '';

              webDir = nullable types.path "Directory of the web build. The package wrapper sets the bundled build.";

              webauthn = {
                rpId = nullable types.str ''
                  WebAuthn relying party id for passkeys under ADR 0050, a
                  lower-case domain such as `angelia.example.com` that the host
                  of every origin in `webauthn.origins` equals or ends in.
                  Passkeys are bound to it, so changing it leaves registered
                  passkeys unusable. Passkeys are off while it is unset.
                '';
                origins = nullable (types.listOf types.str) ''
                  Origins the web client is served from, such as
                  `https://angelia.example.com:8470`, each `https` or `http` on
                  `localhost`. The coordinator defaults to `https://` followed by
                  `webauthn.rpId`.
                '';
              };

              bootstrapTokenFile = secretFile ''
                File holding the bootstrap token for the local owner account, at
                least 32 bytes long. Without it the coordinator generates a token
                and logs it once. `angelia-coordinator-owner-bootstrap
                --password-file -` sets the owner password with this token and
                the password from standard input. With a generated token, pass
                `--token-file - --password-file -` and give the token and the
                password on two lines.
              '';

              database = {
                url = nullable types.str ''
                  Postgres URL with the `postgres` or `postgresql` scheme and no
                  password. It names the host or socket directory, the user and the
                  database, since the coordinator reads no `PG*` environment
                  variable. Over TCP, add `sslmode=verify-full` so the coordinator
                  checks the server certificate and host name. Leave it unset to
                  use SQLite in `stateDir`.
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
          }) (setSecrets cfg.settings)
          ++ map (secret: {
            assertion = !lib.hasAttrByPath (lib.splitString "." secret.credential) cfg.settings;
            message = "${optionName (lib.splitString "." secret.credential)} holds a secret, which would be written to the store. Set ${optionName secret.file} to the path of a file holding it.";
          }) secrets
          ++ [
            {
              assertion = databaseUrl == null || !urlHasPassword databaseUrl;
              message = "services.angelia-coordinator.settings.database.url contains a password, which would be written to the store. Remove it and set services.angelia-coordinator.settings.database.passwordFile.";
            }
          ];
      };
    };
}
