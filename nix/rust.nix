# Builds the Cargo workspace in `crates/` through crane and checks it with clippy and nextest.
{ inputs, ... }:
{
  perSystem =
    { config, pkgs, ... }:
    let
      inherit (pkgs) lib;

      craneLib = inputs.crane.mkLib pkgs;

      cargoFileset = lib.fileset.unions [
        ../Cargo.toml
        ../Cargo.lock
        (craneLib.fileset.commonCargoSources ../crates)
        # `sqlx::migrate!` embeds these at compile time.
        (lib.fileset.fileFilter (file: file.hasExt "sql") ../crates/angelia-coordinator/migrations)
        # The fake agent installs its fixture transcripts, and its tests read them.
        ../crates/angelia-fake-agent/transcripts
        ../crates/angelia-fake-agent/tests/transcripts
        # The daemon's tests replay the session of the NixOS VM test.
        ../nix/tests/claude-session.toml
      ];

      src = lib.fileset.toSource {
        root = ../.;
        fileset = cargoFileset;
      };

      # The committed output of `xtask codegen` under ADR 0037. Only the drift
      # check reads it, so a change to it rebuilds nothing else.
      codegenSrc = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          cargoFileset
          ../packages/protocol/schema
          ../packages/protocol/src/generated
        ];
      };

      # The committed Codex App Server schema and the Rust generated from it
      # under ADR 0044. `generated.rs` is already a Cargo source.
      codexCodegenSrc = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          cargoFileset
          ../crates/angelia-codex-protocol/schema
        ];
      };

      # The threads the browser tests serve under ADR 0077, which a daemon test
      # compares with what the Claude adapter records. Only the nextest check
      # reads them, so a change to them rebuilds no program.
      testSrc = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          cargoFileset
          ../apps/web/e2e/threads
        ];
      };

      commonArgs = {
        inherit src;
        pname = "angelia";
        version = "0.0.0";
        strictDeps = true;
      };

      # Dependencies of the whole workspace, built once and shared by every derivation below.
      cargoArtifacts = craneLib.buildDepsOnly commonArgs;

      # ADR 0002 licenses the coordinator under AGPL-3.0 and everything else under Apache-2.0.
      mkProgram =
        {
          crate,
          bin,
          license,
          extraArgs ? { },
        }:
        craneLib.buildPackage (
          commonArgs
          // extraArgs
          // {
            inherit cargoArtifacts;
            pname = bin;
            cargoExtraArgs = "--locked -p ${crate}";
            # Tests run once for the whole workspace in the nextest check.
            doCheck = false;
            meta = {
              inherit license;
              mainProgram = bin;
            };
          }
        );

      # The coordinator's tests, built once for the Postgres check in
      # `nix/postgres.nix`, which runs them beside a server under ADR 0042.
      coordinatorTestArchive = craneLib.mkCargoDerivation (
        commonArgs
        // {
          inherit cargoArtifacts;
          pname = "angelia-coordinator-tests";
          nativeBuildInputs = [ pkgs.cargo-nextest ];
          buildPhaseCargoCommand = "cargo nextest archive --locked --cargo-profile release -p angelia-coordinator --archive-file coordinator-tests.tar.zst";
          installPhaseCommand = "install -D -m 0444 coordinator-tests.tar.zst $out/coordinator-tests.tar.zst";
          doInstallCargoArtifacts = false;
        }
      );

      programs = {
        # The generated fallback flake of ADR 0066 takes the nixpkgs this
        # flake pins as its input, so the wrapper names that store path and
        # the daemon's closure holds it. `--set-default` lets an operator
        # point the daemon at another nixpkgs.
        angelia-daemon = mkProgram {
          crate = "angelia-daemon";
          bin = "angelia-daemon";
          license = lib.licenses.asl20;
          extraArgs = {
            nativeBuildInputs = [ pkgs.makeBinaryWrapper ];
            postInstall = ''
              wrapProgram $out/bin/angelia-daemon \
                --set-default ANGELIA_NIXPKGS ${inputs.nixpkgs}
            '';
          };
        };
        # `nix/packages.nix` wraps this build with the web client as `angelia-coordinator`.
        angelia-coordinator-unwrapped = mkProgram {
          crate = "angelia-coordinator";
          bin = "angelia-coordinator";
          license = lib.licenses.agpl3Only;
        };
        angelia = mkProgram {
          crate = "angelia-cli";
          bin = "angelia";
          license = lib.licenses.asl20;
        };
        # The stand-in for `claude` and `codex` under ADR 0028. The fixture
        # transcripts ship beside it, so VM and browser tests can name one by
        # path through `ANGELIA_FAKE_AGENT_TRANSCRIPT`.
        angelia-fake-agent = mkProgram {
          crate = "angelia-fake-agent";
          bin = "angelia-fake-agent";
          license = lib.licenses.asl20;
          extraArgs.postInstall = ''
            mkdir -p $out/share/angelia-fake-agent
            cp -r crates/angelia-fake-agent/transcripts $out/share/angelia-fake-agent/
          '';
        };
      };
    in
    {
      _module.args.coordinatorTests = {
        archive = coordinatorTestArchive;
        workspace = src;
      };

      packages = programs;

      checks = programs // {
        rust-clippy = craneLib.cargoClippy (
          commonArgs
          // {
            inherit cargoArtifacts;
            cargoClippyExtraArgs = "--workspace --all-targets -- --deny warnings";
          }
        );

        # Fails when the committed JSON Schema or TypeScript differs from a
        # fresh generation, and the message tells the reader to run
        # `just codegen`.
        protocol-codegen = craneLib.mkCargoDerivation (
          commonArgs
          // {
            inherit cargoArtifacts;
            src = codegenSrc;
            pname = "angelia-protocol-codegen";
            buildPhaseCargoCommand = "cargo run --locked --release -p xtask -- codegen --check";
          }
        );

        # Fails when the committed Codex App Server schema differs from what
        # the pinned `codex` writes, or the Rust differs from a fresh
        # rendering of it, and the message tells the reader to run
        # `just codegen`.
        codex-protocol-codegen = craneLib.mkCargoDerivation (
          commonArgs
          // {
            inherit cargoArtifacts;
            src = codexCodegenSrc;
            pname = "angelia-codex-protocol-codegen";
            buildPhaseCargoCommand = "cargo run --locked --release -p xtask -- codex-codegen --schema ${config.packages.codex-app-server-schema} --check";
          }
        );

        rust-nextest = craneLib.cargoNextest (
          commonArgs
          // {
            inherit cargoArtifacts;
            src = testSrc;
            cargoExtraArgs = "--locked";
            cargoNextestExtraArgs = "--workspace";
            # The OTLP exporter tests build a rustls client, which on Linux
            # loads the system roots and fails when the sandbox has none.
            SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
            # The daemon's repository, environment and landing tests run the
            # `jj`, `git`, `direnv` and `gpg` it ships.
            nativeBuildInputs = with config.packages.daemon-tools.tools; [
              jj
              git
              direnv
              gpg
            ];
          }
        );

        # The fake agent's own tests, which drive the binary through every
        # fixture. Later VM and Playwright checks can depend on this one alone.
        fake-agent-nextest = craneLib.cargoNextest (
          commonArgs
          // {
            inherit cargoArtifacts;
            pname = "angelia-fake-agent";
            cargoExtraArgs = "--locked";
            cargoNextestExtraArgs = "-p angelia-fake-agent";
          }
        );
      };
    };
}
