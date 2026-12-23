# The NixOS modules of ADR 0027 and ADR 0036, and their checks on Linux.
#
# `nixosModules.angelia-coordinator` and `nixosModules.angelia-daemon` take
# their default packages from this flake for the host's system.
# `checks.nixos-module-assertions` evaluates host configurations and fails
# evaluation when an assertion does not fire as expected.
# `checks.nixos-modules` is the VM test in `nix/tests/modules.nix`.
{ lib, moduleWithSystem, ... }:
let
  coordinator = moduleWithSystem (
    { config }:
    {
      imports = [ ./modules/coordinator.nix ];
      services.angelia-coordinator.package = lib.mkDefault config.packages.angelia-coordinator;
    }
  );

  daemon = moduleWithSystem (
    { config }:
    {
      imports = [ ./modules/daemon.nix ];
      services.angelia-daemon = {
        package = lib.mkDefault config.packages.angelia-daemon;
        toolsPackage = lib.mkDefault config.packages.daemon-tools;
      };
    }
  );
in
{
  flake.nixosModules = {
    angelia-coordinator = coordinator;
    angelia-daemon = daemon;
  };

  perSystem =
    { config, pkgs, ... }:
    let
      # The option name opening each failed assertion from the coordinator module.
      failedOptions =
        settings:
        let
          host = pkgs.nixos {
            imports = [ coordinator ];
            services.angelia-coordinator = {
              enable = true;
              inherit settings;
            };
            boot.loader.grub.enable = false;
            fileSystems."/" = {
              device = "none";
              fsType = "tmpfs";
            };
            system.stateVersion = lib.trivial.release;
          };
        in
        map (assertion: lib.head (lib.splitString " " assertion.message)) (
          lib.filter (
            assertion: !assertion.assertion && lib.hasPrefix "services.angelia-coordinator." assertion.message
          ) host.config.assertions
        );

      expectFailed =
        name: settings: expected:
        let
          actual = failedOptions settings;
        in
        lib.assertMsg (
          actual == map (option: "services.angelia-coordinator.settings.${option}") expected
        ) "${name}: expected assertions on ${builtins.toJSON expected}, got ${builtins.toJSON actual}";

      storePath = "${builtins.storeDir}/00000000000000000000000000000000-secret/secret";

      assertionsHold =
        expectFailed "secret files outside the store" {
          bootstrapTokenFile = "/run/secrets/bootstrap-token";
          database.url = "postgres://angelia@db.internal/angelia";
          database.passwordFile = "/run/secrets/database-password";
          tls.certificate = "/etc/angelia/coordinator.crt";
          tls.keyFile = "/run/secrets/coordinator.key";
        } [ ]
        &&
          expectFailed "secret files in the store"
            {
              bootstrapTokenFile = storePath;
              tls.keyFile = storePath;
            }
            [
              "bootstrapTokenFile"
              "tls.keyFile"
            ]
        &&
          expectFailed "literal secrets"
            {
              bootstrapToken = "token";
              database.url = "postgres://angelia:password@db.internal/angelia";
              database.password = "password";
              tls.key = "key";
            }
            [
              "bootstrapToken"
              "database.password"
              "tls.key"
              "database.url"
            ]
        && expectFailed "password in a URL query" {
          database.url = "postgresql://db.internal/angelia?user=angelia&password=password";
        } [ "database.url" ]
        && expectFailed "state directory outside /var/lib" { stateDir = "/srv/angelia"; } [ "stateDir" ];

      # `jj` and `git` from `daemon-tools`, without the unfree `claude`.
      testTools = pkgs.buildEnv {
        name = "angelia-test-tools";
        paths = with config.packages.daemon-tools.tools; [
          jj
          git
        ];
        pathsToLink = [ "/bin" ];
      };
    in
    {
      checks = lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
        nixos-module-assertions =
          assert assertionsHold;
          pkgs.runCommandLocal "angelia-nixos-module-assertions" { } "touch $out";

        nixos-modules = import ./tests/modules.nix {
          inherit pkgs testTools;
          modules = [
            coordinator
            daemon
          ];
        };
      };
    };
}
