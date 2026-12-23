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
# the modules generate to read their keys. A second configuration sets the
# enrollment options of ADR 0045, and the checks read the command it runs. No
# check needs a login session.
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
      joinTokenFile = "${home}/.config/angelia/join-token";
      coordinatorUrl = "https://coordinator.example:8470";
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

      enableBoth = settings: daemon: {
        services.angelia-coordinator = {
          enable = true;
          inherit settings;
        };
        services.angelia-daemon = {
          enable = true;
          toolsPackage = testTools;
        }
        // daemon;
      };

      darwinHost =
        settings: daemon:
        (inputs.nix-darwin.lib.darwinSystem {
          inherit pkgs;
          modules = [
            darwinModules.angelia-coordinator
            darwinModules.angelia-daemon
            (enableBoth settings daemon)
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
        settings: daemon:
        inputs.home-manager.lib.homeManagerConfiguration {
          inherit pkgs;
          modules = [
            homeModules.angelia-coordinator
            homeModules.angelia-daemon
            (enableBoth settings daemon)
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

      # The daemon enrolls, with the join token where the user keeps it.
      enrolls = {
        inherit coordinatorUrl joinTokenFile;
        name = "laptop";
      };

      # Each fails one assertion of `daemon-options.nix`.
      badDaemons = [
        {
          inherit coordinatorUrl;
          joinTokenFile = storePath;
        }
        { inherit joinTokenFile; }
      ];

      failed = hostConfig: map (a: a.message) (lib.filter (a: !a.assertion) hostConfig.assertions);

      ours = lib.filter (lib.hasPrefix "services.angelia-coordinator.");
      oursDaemon = lib.filter (lib.hasPrefix "services.angelia-daemon.");

      # Every assertion holds for `valid`, and a secret in the store and a
      # literal secret each fail the assertion `coordinator-options.nix` gives them.
      darwinAssertionsHold =
        let
          ok = failed (darwinHost valid { }) ++ failed (darwinHost valid enrolls);
          bad = map (message: lib.head (lib.splitString " " message)) (
            ours (failed (darwinHost invalid { }))
          );
          badDaemon = map (
            daemon:
            map (message: lib.head (lib.splitString " " message)) (
              oursDaemon (failed (darwinHost valid daemon))
            )
          ) badDaemons;
          expected = map (option: "services.angelia-coordinator.settings.${option}") [
            "bootstrapTokenFile"
            "bootstrapToken"
          ];
        in
        lib.assertMsg (ok == [ ]) "nix-darwin: assertions failed: ${builtins.toJSON ok}"
        && lib.assertMsg (
          bad == expected
        ) "nix-darwin: expected assertions on ${builtins.toJSON expected}, got ${builtins.toJSON bad}"
        &&
          lib.assertMsg (badDaemon == map (_: [ "services.angelia-daemon.joinTokenFile" ]) badDaemons)
            "nix-darwin: expected one assertion on joinTokenFile for each bad daemon, got ${builtins.toJSON badDaemon}";

      # Home Manager throws on a failed assertion before its configuration can
      # be read, so this check requires the coordinator's assertions to be
      # present and holding for `valid` and evaluation to fail for `invalid`.
      # The NixOS and nix-darwin checks name each failed option.
      homeAssertionsHold =
        let
          messages = map (a: a.message) (homeHost valid enrolls).config.assertions;
          refused = daemon: !(builtins.tryEval (homeHost valid daemon).config.assertions).success;
        in
        lib.assertMsg (ours messages != [ ]) "Home Manager: the coordinator module adds no assertions"
        && lib.assertMsg (oursDaemon messages != [ ]) "Home Manager: the daemon module adds no assertions"
        && lib.assertMsg (
          !(builtins.tryEval (homeHost invalid { }).config.assertions).success
        ) "Home Manager: a secret in the store evaluates"
        && lib.assertMsg (lib.all refused badDaemons) "Home Manager: a bad joinTokenFile evaluates";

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

      # The enrolling launchd agent runs a script that runs the daemon against
      # the coordinator, reads the join token from its path, and stops on a
      # refusal.
      launchdEnrollChecks =
        { plist, launcher }:
        ''
          script=$(python3 -c 'import plistlib, sys; print(plistlib.load(open(sys.argv[1], "rb"))["ProgramArguments"][-1].split()[-1])' ${plist})
          cat "$script"
          for part in \
            ${launcher} \
            'run --coordinator ${coordinatorUrl} --state-dir' \
            "'${home}/Library/Application Support/angelia-daemon'" \
            '--name laptop' \
            '--join-token-file ${joinTokenFile}' \
            '"$status" -eq 2 ]'; do
            grep -qF -- "$part" "$script" || { echo "$script lacks $part"; exit 1; }
          done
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
          ${launchdEnrollChecks {
            plist = "${args.enrollDir}/${args.label "angelia-daemon"}.plist";
            inherit launcher;
          }}
          grep -qxF 'stateDir = "${home}/Library/Application Support/angelia-coordinator"' ${configFile}
          ${commonChecks { inherit configFile launcher bootstrap; }}
          touch $out
        '';

      darwinCheck =
        let
          host = darwinHost valid { };
          inherit (host.services.angelia-coordinator) configFile;
          launcher = host.launchd.user.agents.angelia-daemon.command;
          bootstrap = ownerBootstrap host.environment.systemPackages;
        in
        assert darwinAssertionsHold;
        pkgs.runCommand "angelia-darwin-modules" { nativeBuildInputs = [ pkgs.python3 ]; } (launchdCheck {
          dir = "${host.system.build.launchd}/user/Library/LaunchAgents";
          enrollDir = "${(darwinHost valid enrolls).system.build.launchd}/user/Library/LaunchAgents";
          label = name: "org.nixos.${name}";
          inherit configFile launcher bootstrap;
        });

      homeCheck =
        let
          host = homeHost valid { };
          enrolled = (homeHost valid enrolls).activationPackage;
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
              enrollDir = "${enrolled}/LaunchAgents";
              label = name: "org.nix-community.home.${name}";
              inherit configFile launcher bootstrap;
            }
          else
            ''
              units=${units}
              has() {
                local unit=$1
                shift
                for line in "$@"; do
                  grep -qxF "$line" "$units/$unit.service" || { echo "$unit.service lacks $line"; exit 1; }
                done
              }
              lacks() {
                if grep -q "^$2=" "$units/$1.service"; then echo "$1.service sets $2"; exit 1; fi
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
              lacks angelia-daemon LoadCredential

              # The enrolling unit loads the join token as a credential and
              # stops on a refusal.
              units=${enrolled}/home-files/.config/systemd/user
              cat $units/angelia-daemon.service
              has angelia-daemon \
                'ExecStart=${launcher} run --coordinator ${coordinatorUrl} --state-dir ${home}/.local/state/angelia-daemon --name laptop' \
                'LoadCredential=joinToken:${joinTokenFile}' \
                'RestartPreventExitStatus=2'
              units=${units}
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
