# The flake outputs a user installs or runs, per ADR 0027 and ADR 0031. The
# coordinator package bundles the web build from `nix/web.nix`, and on Linux
# `coordinator-image` puts that package in an OCI image.
{ lib, ... }:
{
  perSystem =
    { config, pkgs, ... }:
    let
      inherit (config.packages)
        angelia-daemon
        angelia
        angelia-fake-agent
        web
        ;
      unwrapped = config.packages.angelia-coordinator-unwrapped;

      webDir = "share/angelia/web";

      # A binary wrapper keeps a shell out of the image. `--set-default` lets
      # an operator point `ANGELIA_WEB_DIR` at another build.
      coordinator =
        pkgs.runCommand "angelia-coordinator-${unwrapped.version}"
          {
            nativeBuildInputs = [ pkgs.makeBinaryWrapper ];
            passthru = { inherit unwrapped; };
            inherit (unwrapped) meta;
          }
          ''
            mkdir -p $out/share/angelia
            cp -r ${web} $out/${webDir}
            makeBinaryWrapper ${lib.getExe unwrapped} $out/bin/angelia-coordinator \
              --set-default ANGELIA_WEB_DIR $out/${webDir}
          '';

      uid = 10001;
      stateDir = "/var/lib/angelia-coordinator";

      # rustls reads this bundle for OTLP export under ADR 0034.
      caBundle = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";

      # The client server of ADR 0043 defaults to loopback, which a container
      # cannot reach from outside, so the image listens on every IPv4 address.
      port = 8470;
      listenAddress = "0.0.0.0:${toString port}";

      image = pkgs.dockerTools.buildLayeredImage {
        name = "angelia-coordinator";

        contents = [
          (pkgs.fakeNss.override {
            extraPasswdLines = [ "angelia:x:${toString uid}:${toString uid}:angelia:${stateDir}:/bin/false" ];
            extraGroupLines = [ "angelia:x:${toString uid}:" ];
          })
          pkgs.cacert
        ];

        # The volume is created owned by the service user, so a fresh named
        # volume inherits that owner.
        fakeRootCommands = ''
          mkdir -p .${stateDir} ./tmp
          chown ${toString uid}:${toString uid} .${stateDir}
          chmod 0700 .${stateDir}
          chmod 1777 ./tmp
        '';

        config = {
          User = "${toString uid}:${toString uid}";
          Entrypoint = [ (lib.getExe coordinator) ];
          Env = [
            "STATE_DIRECTORY=${stateDir}"
            "SSL_CERT_FILE=${caBundle}"
            "ANGELIA_COORDINATOR_LISTEN_ADDRESS=${listenAddress}"
          ];
          ExposedPorts."${toString port}/tcp" = { };
          WorkingDir = stateDir;
          Volumes.${stateDir} = { };
          Labels = {
            "org.opencontainers.image.title" = "angelia-coordinator";
            "org.opencontainers.image.source" = "https://github.com/bippsoft/angelia";
            "org.opencontainers.image.licenses" = "AGPL-3.0-only";
          };
        };
      };

      # Reads the image configuration, the ownership of the state directory
      # and the CA bundle out of the tarball that `docker load` takes.
      imageCheck =
        pkgs.runCommand "angelia-coordinator-image-check" { nativeBuildInputs = [ pkgs.jq ]; }
          ''
            tar -xzf ${image}
            config=$(jq -r '.[0].Config' manifest.json)
            layer=$(jq -r '.[0].Layers[-1]' manifest.json)
            jq -e '.config.User == "${toString uid}:${toString uid}"' "$config"
            jq -e '.config.Volumes | keys == ["${stateDir}"]' "$config"
            jq -e '.config.Env == ["STATE_DIRECTORY=${stateDir}", "SSL_CERT_FILE=${caBundle}", "ANGELIA_COORDINATOR_LISTEN_ADDRESS=${listenAddress}"]' "$config"
            jq -e '.config.ExposedPorts | keys == ["${toString port}/tcp"]' "$config"
            tar -tvf "$layer" --numeric-owner | grep -E '^drwx------ ${toString uid}/${toString uid} .* (\./)?${lib.removePrefix "/" stateDir}/?$'
            jq -r '.[0].Layers[]' manifest.json | while read -r l; do tar -tvf "$l"; done \
              | grep -E '^-r.* (\./|/)?${lib.removePrefix "/" caBundle}$'
            touch $out
          '';
    in
    {
      packages = {
        angelia-coordinator = coordinator;
        daemon = angelia-daemon;
        inherit coordinator;
        cli = angelia;
        # Holds no vendor binary, so it stays inside the Cachix push filter.
        fake-agent = angelia-fake-agent;
        default = angelia;
      }
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
        coordinator-image = image;
      };

      apps = {
        daemon = {
          program = angelia-daemon;
          meta.description = "Run angelia-daemon, which hosts agent sessions on a development host";
        };
        coordinator = {
          program = coordinator;
          meta.description = "Run angelia-coordinator, which joins daemons into one system";
        };
        cli = {
          program = angelia;
          meta.description = "Run angelia, the command-line client";
        };
      };

      checks = {
        # Every file of the web build is in the coordinator package, and the
        # wrapper points `ANGELIA_WEB_DIR` at that copy.
        coordinator-web = pkgs.runCommand "angelia-coordinator-web-check" { } ''
          test -f ${coordinator}/${webDir}/index.html
          diff -r ${web} ${coordinator}/${webDir}
          grep -qF ${coordinator}/${webDir} ${coordinator}/bin/angelia-coordinator
          touch $out
        '';

        # The package ships every fixture transcript beside the binary.
        fake-agent-transcripts = pkgs.runCommand "angelia-fake-agent-transcripts-check" { } ''
          diff -r ${../crates/angelia-fake-agent/transcripts} ${angelia-fake-agent}/share/angelia-fake-agent/transcripts
          touch $out
        '';
      }
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
        coordinator-image = imageCheck;
      };
    };
}
