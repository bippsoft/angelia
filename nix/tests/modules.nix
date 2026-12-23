# NixOS VM test of `services.angelia-coordinator` and `services.angelia-daemon`.
#
# Both programs exit 0 today once they have started, so the test waits for
# each unit to exit and checks its result rather than waiting for it to be
# active. The issue that adds the coordinator listener changes the coordinator
# subtest to `wait_for_unit` and `wait_for_open_port`.
#
# The coordinator's first start arms the bootstrap token from its credential,
# and `angelia-coordinator-owner-bootstrap` then sets the owner password with
# it once, under ADR 0039.
#
# `testTools` stands in for `daemon-tools`, so the test closure holds no
# unfree `claude` binary and needs no Cachix filter, per ADR 0036.
{
  pkgs,
  modules,
  testTools,
}:
let
  tokenFile = "/run/angelia-test/bootstrap-token";
  # At least the 32 bytes the coordinator requires of a configured token.
  token = "angelia-test-bootstrap-token-0123456789";
  password = "correct horse battery staple";
in
pkgs.testers.runNixOSTest {
  name = "angelia-modules";

  nodes.machine = {
    imports = modules;

    # A host places the token at run time with sops-nix or agenix. The test
    # writes it from tmpfiles, outside every path the module renders.
    systemd.tmpfiles.settings.angelia-test = {
      "/run/angelia-test".d.mode = "0700";
      ${tokenFile}.f = {
        mode = "0400";
        argument = token;
      };
    };

    services.angelia-coordinator = {
      enable = true;
      settings = {
        bootstrapTokenFile = tokenFile;
        log.format = "json";
      };
    };

    services.angelia-daemon = {
      enable = true;
      toolsPackage = testTools;
    };
  };

  testScript =
    { nodes, ... }:
    let
      inherit (nodes.machine.services.angelia-coordinator) configFile;
    in
    ''
      import json


      def show(unit, prop):
          return machine.succeed(f"systemctl show --value -p {prop} {unit}").strip()


      def events(text):
          """The JSON log events in `text`, each as its `fields`."""
          found = []
          for line in text.splitlines():
              try:
                  found.append(json.loads(line).get("fields", {}))
              except ValueError:
                  continue
          return found


      def wait_for_exit(unit):
          machine.wait_until_succeeds(
              f"test \"$(systemctl show --value -p ExecMainExitTimestampMonotonic {unit})\" != 0"
          )
          assert show(unit, "Result") == "success", show(unit, "Result")
          assert show(unit, "ExecMainStatus") == "0", show(unit, "ExecMainStatus")
          assert show(unit, "NRestarts") == "0", show(unit, "NRestarts")


      machine.wait_for_unit("multi-user.target")

      with subtest("coordinator reads the token from its credential and logs it redacted"):
          wait_for_exit("angelia-coordinator.service")

          journal = machine.succeed("journalctl -b -o cat -u angelia-coordinator.service")
          effective = {
              fields["option"]: fields["value"]
              for fields in events(journal)
              if fields.get("message") == "effective configuration"
          }
          print(json.dumps(effective, indent=2))

          credential = "/run/credentials/angelia-coordinator.service/bootstrapToken"
          assert effective.get("bootstrapToken") == f"[redacted] from credential {credential}", effective
          assert effective.get("stateDir") == "/var/lib/angelia-coordinator", effective
          assert effective.get("log.format") == "json", effective
          assert "${token}" not in journal

          # The configured token is armed from the credential, and no token is generated.
          armed = [
              fields
              for fields in events(journal)
              if fields.get("message", "").startswith("no owner account exists")
          ]
          assert len(armed) == 1, armed
          assert armed[0].get("origin") == f"credential {credential}", armed
          assert "bootstrap_token" not in armed[0], armed
          assert "agb_" not in journal

          machine.succeed("grep -qxF 'bootstrapTokenFile = \"${tokenFile}\"' ${configFile}")
          machine.fail("grep -qF '${token}' ${configFile}")
          assert show("angelia-coordinator.service", "DynamicUser") == "yes"

      with subtest("the owner password is set with the token once"):
          command = "printf '%s\\n' '${password}' | angelia-coordinator-owner-bootstrap --password-file - 2>&1"

          first = machine.succeed(command)
          print(first)
          assert "Created the owner account `owner`" in first, first
          used = [fields for fields in events(first) if fields.get("message") == "using the configured bootstrap token"]
          assert len(used) == 1, first
          assert used[0]["origin"].startswith("credential /run/credentials/run-"), used
          assert used[0]["origin"].endswith("/bootstrapToken"), used

          status, second = machine.execute(command)
          print(second)
          assert status != 0, second
          assert "the owner account already exists" in second, second

          for output in [first, second]:
              assert "${token}" not in output
              assert "${password}" not in output

          # The transient unit ran as the service's dynamic user, so the
          # service can still open every file it left.
          machine.succeed("test -z \"$(find /var/lib/private/angelia-coordinator -user root)\"")

      with subtest("a start after the bootstrap issues no token"):
          unit = "angelia-coordinator.service"
          before = show(unit, "InvocationID")
          machine.succeed(f"systemctl start {unit}")
          machine.wait_until_succeeds(
              f"test \"$(systemctl show --value -p InvocationID {unit})\" != {before}"
              f" && test \"$(systemctl show --value -p ActiveState {unit})\" = inactive"
          )
          assert show(unit, "Result") == "success", show(unit, "Result")
          invocation = show(unit, "InvocationID")
          journal = machine.succeed(f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={invocation}")
          messages = [fields.get("message") for fields in events(journal)]
          assert "the owner account exists, so no bootstrap token is issued" in messages, messages
          assert "agb_" not in journal

          # Nothing on the host logged the token or the password.
          everything = machine.succeed("journalctl -b -o cat")
          assert "${token}" not in everything
          assert "${password}" not in everything

      with subtest("daemon runs as its own user with the tools on PATH"):
          wait_for_exit("angelia-daemon.service")
          assert show("angelia-daemon.service", "User") == "angelia-daemon"
          machine.succeed("test \"$(stat -c '%U %a' /var/lib/angelia-daemon)\" = 'angelia-daemon 700'")
          environment = show("angelia-daemon.service", "Environment").split()
          assert "HOME=/var/lib/angelia-daemon" in environment, environment
          path = next(e for e in environment if e.startswith("PATH=")).removeprefix("PATH=").split(":")
          assert "${testTools}/bin" in path, path

      # `--threshold` counts in tenths of the printed exposure level, so 20
      # and 50 sit above the 1.1 and 4.2 the units score and a dropped setting
      # fails here. ADR 0036 says why the daemon scores higher.
      with subtest("units are hardened"):
          machine.succeed("systemd-analyze security --no-pager --threshold=20 angelia-coordinator.service")
          machine.succeed("systemd-analyze security --no-pager --threshold=50 angelia-daemon.service")
    '';
}
