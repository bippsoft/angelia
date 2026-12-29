# The pnpm workspace under `apps/` and `packages/`, built from the committed
# `pnpm-lock.yaml` with a pinned dependency hash. The web build, typecheck,
# lint and unit tests are flake checks, per ADR 0004. `packages.web.withThemes`
# adds token themes to the build under ADR 0048.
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
        hash = "sha256-2A6GZdKZVL80GGbAW/+8ABD3a4KiKqnh1A9mPtsGB8k=";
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

      web = mkWorkspaceDerivation {
        pname = "angelia-web";
        script = "build";
        installPhase = "cp -r apps/web/dist $out";
      };

      # The theme parser of `@angelia/ui`, which Node runs from its TypeScript
      # source with no install, since it imports nothing outside the package.
      themeChecker = lib.fileset.toSource {
        root = root + "/packages/ui";
        fileset = lib.fileset.unions [
          (root + "/packages/ui/package.json")
          (root + "/packages/ui/themes")
          (root + "/packages/ui/src/builtin-themes.ts")
          (root + "/packages/ui/src/check-themes.ts")
          (root + "/packages/ui/src/theme.ts")
        ];
      };

      # The web build with `themes.json` added, which the client reads at
      # start. Each theme is an attribute set in the JSON token format or a
      # path to a JSON file, and the build fails on a theme the client would
      # refuse. Point `settings.webDir` of the coordinator module at the result.
      withThemes =
        themes:
        let
          load = theme: if builtins.isAttrs theme then theme else lib.importJSON theme;
          file = pkgs.writeText "themes.json" (builtins.toJSON (map load themes));
        in
        pkgs.runCommand "angelia-web-themed-${version}" { nativeBuildInputs = [ nodejs ]; } ''
          node ${themeChecker}/src/check-themes.ts ${file}
          cp -r ${web} $out
          chmod u+w $out
          cp ${file} $out/themes.json
        '';
    in
    {
      packages.web = web.overrideAttrs (old: {
        passthru = (old.passthru or { }) // {
          inherit withThemes;
        };
      });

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

        # The unit tests of `@angelia/client` and `@angelia/ui`, on Node's own
        # test runner.
        web-test = mkWorkspaceDerivation {
          pname = "angelia-web-test";
          script = "test";
        };

        # A theme supplied from Nix reaches the build as `themes.json`, and
        # the build carries the license notices of the built-in palettes.
        web-themes =
          let
            themed = withThemes [
              (
                (lib.importJSON (root + "/packages/ui/themes/angelia-dark.json"))
                // {
                  id = "nix-check";
                  name = "Nix check";
                }
              )
            ];
          in
          pkgs.runCommand "angelia-web-themes-check" { nativeBuildInputs = [ pkgs.jq ]; } ''
            test -f ${themed}/index.html
            test "$(jq -r '.[0].id' ${themed}/themes.json)" = nix-check
            # The notices of the palettes the built-in themes take colors from.
            for notice in catppuccin gruvbox nord oxocarbon primer tokyonight; do
              test -s ${themed}/licenses/palettes/$notice.txt
            done
            touch $out
          '';
      };
    };
}
