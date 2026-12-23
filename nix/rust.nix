# Builds the Cargo workspace in `crates/` through crane and checks it with clippy and nextest.
{ inputs, ... }:
{
  perSystem =
    { pkgs, ... }:
    let
      inherit (pkgs) lib;

      craneLib = inputs.crane.mkLib pkgs;

      cargoFileset = lib.fileset.unions [
        ../Cargo.toml
        ../Cargo.lock
        (craneLib.fileset.commonCargoSources ../crates)
        # `sqlx::migrate!` embeds these at compile time.
        (lib.fileset.fileFilter (file: file.hasExt "sql") ../crates/angelia-coordinator/migrations)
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
        }:
        craneLib.buildPackage (
          commonArgs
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

      programs = {
        angelia-daemon = mkProgram {
          crate = "angelia-daemon";
          bin = "angelia-daemon";
          license = lib.licenses.asl20;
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
      };
    in
    {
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

        rust-nextest = craneLib.cargoNextest (
          commonArgs
          // {
            inherit cargoArtifacts;
            cargoExtraArgs = "--locked";
            cargoNextestExtraArgs = "--workspace";
            # The OTLP exporter tests build a rustls client, which on Linux
            # loads the system roots and fails when the sandbox has none.
            SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
          }
        );
      };
    };
}
