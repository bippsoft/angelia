# The Playwright browser tests of ADR 0046. Browsers come from nixpkgs, so
# Playwright downloads nothing. `playwright.browsers` reaches the devShell
# through `PLAYWRIGHT_BROWSERS_PATH`, and the `web-e2e` check runs every test
# in the build sandbox against the coordinator binary and the web build. The
# spec of issue #50 also starts the daemon, which runs `git` and `direnv` and
# starts the fake agent as `claude`. The registration spec of issue #204 makes
# a jj repository that is not colocated, with the daemon's pinned `jj`.
{ flake-parts-lib, lib, ... }:
{
  options.perSystem = flake-parts-lib.mkPerSystemOption (
    { lib, ... }:
    {
      options.playwright.browsers = lib.mkOption {
        type = lib.types.package;
        readOnly = true;
        description = "The Playwright browsers from nixpkgs that the tests launch.";
      };
    }
  );

  config.perSystem =
    { config, pkgs, ... }:
    let
      # The driver in nixpkgs and `@playwright/test` must be one version, since
      # each Playwright release expects its own browser builds.
      pinned = (lib.importJSON ../apps/web/package.json).devDependencies."@playwright/test";
      driver =
        assert lib.assertMsg (pkgs.playwright-driver.version == pinned)
          "@playwright/test is ${pinned} in apps/web/package.json, and nixpkgs has playwright-driver ${pkgs.playwright-driver.version}. Pin the same version.";
        pkgs.playwright-driver;

      # Chromium aborts at its first page without a fontconfig file, and the
      # build sandbox has none.
      fonts = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };

      # Headless Chromium only, which is what the tests launch.
      browsers = driver.browsers.override {
        withChromium = false;
        withFirefox = false;
        withWebkit = false;
        withFfmpeg = false;
        withChromiumHeadlessShell = true;
        fontconfig_file = fonts;
      };
    in
    {
      playwright.browsers = browsers;

      checks = {
        web-e2e = config.packages.web.overrideAttrs (old: {
          pname = "angelia-web-e2e";

          nativeBuildInputs = old.nativeBuildInputs ++ [
            pkgs.gitMinimal
            pkgs.direnv
            config.packages.daemon-tools.tools.jj
          ];

          env = {
            PLAYWRIGHT_BROWSERS_PATH = "${browsers}";
            PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "true";
            FONTCONFIG_FILE = "${fonts}";
            ANGELIA_E2E_COORDINATOR = lib.getExe config.packages.angelia-coordinator-unwrapped;
            ANGELIA_E2E_WEB_DIR = "${config.packages.web}";
            ANGELIA_E2E_DAEMON = lib.getExe config.packages.angelia-daemon;
            ANGELIA_E2E_FAKE_AGENT = lib.getExe config.packages.angelia-fake-agent;
            CI = "1";
          }
          # The Linux sandbox mounts a tmpfs at `/dev/shm`, so each test's
          # SQLite commits skip the disk the other checks write to. The macOS
          # job builds without a sandbox and keeps the temporary directory.
          // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            ANGELIA_E2E_STATE_ROOT = "/dev/shm";
          };

          buildPhase = ''
            runHook preBuild
            export HOME=$TMPDIR
            pnpm run e2e
            runHook postBuild
          '';

          installPhase = ''
            runHook preInstall
            touch $out
            runHook postInstall
          '';
        });
      };
    };
}
