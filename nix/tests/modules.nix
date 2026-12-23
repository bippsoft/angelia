# NixOS VM test of `services.angelia-coordinator` and `services.angelia-daemon`.
#
# Both programs exit 0 today once they have started, so the test waits for
# each unit to exit and checks its result rather than waiting for it to be
# active. The issue that adds the coordinator listener changes the coordinator
# subtest to `wait_for_unit` and `wait_for_open_port`.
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
  token = "angelia-test-bootstrap-token";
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

          effective = {}
          journal = machine.succeed("journalctl -b -o cat -u angelia-coordinator.service")
          for line in journal.splitlines():
              try:
                  event = json.loads(line)
              except ValueError:
                  continue
              fields = event.get("fields", {})
              if fields.get("message") == "effective configuration":
                  effective[fields["option"]] = fields["value"]
          print(json.dumps(effective, indent=2))

          credential = "/run/credentials/angelia-coordinator.service/bootstrapToken"
          assert effective.get("bootstrapToken") == f"[redacted] from credential {credential}", effective
          assert effective.get("stateDir") == "/var/lib/angelia-coordinator", effective
          assert effective.get("log.format") == "json", effective
          assert "${token}" not in journal

          machine.succeed("grep -qxF 'bootstrapTokenFile = \"${tokenFile}\"' ${configFile}")
          machine.fail("grep -qF '${token}' ${configFile}")
          assert show("angelia-coordinator.service", "DynamicUser") == "yes"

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
