# Dependency license checks under ADR 0002. `rust-deny` runs the licenses,
# bans and sources checks of `cargo-deny` from `deny.toml`. `web-licenses`
# checks every pnpm workspace dependency, production and development, against
# the same allow list. The advisories check needs network access to the
# advisory database and does not run here.
{ inputs, lib, ... }:
{
  perSystem =
    { config, pkgs, ... }:
    let
      craneLib = inputs.crane.mkLib pkgs;

      deny = lib.importTOML ../deny.toml;

      rustSrc = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          ../Cargo.toml
          ../Cargo.lock
          ../deny.toml
          (craneLib.fileset.commonCargoSources ../crates)
        ];
      };

      # Packages whose license falls outside the allow list but may stay. The
      # fonts ship in the web bundle under ADR 0064, and none of the others does.
      jsExceptions = [
        # The default font pair of ADR 0059, whose font files and license
        # texts the web build serves from its own origin.
        {
          name = "@fontsource/geist-mono";
          allow = [ "OFL-1.1" ];
        }
        {
          name = "@fontsource/ibm-plex-sans";
          allow = [ "OFL-1.1" ];
        }
        # Vite uses Lightning CSS to transform CSS at build time. The `*`
        # covers its native binary for each platform.
        {
          name = "lightningcss";
          allow = [ "MPL-2.0" ];
        }
        {
          name = "lightningcss-*";
          allow = [ "MPL-2.0" ];
        }
        # Browser usage data read by browserslist, reached through
        # `eslint-plugin-react-hooks`.
        {
          name = "caniuse-lite";
          allow = [ "CC-BY-4.0" ];
        }
        # A dependency of `@tanstack/react-router` that only its server-side
        # rendering entry imports. The web client renders in the browser, so
        # the bundle never holds it, under ADR 0002 and ADR 0046.
        {
          name = "isbot";
          allow = [ "Unlicense" ];
        }
      ];

      jsPolicy = pkgs.writeText "js-license-policy.json" (
        builtins.toJSON {
          inherit (deny.licenses) allow;
          exceptions = jsExceptions;
        }
      );
    in
    {
      checks = {
        rust-deny = craneLib.cargoDeny {
          src = rustSrc;
          pname = "angelia";
          version = "0.0.0";
          strictDeps = true;
        };

        # Reuses the offline install of `packages.web` from `nix/web.nix`, so
        # the check reads the same `pnpmDeps` and needs no network.
        web-licenses = config.packages.web.overrideAttrs {
          pname = "angelia-web-licenses";

          buildPhase = ''
            runHook preBuild
            pnpm licenses list --json --recursive > licenses.json
            node ${./check-js-licenses.js} ${jsPolicy} licenses.json
            runHook postBuild
          '';

          installPhase = ''
            runHook preInstall
            touch $out
            runHook postInstall
          '';
        };
      };
    };
}
