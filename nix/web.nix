# The pnpm workspace under `apps/` and `packages/`, built from the committed
# `pnpm-lock.yaml` with a pinned dependency hash. The web build, typecheck,
# lint and unit tests are flake checks, per ADR 0004.
{ lib, ... }:
{
  perSystem =
    { config, pkgs, ... }:
    let
      # The devShell provides `pkgs.pnpm` and `pkgs.nodejs_24`. pnpm is pinned
      # to a major version here because the store format changes between
      # majors, and the assertion keeps the devShell on the same major.
      pnpm =
        assert lib.assertMsg (
          lib.versions.major pkgs.pnpm.version == lib.versions.major pkgs.pnpm_12.version
        ) "pkgs.pnpm in the devShell must match the pnpm major in nix/web.nix";
        pkgs.pnpm_12;
      nodejs = pkgs.nodejs_24;

      root = ../.;
      src = lib.fileset.toSource {
        inherit root;
        fileset = lib.fileset.unions [
          (root + "/package.json")
          (root + "/pnpm-lock.yaml")
          (root + "/pnpm-workspace.yaml")
          (root + "/tsconfig.base.json")
          (root + "/eslint.config.js")
          (root + "/apps")
          (root + "/packages")
        ];
      };

      version = (lib.importJSON (root + "/apps/web/package.json")).version;

      pnpmDeps = pkgs.fetchPnpmDeps {
        pname = "angelia-pnpm-workspace";
        inherit version src pnpm;
        fetcherVersion = 5;
        hash = "sha256-bsANCWN9GrirIJMqOuqfcG7EhCX8S8oqp4I/icK1CTU=";
      };

      # Every derivation installs the same workspace offline from `pnpmDeps`
      # and runs one root script.
      mkWorkspaceDerivation =
        {
          pname,
          script,
          installPhase ? "touch $out",
        }:
        pkgs.stdenvNoCC.mkDerivation {
          inherit
            pname
            version
            src
            pnpmDeps
            ;

          nativeBuildInputs = [
            nodejs
            pnpm
            pkgs.pnpmConfigHook
          ];

          buildPhase = ''
            runHook preBuild
            pnpm run ${script}
            runHook postBuild
          '';

          installPhase = ''
            runHook preInstall
            ${installPhase}
            runHook postInstall
          '';
        };
    in
    {
      packages.web = mkWorkspaceDerivation {
        pname = "angelia-web";
        script = "build";
        installPhase = "cp -r apps/web/dist $out";
      };

      checks = {
        web = config.packages.web;

        web-typecheck = mkWorkspaceDerivation {
          pname = "angelia-web-typecheck";
          script = "typecheck";
        };

        web-lint = mkWorkspaceDerivation {
          pname = "angelia-web-lint";
          script = "lint";
        };

        # The unit tests of `@angelia/client`, on Node's own test runner.
        web-test = mkWorkspaceDerivation {
          pname = "angelia-web-test";
          script = "test";
        };
      };
    };
}
