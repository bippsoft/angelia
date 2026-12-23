# Runs the coordinator's storage tests against Postgres under ADR 0010 and
# ADR 0042. services-flake defines the server as process-compose processes,
# and process-compose-flake turns a configuration with a `test` process into
# a flake check that starts the server, waits for it, runs the test process
# and stops the server, all inside the build sandbox.
{ inputs, ... }:
{
  imports = [ inputs.process-compose-flake.flakeModule ];

  perSystem =
    { pkgs, coordinatorTests, ... }:
    let
      # A throwaway server that holds only test databases. Its data lives in
      # `./data/pg`, relative to the directory process-compose starts in.
      server = {
        imports = [ inputs.services-flake.processComposeModules.default ];

        services.postgres.pg = {
          enable = true;
          superuser = "postgres";
          createDatabase = false;
          # A Unix socket only, so the server opens no port that could collide
          # and the sandbox needs no network. The path stays short, since a
          # socket path is limited to about 100 bytes.
          listen_addresses = "";
          socketDir = "./data/sock";
          # ICU's root collation orders case and accents unlike byte order, so
          # the listing case fails on a schema that leaves out `COLLATE "C"`.
          initdbArgs = [
            "--encoding=UTF8"
            "--locale=C"
            "--locale-provider=icu"
            "--icu-locale=und"
          ];
          # The superuser connects without a password and every other role
          # has to send one, so a case can check that the coordinator sends
          # the password from `database.passwordFile`. services-flake trusts
          # every local role in its own `pg_hba.conf`, and `settings` replaces
          # that file in `postgresql.conf`.
          settings.hba_file = "${pkgs.writeText "pg_hba.conf" ''
            local all postgres trust
            local all all scram-sha-256
          ''}";
        };
      };

      # Points the tests at the server's socket and runs `text`.
      withServer =
        {
          name,
          runtimeInputs,
          text,
        }:
        pkgs.writeShellApplication {
          inherit name;
          runtimeInputs = [ pkgs.coreutils ] ++ runtimeInputs;
          text = ''
            ANGELIA_TEST_POSTGRES_URL="postgres://postgres@localhost/postgres?host=$(readlink -f data/sock)"
            export ANGELIA_TEST_POSTGRES_URL
            ${text}
          '';
        };

      # The Postgres cases are ignored in every other run, and only their
      # module path names them.
      filter = "--run-ignored only -E 'test(/^storage::postgres::/)'";
    in
    {
      # `checks.coordinator-postgres` runs the tests from the archive that
      # `nix/rust.nix` builds, since the check has no Cargo and no vendored
      # sources. `cargo-nextest` runs an archive without Cargo.
      process-compose.coordinator-postgres = {
        imports = [ server ];
        settings.processes.test = {
          command = withServer {
            name = "coordinator-postgres-test";
            runtimeInputs = [ pkgs.cargo-nextest ];
            text = ''
              cargo-nextest nextest run \
                --archive-file ${coordinatorTests.archive}/coordinator-tests.tar.zst \
                --workspace-remap ${coordinatorTests.workspace} \
                ${filter}
            '';
          };
          depends_on.pg.condition = "process_healthy";
        };
      };

      # `just crates::test-postgres` runs this from a state directory of its
      # own. The tests build from the working tree with the devShell's Cargo,
      # which the process inherits, and the run ends with their exit code.
      process-compose.coordinator-postgres-dev = {
        imports = [ server ];
        settings.processes.nextest = {
          command = withServer {
            name = "coordinator-postgres-nextest";
            runtimeInputs = [ ];
            text = ''
              cd "$ANGELIA_WORKSPACE"
              # The recipe passes its arguments as one string, split on spaces.
              # shellcheck disable=SC2086
              cargo nextest run -p angelia-coordinator ${filter} ''${ANGELIA_NEXTEST_ARGS:-}
            '';
          };
          depends_on.pg.condition = "process_healthy";
          availability.exit_on_end = true;
        };
      };
    };
}
