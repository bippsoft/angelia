# The nix-darwin and Home Manager modules of ADR 0027 and ADR 0041, which run
# the coordinator and the daemon as the user's own launchd agents or systemd
# user units, and their checks.
#
# `darwinModules` and `homeModules` each hold `angelia-coordinator` and
# `angelia-daemon`, and take their default packages from this flake for the
# host's system. `checks.darwin-modules` on macOS and
# `checks.home-manager-modules` on every system evaluate a configuration with
# both programs enabled, require every assertion to hold, require a secret in
# the store to fail its assertion, and build the property lists or user units
# the modules generate to read their keys. No check needs a login session.
{
  inputs,
  lib,
  moduleWithSystem,
  ...
}:
let
  coordinator =
    file:
    moduleWithSystem (
      { config }:
      {
        imports = [ file ];
        services.angelia-coordinator.package = lib.mkDefault config.packages.angelia-coordinator;
      }
    );

  daemon =
    file:
    moduleWithSystem (
      { config }:
      {
        imports = [ file ];
        services.angelia-daemon = {
          package = lib.mkDefault config.packages.angelia-daemon;
          toolsPackage = lib.mkDefault config.packages.daemon-tools;
        };
      }
    );

  darwinModules = {
    angelia-coordinator = coordinator ./modules/darwin-coordinator.nix;
    angelia-daemon = daemon ./modules/darwin-daemon.nix;
  };

  homeModules = {
    angelia-coordinator = coordinator ./modules/home-coordinator.nix;
    angelia-daemon = daemon ./modules/home-daemon.nix;
  };
in
{
  flake = { inherit darwinModules homeModules; };

  perSystem =
    { config, pkgs, ... }:
    let
      inherit (pkgs.stdenv.hostPlatform) isDarwin;

      userName = "angelia";
      home = if isDarwin then "/Users/${userName}" else "/home/${userName}";
      tokenFile = "${home}/.config/angelia/bootstrap-token";
      storePath = "${builtins.storeDir}/00000000000000000000000000000000-secret/secret";

      # `jj` and `git` from `daemon-tools`, without the unfree `claude`, as in
      # `nix/nixos.nix`.
      testTools = pkgs.buildEnv {
        name = "angelia-test-tools";
        paths = with config.packages.daemon-tools.tools; [
          jj
          git
        ];
        pathsToLink = [ "/bin" ];
      };

      enableBoth = settings: {
        services.angelia-coordinator = {
          enable = true;
          inherit settings;
        };
        services.angelia-daemon = {
          enable = true;
          toolsPackage = testTools;
        };
      };

      darwinHost =
        settings:
        (inputs.nix-darwin.lib.darwinSystem {
          inherit pkgs;
          modules = [
            darwinModules.angelia-coordinator
            darwinModules.angelia-daemon
            (enableBoth settings)
            (
              { config, ... }:
              {
                system.stateVersion = config.system.maxStateVersion;
                system.primaryUser = userName;
              }
            )
          ];
        }).config;

      homeHost =
        settings:
        inputs.home-manager.lib.homeManagerConfiguration {
          inherit pkgs;
          modules = [
            homeModules.angelia-coordinator
            homeModules.angelia-daemon
            (enableBoth settings)
            {
              home = {
                username = userName;
                homeDirectory = home;
                stateVersion = "26.11";
              };
              manual.manpages.enable = false;
              news.display = "silent";
            }
          ];
        };

      valid = {
        bootstrapTokenFile = tokenFile;
        log.format = "json";
      };

      invalid = {
        bootstrapTokenFile = storePath;
        bootstrapToken = "token";
      };

      failed = hostConfig: map (a: a.message) (lib.filter (a: !a.assertion) hostConfig.assertions);

      ours = lib.filter (lib.hasPrefix "services.angelia-coordinator.");

      # Every assertion holds for `valid`, and a secret in the store and a
      # literal secret each fail the assertion `coordinator-options.nix` gives them.
      darwinAssertionsHold =
        let
          ok = failed (darwinHost valid);
          bad = map (message: lib.head (lib.splitString " " message)) (ours (failed (darwinHost invalid)));
          expected = map (option: "services.angelia-coordinator.settings.${option}") [
            "bootstrapTokenFile"
            "bootstrapToken"
          ];
        in
        lib.assertMsg (ok == [ ]) "nix-darwin: assertions failed: ${builtins.toJSON ok}"
        && lib.assertMsg (
          bad == expected
        ) "nix-darwin: expected assertions on ${builtins.toJSON expected}, got ${builtins.toJSON bad}";

      # Home Manager throws on a failed assertion before its configuration can
      # be read, so this check requires the coordinator's assertions to be
      # present and holding for `valid` and evaluation to fail for `invalid`.
      # The NixOS and nix-darwin checks name each failed option.
      homeAssertionsHold =
        let
          present = ours (map (a: a.message) (homeHost valid).config.assertions);
        in
        lib.assertMsg (present != [ ]) "Home Manager: the coordinator module adds no assertions"
        && lib.assertMsg (
          !(builtins.tryEval (homeHost invalid).config.assertions).success
        ) "Home Manager: a secret in the store evaluates";

      coordinatorExe = lib.getExe config.packages.angelia-coordinator;
      logFile = name: "${home}/Library/Logs/${name}.log";

      # What both kinds of launchd agent must hold, given the module's
      # coordinator configuration, its daemon launcher and its plist directory.
      launchdExpectations =
        {
          dir,
          label,
          configFile,
          launcher,
          ...
        }:
        pkgs.writeText "angelia-launchd-expectations.json" (
          builtins.toJSON [
            {
              plist = "${dir}/${label "angelia-coordinator"}.plist";
              equal = {
                Label = label "angelia-coordinator";
                RunAtLoad = true;
                KeepAlive.SuccessfulExit = false;
                ThrottleInterval = 5;
                Umask = 63;
                StandardOutPath = logFile "angelia-coordinator";
                StandardErrorPath = logFile "angelia-coordinator";
              };
              absent = [ "EnvironmentVariables" ];
              command = [
                "/bin/wait4path /nix/store"
                "${coordinatorExe} --config ${configFile}"
              ];
            }
            {
              plist = "${dir}/${label "angelia-daemon"}.plist";
              equal = {
                Label = label "angelia-daemon";
                RunAtLoad = true;
                KeepAlive.SuccessfulExit = false;
                WorkingDirectory = home;
                StandardErrorPath = logFile "angelia-daemon";
              };
              absent = [ "Umask" ];
              command = [ launcher ];
            }
          ]
        );

      # The installed `angelia-coordinator-owner-bootstrap` among a package list.
      ownerBootstrap = lib.findFirst (
        package: package.name or "" == "angelia-coordinator-owner-bootstrap"
      ) (throw "angelia-coordinator-owner-bootstrap is not installed");

      # The rendered file keeps the path, the launcher puts the tools on PATH,
      # and the owner bootstrap wrapper passes the module's configuration.
      commonChecks =
        {
          configFile,
          launcher,
          bootstrap,
        }:
        ''
          grep -qxF 'bootstrapTokenFile = "${tokenFile}"' ${configFile}
          grep -qxF 'format = "json"' ${configFile}
          grep -qF ${testTools}/bin ${launcher}
          grep -qF -- '${coordinatorExe} --config ${configFile} owner bootstrap "$@"' ${lib.getExe bootstrap}
        '';

      launchdCheck =
        args@{
          configFile,
          launcher,
          bootstrap,
          ...
        }:
        ''
          python3 ${./tests/launchd-plist.py} ${launchdExpectations args}
          grep -qxF 'stateDir = "${home}/Library/Application Support/angelia-coordinator"' ${configFile}
          ${commonChecks { inherit configFile launcher bootstrap; }}
          touch $out
        '';

      darwinCheck =
        let
          host = darwinHost valid;
          inherit (host.services.angelia-coordinator) configFile;
          launcher = host.launchd.user.agents.angelia-daemon.command;
          bootstrap = ownerBootstrap host.environment.systemPackages;
        in
        assert darwinAssertionsHold;
        pkgs.runCommand "angelia-darwin-modules" { nativeBuildInputs = [ pkgs.python3 ]; } (launchdCheck {
          dir = "${host.system.build.launchd}/user/Library/LaunchAgents";
          label = name: "org.nixos.${name}";
          inherit configFile launcher bootstrap;
        });

      homeCheck =
        let
          host = homeHost valid;
          inherit (host.config.services.angelia-coordinator) configFile;
          generation = host.activationPackage;
          units = "${generation}/home-files/.config/systemd/user";
          launcher =
            if isDarwin then
              lib.head host.config.launchd.agents.angelia-daemon.config.ProgramArguments
            else
              lib.head (lib.toList host.config.systemd.user.services.angelia-daemon.Service.ExecStart);
          bootstrap = ownerBootstrap host.config.home.packages;
        in
        assert homeAssertionsHold;
        pkgs.runCommand "angelia-home-manager-modules" { nativeBuildInputs = [ pkgs.python3 ]; } (
          if isDarwin then
            launchdCheck {
              dir = "${generation}/LaunchAgents";
              label = name: "org.nix-community.home.${name}";
              inherit configFile launcher bootstrap;
            }
          else
            ''
              has() {
                local unit=$1
                shift
                for line in "$@"; do
                  grep -qxF "$line" ${units}/$unit.service || { echo "$unit.service lacks $line"; exit 1; }
                done
              }
              lacks() {
                if grep -q "^$2=" ${units}/$1.service; then echo "$1.service sets $2"; exit 1; fi
              }
              cat ${units}/angelia-coordinator.service ${units}/angelia-daemon.service
              has angelia-coordinator \
                'Type=exec' \
                'ExecStart=${coordinatorExe} --config ${configFile}' \
                'Restart=on-failure' \
                'RestartSec=5s' \
                'LoadCredential=bootstrapToken:${tokenFile}' \
                'UMask=0077' \
                'WantedBy=default.target'
              has angelia-daemon \
                'Type=exec' \
                'ExecStart=${launcher}' \
                'Restart=on-failure' \
                'WantedBy=default.target'
              lacks angelia-daemon UMask
              test -L ${units}/default.target.wants/angelia-coordinator.service
              test -L ${units}/default.target.wants/angelia-daemon.service
              grep -qxF 'stateDir = "${home}/.local/state/angelia-coordinator"' ${configFile}
              ${commonChecks { inherit configFile launcher bootstrap; }}
              touch $out
            ''
        );
    in
    {
      checks = {
        home-manager-modules = homeCheck;
      }
      // lib.optionalAttrs isDarwin {
        darwin-modules = darwinCheck;
      };
    };
}
