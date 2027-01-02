# NixOS VM test of `services.angelia-coordinator` and `services.angelia-daemon`.
#
# The coordinator serves clients on port 8470 under ADR 0043, so the test
# waits for an active unit and an open port. It listens on every address of
# `machine`, since the daemon on `devhost` dials in across the test network,
# and the clients of the test reach it on 127.0.0.1. A client logs in with `curl`,
# upgrades with `websocat` and calls `account/session`, and an upgrade
# without a session is refused.
#
# Under ADR 0045 the owner then mints a join token, the test places it where
# `joinTokenFile` points, and the daemon unit enrolls with it through the
# `joinToken` credential. Under ADR 0047 the daemon then stays connected and
# listens on no port. It dials again in the same process after the
# coordinator restarts, which is a coordinator replica with nothing in memory.
# A client request for the daemon reaches it through the coordinator under
# ADR 0051, and the daemon's answer returns to the client. Under ADR 0055 a
# client registers a colocated jj repository and a git repository on the
# daemon, a jj repository without colocation is refused with the command
# that enables it, and the registry outlives a restart of the daemon. A
# client stores a task for the daemon and moves it under ADR 0054, and
# creates and removes task workspaces under ADR 0057. Under ADR 0061 an
# `.envrc` in a workspace is refused until the client approves its hash, the
# environment it loads names the variables the user's own direnv sets, and
# an edited `.envrc` needs a new approval. Under ADR 0078 `environment/list`
# returns the last resolution of each task, a devShell's outcome reaches the
# clients as `environment/changed`, and a pending `.envrc` request outlives
# a restart of the daemon until its workspace is removed. A
# second use of the join token is refused, a restart of the daemon rotates
# its token, and
# once the owner revokes the daemon the coordinator closes its connection,
# the unit stops with status 2 and a request for it is answered with -32001.
#
# The coordinator's first start arms the bootstrap token from its credential,
# and `angelia-coordinator-owner-bootstrap` then sets the owner password with
# it once, under ADR 0039.
#
# Under ADR 0062 a client registers a git repository whose flake has a
# devShell named `ci` and no inputs, so it evaluates offline. Its builder is
# the store's `bash`, which `nix print-dev-env` requires, and the node turns
# the Nix sandbox off so the build can run it. It names its `outputs` as
# `stdenv.mkDerivation` does, since the `get-env.sh` of `nix` writes the
# environment only to the outputs that list names. The daemon builds the shell in
# a task workspace, sends `environment/status` while it builds, takes the
# second resolution from its cache, rebuilds after `flake.nix` alone
# changes, and refuses a shell the flake lacks with the failed build.
# Resolving clears the write bits of `flake.nix` and `flake.lock` in the
# workspace under ADR 0018.
#
# Under ADR 0066 a client registers a git repository without Nix and names
# `hello` in its `packages`. The daemon generates a flake in its state
# directory whose input is the nixpkgs its package pins, which is the
# node's own, and builds `mkShell` from it. The node holds the inputs of that
# shell through `system.extraDependencies`, so the build runs offline. The
# workspace stays clean, the shell has `hello` on its `PATH`, the second
# resolution comes from the cache, and a rebuild writes the generated flake
# again over an edit to it.
#
# Under ADR 0076 a client lands a task of a git repository cloned from a
# bare remote in the state directory. The key the test makes is the one the
# daemon's `signersFile` lists. The client sends `landing/start` on a native
# connection and signs the payload of the `signing/request` it receives with
# that key. The daemon fast-forwards `main` on the remote to the signed
# commit, which `git verify-commit` finds good from that key, and the task
# moves to `landed`. The coordinator's `landed` audit event names the
# repository, `main`, the commit and that key's fingerprint. A second
# landing names the old tip as its parent and finds `main` moved, so the
# daemon pushes nothing, the task returns to `review` with the stop
# `target_moved` of ADR 0085 in `task/list`, and no `landed` event is
# written. A second key joins the signers file. A landing whose committer
# email only that key holds, signed with the first key, is rejected with the
# stop `signature_rejected` and pushes nothing, and a committer email no key
# holds is refused at `landing/start` with -32011.
#
# Last, the daemon switches to the `developer` specialisation, which runs it
# as the developer user `alice` under ADR 0036. The state directory passes to
# `alice` with the registry in it, the daemon enrolls again, a client
# registers a repository under `/home/alice` through the coordinator, and the
# unit can write that home while the home of `bob` stays hidden.
#
# Then a second daemon runs on `devhost`, which makes the one coordinator and
# two daemons of ADR 0028. It enrolls across the network, listens on no port
# and holds one connection to `machine`. A repository registered on it names
# nothing on `machine`, so the daemon there refuses the same path, and each
# daemon lists only its own registry. A task for it replays two text turns of
# the fake agent, and every message of its thread names that daemon. Its
# landing fast-forwards a bare remote on `devhost`, signed by a key whose
# public half the test copies there, and the `landed` audit event names that
# daemon. Once its unit stops, a request for it is answered with -32001
# while the daemon on `machine` still answers.
#
# `testTools` stands in for `daemon-tools`, so the test closure holds no
# unfree `claude` binary and needs no Cachix filter, per ADR 0036. It is
# `daemon-tools.testTools`, which holds `jj`, `git`, `direnv` and `gpg`, and
# the test checks that each one is on the daemon's `PATH`.
{
  pkgs,
  modules,
  testTools,
}:
let
  tokenFile = "/run/angelia-test/bootstrap-token";
  joinTokenFile = "/run/angelia-test/join-token";
  # Public keys only, so the daemon's user reads the file where the test
  # writes it once it has made the key.
  signersFile = "/var/lib/angelia-test/signers.asc";
  daemonState = "/var/lib/angelia-daemon";
  # The wrapper of `claude` binds the store but not the host `/etc`, so the
  # transcript the fake agent replays is named by its store path.
  claudeSession = "${./claude-session.toml}";
  # The fixture of two text turns over one process, which the daemon on
  # `devhost` replays.
  textTurn = "${../../crates/angelia-fake-agent/transcripts/claude/text-turn.toml}";
  # The coordinator as the daemon on `devhost` reaches it.
  remoteBase = "http://machine:${toString port}";
  # At least the 32 bytes the coordinator requires of a configured token.
  token = "angelia-test-bootstrap-token-0123456789";
  password = "correct horse battery staple";
  port = 8470;
  base = "http://127.0.0.1:${toString port}";
  envelope =
    version: id: method:
    builtins.toJSON {
      inherit version;
      routing = {
        tenant = "default";
        kind = method;
      };
      payload = {
        jsonrpc = "2.0";
        inherit id method;
      };
    };
in
pkgs.testers.runNixOSTest {
  name = "angelia-modules";

  # The node's own `pkgs` builds for the guest, which differs from the
  # driver's `pkgs` when the test runs from a macOS host.
  nodes.machine =
    { lib, pkgs, ... }:
    {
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
          # The daemon on `devhost` dials in across the test network.
          listenAddress = "0.0.0.0:${toString port}";
        };
      };
      networking.firewall.allowedTCPPorts = [ port ];

      services.angelia-daemon = {
        enable = true;
        toolsPackage = testTools;
        coordinatorUrl = base;
        inherit joinTokenFile signersFile;
      };
      # `testTools` holds the fake agent as `claude` in the wrapper of the
      # real one, and every agent the daemon starts replays this session.
      systemd.services.angelia-daemon.environment.ANGELIA_FAKE_AGENT_TRANSCRIPT = claudeSession;
      # The join token exists only once the owner mints it, so the test
      # starts the daemon itself.
      systemd.services.angelia-daemon.wantedBy = lib.mkForce [ ];

      # The developer user the `developer` specialisation runs the daemon as,
      # and a second user whose home the daemon must not see.
      users.users.alice.isNormalUser = true;
      users.users.bob.isNormalUser = true;
      specialisation.developer.configuration = {
        services.angelia-daemon.developerUser = "alice";
      };

      # The fixture flake of the environment subtest. Its builder is a plain
      # store path, so the build needs the sandbox off to reach it.
      nix.settings.sandbox = false;
      environment.etc."angelia-test/flake/flake.nix".text = ''
        {
          outputs = { self }: {
            devShells.${pkgs.stdenv.hostPlatform.system}.ci = derivation {
              name = "angelia-test-shell";
              system = "${pkgs.stdenv.hostPlatform.system}";
              builder = "${pkgs.bash}/bin/bash";
              args = [ "-c" "echo > $out" ];
              outputs = [ "out" ];
              FIXTURE = "from-the-flake";
            };
          };
        }
      '';
      environment.etc."angelia-test/flake/flake.lock".text = builtins.toJSON {
        nodes.root = { };
        root = "root";
        version = 7;
      };

      # The outputs the generated fallback flake of ADR 0066 needs, from the
      # same nixpkgs the daemon package pins, so its build needs no network.
      system.extraDependencies = [ (pkgs.mkShell { packages = [ pkgs.hello ]; }).inputDerivation ];

      environment.systemPackages = [
        pkgs.curl
        pkgs.sqlite
        pkgs.websocat
      ];
    };

  # A second development host. Its daemon runs as the dedicated user and
  # dials the coordinator on `machine` across the test network.
  nodes.devhost =
    { lib, pkgs, ... }:
    {
      imports = modules;

      systemd.tmpfiles.settings.angelia-test = {
        "/run/angelia-test".d.mode = "0700";
        "/var/lib/angelia-test".d.mode = "0755";
      };

      services.angelia-daemon = {
        enable = true;
        toolsPackage = testTools;
        coordinatorUrl = remoteBase;
        inherit joinTokenFile signersFile;
      };
      systemd.services.angelia-daemon.environment.ANGELIA_FAKE_AGENT_TRANSCRIPT = textTurn;
      systemd.services.angelia-daemon.wantedBy = lib.mkForce [ ];

      # The first turn resolves the generated fallback flake offline, as on
      # `machine`.
      system.extraDependencies = [ (pkgs.mkShell { packages = [ pkgs.hello ]; }).inputDerivation ];
    };

  testScript =
    { nodes, ... }:
    let
      inherit (nodes.machine.services.angelia-coordinator) configFile;
      developerSystem = "${nodes.machine.system.build.toplevel}/specialisation/developer";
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


      # `devhost` boots while `machine` runs the subtests before its own.
      devhost.start()
      machine.wait_for_unit("multi-user.target")

      with subtest("coordinator reads the token from its credential and logs it redacted"):
          machine.wait_for_unit("angelia-coordinator.service")
          machine.wait_for_open_port(${toString port})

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

          listening = [fields for fields in events(journal) if fields.get("message") == "listening"]
          assert len(listening) == 1, listening
          assert listening[0].get("address") == "0.0.0.0:${toString port}", listening
          assert listening[0].get("tls") is False, listening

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

      with subtest("a restart after the bootstrap issues no token"):
          unit = "angelia-coordinator.service"
          before = show(unit, "InvocationID")
          machine.succeed(f"systemctl restart {unit}")
          machine.wait_until_succeeds(
              f"test \"$(systemctl show --value -p InvocationID {unit})\" != {before}"
              f" && test \"$(systemctl show --value -p ActiveState {unit})\" = active"
          )
          machine.wait_for_open_port(${toString port})
          assert show(unit, "NRestarts") == "0", show(unit, "NRestarts")
          invocation = show(unit, "InvocationID")
          # SIGTERM from the restart ended the previous run with status 0.
          stopped = machine.succeed(f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={before}")
          assert "received a signal to stop" in stopped, stopped
          journal = machine.succeed(f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={invocation}")
          messages = [fields.get("message") for fields in events(journal)]
          assert "the owner account exists, so no bootstrap token is issued" in messages, messages
          assert "agb_" not in journal

          # Nothing on the host logged the token or the password.
          everything = machine.succeed("journalctl -b -o cat")
          assert "${token}" not in everything
          assert "${password}" not in everything

      with subtest("a client logs in, upgrades and is refused without a session"):
          def status_of(command):
              return machine.succeed(f"curl -sS -o /dev/null -w '%{{http_code}}' {command}").strip()

          upgrade = (
              "-H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13'"
              " -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ=='"
          )
          assert status_of(f"{upgrade} ${base}/api/v1/ws") == "401"
          bogus = "ags_" + "A" * 43
          assert status_of(f"{upgrade} -H 'Authorization: Bearer {bogus}' ${base}/api/v1/ws") == "401"

          status = json.loads(machine.succeed("curl -sS ${base}/api/v1/status"))
          assert status == {"protocol_version": 1, "tenant": "default", "owner_exists": True, "passkeys": False}, status

          login = json.loads(machine.succeed(
              "printf '%s' '{\"username\": \"owner\", \"password\": \"${password}\"}'"
              " | curl -sS --fail-with-body -H 'Content-Type: application/json' --data-binary @- ${base}/api/v1/login"
          ))
          token = login["token"]
          assert token.startswith("ags_"), login
          assert login["session"]["tenant"] == "default", login

          def call(message):
              answer = machine.succeed(
                  f"printf '%s\\n' '{message}'"
                  # `-H` takes several values, so it comes last.
                  f" | websocat ws://127.0.0.1:${toString port}/api/v1/ws --no-close --one-message -H 'Authorization: Bearer {token}'"
              )
              print(answer)
              return json.loads(answer)

          answer = call('${envelope 1 1 "account/session"}')
          assert answer["version"] == 1, answer
          assert answer["routing"] == {"tenant": "default", "kind": "account/session"}, answer
          assert answer["payload"]["result"] == login["session"], answer

          answer = call('${envelope 2 2 "account/session"}')
          assert answer["payload"]["error"]["code"] == -32000, answer
          assert answer["payload"]["error"]["data"] == {"found": 2, "supported": [1]}, answer

          assert token not in machine.succeed("journalctl -b -o cat")

      def request(method, path, bearer=None, body=None):
          """Sends one request with `curl` and returns the status and the JSON body."""
          options = f"-H 'Authorization: Bearer {bearer}'" if bearer else ""
          if body is not None:
              options += f" -H 'Content-Type: application/json' --data-binary '{json.dumps(body)}'"
          answer = machine.succeed(f"curl -sS -X {method} {options} -w '\n%{{http_code}}' ${base}{path}")
          text, status = answer.rsplit("\n", 1)
          return int(status), json.loads(text) if text.strip() else None

      def daemon_upgrade(daemon_token):
          return status_of(f"{upgrade} -H 'Authorization: Bearer {daemon_token}' ${base}/api/v1/daemon")

      def daemon_connects(daemon_token):
          return machine.execute(
              "websocat -E ws://127.0.0.1:${toString port}/api/v1/daemon"
              f" -H 'Authorization: Bearer {daemon_token}' < /dev/null"
          )[0] == 0

      session = login["token"]
      daemon_unit = "angelia-daemon.service"
      coordinator_unit = "angelia-coordinator.service"

      def journal_of(unit):
          return machine.succeed(f"journalctl -b -o cat -u {unit}")

      def wait_for_lines(unit, text, count):
          """Waits until the journal of `unit` holds `count` lines containing `text`."""
          machine.wait_until_succeeds(
              f"test \"$(journalctl -b -o cat -u {unit} | grep -cF '{text}')\" -ge {count}"
          )

      # The coordinator logs JSON, and each daemon connection logs this once.
      daemon_connected = '"message":"daemon connected"'

      with subtest("the owner mints a join token and the daemon unit enrolls with it and stays connected"):
          status, minted = request("POST", "/api/v1/daemons/join-tokens", session)
          assert status == 201, minted
          join = minted["token"]
          assert join.startswith("agj_"), minted
          assert request("POST", "/api/v1/daemons/join-tokens")[0] == 401

          # A host places the token with sops-nix or agenix, readable by root only.
          machine.succeed(f"printf '%s' '{join}' | install -m 0400 /dev/stdin ${joinTokenFile}")
          machine.succeed(f"systemctl start {daemon_unit}")
          wait_for_lines(daemon_unit, "Connected to ${base}/.", 1)
          wait_for_lines(coordinator_unit, daemon_connected, 1)
          journal = journal_of(daemon_unit)
          print(journal)
          assert "Enrolled daemon" in journal, journal
          assert show(daemon_unit, "ActiveState") == "active"

          enrollment = json.loads(machine.succeed("cat ${daemonState}/enrollment.json"))
          daemon_id = enrollment["daemon_id"]
          assert enrollment["tenant"] == "default", enrollment
          for name in ["daemon-token", "enrollment.json"]:
              machine.succeed(f"test \"$(stat -c '%U %a' ${daemonState}/{name})\" = 'angelia-daemon 600'")
          first = machine.succeed("cat ${daemonState}/daemon-token").strip()
          assert first.startswith("agd_"), "the daemon token has the wrong shape"

          status, listed = request("GET", "/api/v1/daemons", session)
          assert status == 200, listed
          assert [d["id"] for d in listed["daemons"]] == [daemon_id], listed
          assert listed["daemons"][0]["name"] == "machine", listed
          assert listed["daemons"][0]["tenant"] == "default", listed
          assert listed["daemons"][0]["revoked_at"] is None, listed

      with subtest("the daemon listens on no port and holds one connection to the coordinator"):
          pid = show(daemon_unit, "MainPID")
          assert pid != "0", pid
          listening = machine.succeed("ss -Hlntup")
          print(listening)
          assert f"pid={pid}," not in listening, listening
          outbound = machine.succeed("ss -Htnp state established '( dport = :${toString port} )'")
          print(outbound)
          assert outbound.count(f"pid={pid},") == 1, outbound

      with subtest("a second use of the join token is refused"):
          status, refused = request("POST", "/api/v1/daemon/enroll", body={"join_token": join})
          assert status == 403, refused
          assert refused["error"] == "invalid_join_token", refused

      with subtest("daemon runs as its own user with the tools on PATH"):
          assert show("angelia-daemon.service", "User") == "angelia-daemon"
          machine.succeed("test \"$(stat -c '%U %a' /var/lib/angelia-daemon)\" = 'angelia-daemon 700'")
          environment = show("angelia-daemon.service", "Environment").split()
          assert "HOME=/var/lib/angelia-daemon" in environment, environment
          assert "ANGELIA_DAEMON_AGENT_DIR=${testTools}/bin" in environment, environment
          path = next(e for e in environment if e.startswith("PATH=")).removeprefix("PATH=").split(":")
          assert "${testTools}/bin" in path, path
          # Each tool the daemon runs resolves on that `PATH`, or the first
          # request that needs it fails to spawn the program.
          for tool in ["jj", "git", "direnv", "gpg", "gpgv"]:
              machine.succeed(" || ".join(f"test -x {directory}/{tool}" for directory in path))

      with subtest("the daemon dials again after the coordinator restarts"):
          pid = show(daemon_unit, "MainPID")
          machine.succeed(f"systemctl restart {coordinator_unit}")
          wait_for_lines(coordinator_unit, daemon_connected, 2)
          wait_for_lines(daemon_unit, "Connected to ${base}/.", 2)
          journal = journal_of(daemon_unit)
          print(journal)
          assert "Lost the connection to ${base}/: the coordinator closed the connection with code 1001" in journal, journal
          assert show(daemon_unit, "MainPID") == pid, "the daemon process changed"
          assert show(daemon_unit, "NRestarts") == "0", show(daemon_unit, "NRestarts")
          # The reconnect presented the same token and rotated nothing.
          assert machine.succeed("cat ${daemonState}/daemon-token").strip() == first
          assert "Rotated" not in journal, journal

      def thread_read(request_id):
          return json.dumps({
              "version": 1,
              "routing": {"tenant": "default", "daemon": daemon_id, "thread": "th-1", "kind": "thread/read", "request": request_id},
              "payload": {"jsonrpc": "2.0", "id": request_id, "method": "thread/read"},
          })

      with subtest("a client request reaches the daemon and its answer returns"):
          answer = call(thread_read(3))
          routing = answer["routing"]
          assert routing["daemon"] == daemon_id, answer
          assert routing["request"] == 3 and routing["client"], answer
          assert answer["payload"]["id"] == 3, answer
          # A thread without a turn reads empty.
          assert answer["payload"]["result"] == {"id": "th-1", "turns": []}, answer

      def daemon_call(request_id, method, params):
          return call(json.dumps({
              "version": 1,
              "routing": {"tenant": "default", "daemon": daemon_id, "kind": method, "request": request_id},
              "payload": {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params},
          }))

      repos = "${daemonState}/repos"

      with subtest("a client registers repositories on the daemon"):
          # The repositories belong to the daemon's user, as git requires of
          # a repository it opens.
          machine.succeed(f"install -d -o angelia-daemon -g angelia-daemon {repos}")
          for command in ["jj git init --colocate app", "jj git init --no-colocate plain", "git init -q lib"]:
              machine.succeed(f"cd {repos} && runuser -u angelia-daemon -- env HOME=${daemonState} ${testTools}/bin/{command}")

          answer = daemon_call(5, "repository/register", {"path": f"{repos}/app"})
          app = answer["payload"]["result"]
          assert app["vcs"] == "jj" and app["path"] == f"{repos}/app", answer
          assert answer["routing"]["request"] == 5, answer
          answer = daemon_call(6, "repository/register", {"path": f"{repos}/lib/"})
          lib = answer["payload"]["result"]
          assert lib["vcs"] == "git" and lib["path"] == f"{repos}/lib", answer

          answer = daemon_call(7, "repository/register", {"path": f"{repos}/plain"})
          error = answer["payload"]["error"]
          assert error["code"] == -32002, answer
          assert error["data"] == {"command": f"jj -R {repos}/plain git colocation enable"}, answer

          answer = daemon_call(8, "repository/list", {})
          assert answer["payload"]["result"] == {"repositories": [app, lib]}, answer
          machine.succeed(f"test \"$(stat -c '%U %a' {repos}/../repositories.json)\" = 'angelia-daemon 600'")

      with subtest("the coordinator stores a task for the daemon and moves it"):
          def coordinator(method, request_id, params):
              return json.dumps({
                  "version": 1,
                  "routing": {"tenant": "default", "kind": method},
                  "payload": {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params},
              })

          answer = call(coordinator("task/create", 10, {"daemon": daemon_id, "repository": f"{repos}/app", "agent": "fake"}))
          task = answer["payload"]["result"]
          assert task["state"] == "created" and task["revision"] == 1, answer
          answer = call(coordinator("task/update", 11, {"task": task["id"], "state": "preparing"}))
          assert answer["payload"]["result"]["state"] == "preparing", answer
          # Every later move reports what the daemon did, so a client's is refused.
          for state in ["running", "landed"]:
              answer = call(coordinator("task/update", 12, {"task": task["id"], "state": state}))
              assert answer["payload"]["error"]["code"] == -32004, answer
              assert answer["payload"]["error"]["data"] == {"from": "preparing", "to": state}, answer
          answer = call(coordinator("task/list", 13, {}))
          assert [t["id"] for t in answer["payload"]["result"]["tasks"]] == [task["id"]], answer
          rows = machine.succeed(
              "sqlite3 -readonly /var/lib/private/angelia-coordinator/coordinator.db"
              " \"SELECT daemon_id, state, revision FROM tasks\""
          ).strip()
          assert rows == f"{daemon_id}|preparing|2", rows

      with subtest("a client creates and removes task workspaces on the daemon"):
          def as_daemon(directory, command):
              return machine.succeed(
                  f"cd {directory} && runuser -u angelia-daemon -- env HOME=${daemonState}"
                  f" PATH=${testTools}/bin:$PATH {command}"
              ).strip()

          identity = "user.name=Test --config user.email=test@example.com"
          as_daemon(f"{repos}/app", f"sh -c 'echo one > README && jj --config {identity} commit -m one'")
          as_daemon(f"{repos}/lib", "git -c user.name=Test -c user.email=test@example.com commit -q --allow-empty -m one")

          def new_task(request_id, repository):
              answer = call(json.dumps({
                  "version": 1,
                  "routing": {"tenant": "default", "kind": "task/create"},
                  "payload": {"jsonrpc": "2.0", "id": request_id, "method": "task/create",
                              "params": {"daemon": daemon_id, "repository": repository, "agent": "fake"}},
              }))
              return answer["payload"]["result"]["id"]

          app_task = new_task(20, app["id"])
          answer = daemon_call(21, "workspace/create", {"task": app_task, "repository": app["id"]})
          workspace = answer["payload"]["result"]
          app_workspace = f"${daemonState}/workspaces/{app_task}"
          assert workspace["path"] == app_workspace and workspace["repository"] == app["id"], answer
          assert workspace["base"] == as_daemon(f"{repos}/app", "git rev-parse HEAD"), answer
          assert as_daemon(app_workspace, "git status --porcelain") == "", workspace
          assert as_daemon(app_workspace, "git config --get commit.gpgsign") == "false", workspace
          assert as_daemon(app_workspace, "jj config get signing.behavior") == "drop", workspace
          machine.succeed("test \"$(stat -c '%U %a' ${daemonState}/workspaces.json)\" = 'angelia-daemon 600'")

          lib_task = new_task(22, lib["id"])
          answer = daemon_call(23, "workspace/create", {"task": lib_task, "repository": lib["id"]})
          lib_workspace = answer["payload"]["result"]["path"]
          as_daemon(lib_workspace, "touch draft")
          answer = daemon_call(24, "workspace/remove", {"task": lib_task})
          assert answer["payload"]["error"]["code"] == -32005, answer
          answer = daemon_call(25, "workspace/remove", {"task": lib_task, "force": True})
          assert answer["payload"]["result"] == {"removed": True}, answer
          machine.fail(f"test -e {lib_workspace}")
          # The forced removal kept the agent's file in an unsigned commit.
          kept = f"refs/angelia/removed/{lib_task}"
          assert as_daemon(f"{repos}/lib", f"git cat-file -t {kept}:draft") == "blob", kept
          assert "gpgsig" not in as_daemon(f"{repos}/lib", f"git cat-file -p {kept}"), kept
          assert as_daemon(f"{repos}/lib", "git status --porcelain") == ""

          answer = daemon_call(26, "workspace/remove", {"task": app_task})
          assert answer["payload"]["result"] == {"removed": True}, answer
          machine.fail(f"test -e {app_workspace}")
          assert as_daemon(f"{repos}/app", "jj workspace list -T 'name'") == "default"
          answer = daemon_call(27, "workspace/remove", {"task": app_task})
          assert answer["payload"]["result"] == {"removed": False}, answer

      def daemon_call_answered(request_id, method, params):
          """Sends one request and returns every message up to its answer, which comes last."""
          message = json.dumps({
              "version": 1,
              "routing": {"tenant": "default", "daemon": daemon_id, "kind": method, "request": request_id},
              "payload": {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params},
          })
          machine.succeed(f"printf '%s\\n' '{message}' > /tmp/request.json && : > /tmp/answers.jsonl")
          machine.succeed(
              "websocat ws://127.0.0.1:${toString port}/api/v1/ws --no-close"
              f" -H 'Authorization: Bearer {token}' < /tmp/request.json > /tmp/answers.jsonl 2>&1 &"
              f" pid=$!; timeout 600 sh -c 'until grep -q \"\\\"id\\\":{request_id}[,}}]\" /tmp/answers.jsonl; do sleep 0.2; done';"
              " status=$?; kill $pid; exit $status"
          )
          messages = [json.loads(line) for line in machine.succeed("cat /tmp/answers.jsonl").splitlines() if line.strip()]
          print(messages)
          answered = [m for m in messages if m["payload"].get("id") == request_id]
          assert answered, messages
          return messages[:messages.index(answered[0]) + 1]

      with subtest("an .envrc runs only once the user approves its content"):
          as_daemon(f"{repos}/lib", "sh -c 'echo export GREETING=hello > .envrc && git add .envrc'")
          as_daemon(f"{repos}/lib", "git -c user.name=Test -c user.email=test@example.com commit -q -m envrc")
          env_task = new_task(30, lib["id"])
          answer = daemon_call(31, "workspace/create", {"task": env_task, "repository": lib["id"]})
          env_workspace = answer["payload"]["result"]["path"]

          answer = daemon_call_answered(32, "environment/resolve", {"task": env_task})[-1]
          error = answer["payload"]["error"]
          assert error["code"] == -32006, answer
          approval = error["data"]
          assert approval["repository"] == lib["id"] and approval["path"] == f"{env_workspace}/.envrc", answer
          assert approval["content"] == "export GREETING=hello\n", answer
          assert approval["sha256"] == as_daemon(env_workspace, "sha256sum .envrc").split()[0], answer

          # Under ADR 0078 the daemon keeps the request as the task's record.
          def record_of(request_id, task):
              answer = daemon_call(request_id, "environment/list", {})
              records = [r for r in answer["payload"]["result"]["environments"] if r["task"] == task]
              return records[0] if records else None
          record = record_of(37, env_task)
          assert record["phase"] == "approval" and record["approval"] == approval, record
          machine.succeed("test \"$(stat -c '%U %a' ${daemonState}/environment-records.json)\" = 'angelia-daemon 600'")

          answer = daemon_call(33, "envrc/approve", {"task": env_task, "sha256": approval["sha256"]})
          assert answer["payload"]["result"] is None, answer
          machine.succeed("test \"$(stat -c '%U %a' ${daemonState}/envrc-approvals.json)\" = 'angelia-daemon 600'")
          answer = daemon_call_answered(34, "environment/resolve", {"task": env_task})[-1]
          environment = answer["payload"]["result"]
          assert environment["source"] == "envrc" and "GREETING" in environment["set"], answer
          # The daemon allowed the file for its user, so that user's own
          # direnv in the same worktree loads it and sets the same variables.
          shell = json.loads(as_daemon(env_workspace, "direnv export json"))
          assert sorted(name for name, value in shell.items() if value is not None) == environment["set"], shell
          assert shell["GREETING"] == "hello", shell
          record = record_of(38, env_task)
          assert record["phase"] == "ready" and record["environment"] == environment, record

          # An edit, as an agent could make, needs a new approval and does not run.
          as_daemon(env_workspace, "sh -c 'echo touch ran >> .envrc'")
          answer = daemon_call_answered(35, "environment/resolve", {"task": env_task})[-1]
          error = answer["payload"]["error"]
          assert error["code"] == -32006, answer
          assert error["data"]["sha256"] != approval["sha256"], answer
          machine.fail(f"test -e {env_workspace}/ran")
          # The workspace stays until the restart, which the pending request outlives.
          pending = error["data"]

      with subtest("a client prepares a task environment from a flake devShell"):
          shell_repo = f"{repos}/shell"
          machine.succeed(f"install -d -o angelia-daemon -g angelia-daemon {shell_repo}")
          as_daemon(shell_repo, "cp /etc/angelia-test/flake/flake.nix /etc/angelia-test/flake/flake.lock .")
          as_daemon(shell_repo, "git init -q")
          as_daemon(shell_repo, "git add flake.nix flake.lock")
          as_daemon(shell_repo, "git -c user.name=Test -c user.email=test@example.com commit -q -m flake")
          answer = daemon_call(40, "repository/register", {"path": shell_repo, "shell": "ci"})
          shell_app = answer["payload"]["result"]
          assert shell_app["shell"] == "ci", answer
          shell_task = new_task(41, shell_app["id"])
          answer = daemon_call(42, "workspace/create", {"task": shell_task, "repository": shell_app["id"]})
          shell_workspace = answer["payload"]["result"]["path"]

          messages = daemon_call_answered(43, "environment/resolve", {"task": shell_task})
          built = messages[-1]["payload"]["result"]
          assert built["source"] == "flake" and "FIXTURE" in built["set"] and "PATH" in built["set"], built
          flake = built["flake"]
          assert flake["shell"] == "devShells.${nodes.machine.nixpkgs.hostPlatform.system}.ci", built
          assert not flake["cache_hit"] and not flake["lock_drift"] and flake["lock"], built
          statuses = [m for m in messages if m["routing"]["kind"] == "environment/status"]
          assert statuses and statuses[0]["payload"]["params"]["state"] == "building", messages
          assert statuses[-1]["payload"]["params"]["state"] == "ready", messages
          assert "client" not in statuses[0]["routing"], statuses
          # The outcome reaches every client of the tenant before the answer.
          changed = [m for m in messages if m["routing"]["kind"] == "environment/changed"]
          assert len(changed) == 1 and "client" not in changed[0]["routing"], messages
          assert changed[0]["payload"]["params"]["phase"] == "ready", changed
          assert changed[0]["payload"]["params"]["environment"] == built, changed
          entries = machine.succeed("ls ${daemonState}/environments/*.json").split()
          assert len(entries) == 1, entries
          machine.succeed(f"test \"$(stat -c '%U %a' {entries[0]})\" = 'angelia-daemon 600'")
          # The profile keeps the shell from the garbage collector. It links
          # the `-env` output, a file in the store holding the environment.
          shell_env = machine.succeed(f"readlink -f {entries[0].removesuffix('.json')}").strip()
          assert shell_env.startswith("/nix/store/") and shell_env.endswith("-env"), shell_env
          machine.succeed(f"test -f {shell_env}")
          assert as_daemon(shell_workspace, "git status --porcelain") == "", "the build wrote into the workspace"
          modes = as_daemon(shell_workspace, "stat -c %a flake.nix flake.lock").split()
          assert len(modes) == 2 and all(int(mode, 8) & 0o222 == 0 for mode in modes), f"an agent could edit the flake: {modes}"

          hit = daemon_call_answered(44, "environment/resolve", {"task": shell_task})[-1]["payload"]["result"]["flake"]
          assert hit["cache_hit"] and hit["build_ms"] == flake["build_ms"], hit

          as_daemon(shell_workspace, "sed -i s/from-the-flake/changed/ flake.nix")
          rebuilt = daemon_call_answered(45, "environment/resolve", {"task": shell_task})[-1]["payload"]["result"]["flake"]
          assert not rebuilt["cache_hit"], rebuilt

          shell_app = daemon_call(46, "repository/register", {"path": shell_repo, "shell": "missing"})["payload"]["result"]
          error = daemon_call_answered(47, "environment/resolve", {"task": shell_task})[-1]["payload"]["error"]
          assert error["code"] == -32007, error
          failed = error["data"]
          assert failed["state"] == "failed" and failed["error"], error
          assert any("missing" in line for line in failed["log"]), error
          record = record_of(49, shell_task)
          assert record["phase"] == "failed" and record["log"] == failed["log"], record

          answer = daemon_call(48, "workspace/remove", {"task": shell_task, "force": True})
          assert answer["payload"]["result"] == {"removed": True}, answer

      with subtest("a repository without Nix gets the generated fallback flake"):
          plain_repo = f"{repos}/nonix"
          machine.succeed(f"install -d -o angelia-daemon -g angelia-daemon {plain_repo}")
          as_daemon(plain_repo, "sh -c 'echo one > README && git init -q && git add README'")
          as_daemon(plain_repo, "git -c user.name=Test -c user.email=test@example.com commit -q -m one")
          answer = daemon_call(50, "repository/register", {"path": plain_repo, "packages": ["hello"]})
          plain = answer["payload"]["result"]
          assert plain["packages"] == ["hello"], answer
          plain_task = new_task(51, plain["id"])
          answer = daemon_call(52, "workspace/create", {"task": plain_task, "repository": plain["id"]})
          plain_workspace = answer["payload"]["result"]["path"]

          messages = daemon_call_answered(53, "environment/resolve", {"task": plain_task})
          built = messages[-1]["payload"]["result"]
          assert built["source"] == "fallback" and "PATH" in built["set"], built
          fallback = built["flake"]
          assert fallback["shell"] == "devShells.${nodes.machine.nixpkgs.hostPlatform.system}.default", built
          assert not fallback["cache_hit"] and "lock" not in fallback, built
          statuses = [m["payload"]["params"] for m in messages if m["routing"]["kind"] == "environment/status"]
          assert statuses and all(s["source"] == "fallback" for s in statuses), messages
          assert statuses[-1]["state"] == "ready", messages

          # The flake lives in the state directory, and its input is the
          # nixpkgs of the daemon package.
          assert as_daemon(plain_workspace, "git status --porcelain --ignored") == "", "the fallback wrote into the workspace"
          machine.fail(f"test -e {plain_workspace}/flake.nix")
          generated = machine.succeed("ls ${daemonState}/fallback/*/flake.nix").split()
          assert len(generated) == 1, generated
          machine.succeed(f"test \"$(stat -c '%U %a' {generated[0]})\" = 'angelia-daemon 600'")
          text = machine.succeed(f"cat {generated[0]}")
          nixpkgs = machine.succeed(
              f"tr '\\0' '\\n' < /proc/$(systemctl show --value -p MainPID {daemon_unit})/environ"
              " | sed -n 's/^ANGELIA_NIXPKGS=//p'"
          ).strip()
          assert nixpkgs.startswith("/nix/store/") and f'"path:{nixpkgs}"' in text, (nixpkgs, text)
          key = generated[0].split("/")[-2]
          entry = json.loads(machine.succeed(f"cat ${daemonState}/environments/{key}.json"))
          assert any(part.endswith("/bin") and "-hello-" in part for part in entry["variables"]["PATH"].split(":")), entry

          hit = daemon_call_answered(54, "environment/resolve", {"task": plain_task})[-1]["payload"]["result"]
          assert hit["source"] == "fallback" and hit["flake"]["cache_hit"], hit

          # An edit to the generated flake does not reach the next build.
          machine.succeed(f"echo '{{ outputs = _: {{ }}; }}' > {generated[0]}")
          rebuilt = daemon_call_answered(55, "environment/resolve", {"task": plain_task, "rebuild": True})[-1]["payload"]["result"]
          assert rebuilt["source"] == "fallback" and not rebuilt["flake"]["cache_hit"], rebuilt
          assert machine.succeed(f"cat {generated[0]}") == text

          answer = daemon_call(56, "workspace/remove", {"task": plain_task, "force": True})
          assert answer["payload"]["result"] == {"removed": True}, answer

      with subtest("a claude session runs through bubblewrap, asks for approval and stops on an interrupt"):
          session_task = new_task(60, plain["id"])
          answer = call(json.dumps({
              "version": 1,
              "routing": {"tenant": "default", "kind": "task/update"},
              "payload": {"jsonrpc": "2.0", "id": 61, "method": "task/update", "params": {"task": session_task, "state": "preparing"}},
          }))
          assert answer["payload"]["result"]["state"] == "preparing", answer
          answer = daemon_call(62, "workspace/create", {"task": session_task, "repository": plain["id"]})
          assert answer["payload"]["result"]["task"] == session_task, answer

          # One connection stays open, since the daemon's request and the
          # turn's notifications arrive on it.
          machine.succeed(
              "mkfifo /tmp/session.in && : > /tmp/session.out"
              " && (sleep infinity > /tmp/session.in &)"
              " && (websocat ws://127.0.0.1:${toString port}/api/v1/ws --no-close"
              f" -H 'Authorization: Bearer {token}' < /tmp/session.in > /tmp/session.out 2>&1 &)"
          )

          def send(message):
              machine.succeed(f"printf '%s\n' '{json.dumps(message)}' > /tmp/session.in")

          def received(predicate, what):
              messages = []
              for _ in range(300):
                  lines = machine.succeed("cat /tmp/session.out").splitlines()
                  messages = [json.loads(line) for line in lines if line.strip()]
                  found = [m for m in messages if predicate(m)]
                  if found:
                      return found[0], messages
                  machine.sleep(1)
              raise AssertionError(f"no {what} in {messages}")

          def session_routing(kind, request_id=None):
              routing = {"tenant": "default", "daemon": daemon_id, "thread": session_task, "kind": kind}
              if request_id is not None:
                  routing["request"] = request_id
              return routing

          send({
              "version": 1,
              "routing": session_routing("turn/start", 63),
              "payload": {"jsonrpc": "2.0", "id": 63, "method": "turn/start",
                          "params": {"text": "List the files.", "agent": "claude"}},
          })
          started, _ = received(lambda m: m["payload"].get("id") == 63, "answer to turn/start")
          turn = started["payload"]["result"]["turn"]

          approval, _ = received(lambda m: m["routing"]["kind"] == "approval/request", "approval/request")
          assert approval["routing"]["thread"] == session_task and "client" not in approval["routing"], approval
          prompt = approval["payload"]["params"]["prompt"]
          assert prompt["tool"] == "Bash" and prompt["title"] == "ls", approval
          send({
              "version": 1,
              "routing": session_routing("approval/request"),
              "payload": {"jsonrpc": "2.0", "id": approval["payload"]["id"],
                          "result": {"option": "allow", "scope": {"type": "once"}}},
          })

          received(lambda m: m["routing"]["kind"] == "item/delta", "item/delta")
          send({
              "version": 1,
              "routing": session_routing("turn/interrupt", 64),
              "payload": {"jsonrpc": "2.0", "id": 64, "method": "turn/interrupt", "params": {"turn": turn}},
          })
          completed, _ = received(lambda m: m["routing"]["kind"] == "turn/completed", "turn/completed")
          assert completed["payload"]["params"]["turn"]["status"] == "interrupted", completed
          # SIGINT to the process group reached the fake agent inside
          # bubblewrap, which exited 0 as `claude` does.
          exited, messages = received(
              lambda m: m["routing"]["kind"] == "agent/status" and m["payload"]["params"]["state"] == "exited",
              "the exit of the agent",
          )
          assert exited["payload"]["params"]["code"] == 0, exited
          assert "stopped" not in exited["payload"]["params"], exited
          # Neither the agent, its bubblewrap nor its MCP relay outlives it.
          machine.fail("pgrep -u angelia-daemon -f 'mcp__angelia__approve|mcp-relay'")
          machine.fail("ls ${daemonState}/mcp/*.sock")

          answer = call(json.dumps({
              "version": 1,
              "routing": session_routing("thread/read", 65),
              "payload": {"jsonrpc": "2.0", "id": 65, "method": "thread/read"},
          }))
          turns = answer["payload"]["result"]["turns"]
          assert [t["status"] for t in turns] == ["interrupted"], answer
          kinds = [item["content"]["type"] for item in turns[0]["items"]]
          assert kinds == ["user_message", "tool_call", "approval", "agent_message"], answer

          answer = call(coordinator("task/list", 66, {}))
          states = {t["id"]: t["state"] for t in answer["payload"]["result"]["tasks"]}
          assert states[session_task] == "review", answer
          machine.succeed("pkill -x -f 'sleep infinity' || true ; pkill -x websocat || true ; rm -f /tmp/session.in")
          answer = daemon_call(67, "workspace/remove", {"task": session_task, "force": True})
          assert answer["payload"]["result"] == {"removed": True}, answer

      with subtest("a signed landing fast-forwards the bare remote, and a moved target aborts one"):
          import base64

          remote = "${daemonState}/remote.git"
          land_repo = f"{repos}/land"
          land_identity = "-c user.name=Test -c user.email=test@example.com"
          as_daemon("${daemonState}", f"git init -q --bare -b main {remote}")
          as_daemon(repos, f"git clone -q {remote} land")
          as_daemon(land_repo, "sh -c 'echo one > README && git add README'")
          as_daemon(land_repo, f"git {land_identity} commit -q -m one")
          as_daemon(land_repo, "git push -q origin HEAD:main")
          land = daemon_call(70, "repository/register", {"path": land_repo})["payload"]["result"]

          # `git` as root, outside the daemon's user, which owns the remote.
          root_git = "${testTools}/bin/git -c safe.directory='*'"

          # The reviewer's key, which the signers file lists.
          gpg = "${testTools}/bin/gpg --homedir /root/signer --batch --pinentry-mode loopback --passphrase '''"
          machine.succeed("install -d -m 0700 /root/signer && install -d -m 0755 /var/lib/angelia-test")
          machine.succeed(f"{gpg} --quick-gen-key 'Reviewer <reviewer@example.com>' ed25519 sign never")
          machine.succeed(f"{gpg} --armor --output ${signersFile} --export && chmod 0644 ${signersFile}")
          listed = machine.succeed(f"{gpg} --with-colons --list-keys")
          fingerprint = next(line.split(":")[9] for line in listed.splitlines() if line.startswith("fpr:"))

          def remote_ref(reference):
              return machine.succeed(f"{root_git} -C {remote} rev-parse --verify --quiet {reference} || true").strip()

          def task_state(request_id, task_id):
              answer = call(coordinator("task/list", request_id, {}))
              return {t["id"]: t["state"] for t in answer["payload"]["result"]["tasks"]}[task_id]

          def wait_for_state(request_id, task_id, state):
              for _ in range(120):
                  if task_state(request_id, task_id) == state:
                      return
                  machine.sleep(1)
              raise AssertionError(f"the task {task_id} is {task_state(request_id, task_id)}, not {state}")

          def task_of(request_id, task_id):
              answer = call(coordinator("task/list", request_id, {}))
              return next(t for t in answer["payload"]["result"]["tasks"] if t["id"] == task_id)

          def wait_for_stop(request_id, task_id, code):
              """The stop of ADR 0085 the task carries once its code is `code`."""
              for _ in range(120):
                  stopped = task_of(request_id, task_id).get("landing_stopped")
                  if stopped is not None and stopped["code"] == code:
                      return stopped
                  machine.sleep(1)
              raise AssertionError(f"the task {task_id} has the stop {task_of(request_id, task_id)}, not {code}")

          def reviewed_task(first_id):
              """A task in `review` with a change in its workspace. The client
              starts its preparation, and the daemon reports `running` and
              `review` for the session's one turn, which the native
              connection approves and interrupts."""
              task_id = new_task(first_id, land["id"])
              answer = call(coordinator("task/update", first_id + 1, {"task": task_id, "state": "preparing"}))
              assert answer["payload"]["result"]["state"] == "preparing", answer
              answer = daemon_call(first_id + 2, "workspace/create", {"task": task_id, "repository": land["id"]})
              created = answer["payload"]["result"]

              def on_task(kind):
                  return lambda m: m["routing"]["kind"] == kind and m["routing"].get("thread") == task_id

              def routing(kind, request_id=None):
                  routed = {"tenant": "default", "daemon": daemon_id, "thread": task_id, "kind": kind}
                  if request_id is not None:
                      routed["request"] = request_id
                  return routed

              landing_send({
                  "version": 1,
                  "routing": routing("turn/start", first_id + 3),
                  "payload": {"jsonrpc": "2.0", "id": first_id + 3, "method": "turn/start",
                              "params": {"text": "List the files.", "agent": "claude"}},
              })
              started = landing_received(lambda m: m["payload"].get("id") == first_id + 3, "answer to turn/start")
              turn = started["payload"]["result"]["turn"]
              approval = landing_received(on_task("approval/request"), "approval/request")
              landing_send({
                  "version": 1,
                  "routing": routing("approval/request"),
                  "payload": {"jsonrpc": "2.0", "id": approval["payload"]["id"],
                              "result": {"option": "allow", "scope": {"type": "once"}}},
              })
              landing_received(on_task("item/delta"), "item/delta")
              landing_send({
                  "version": 1,
                  "routing": routing("turn/interrupt", first_id + 4),
                  "payload": {"jsonrpc": "2.0", "id": first_id + 4, "method": "turn/interrupt", "params": {"turn": turn}},
              })
              landing_received(on_task("turn/completed"), "turn/completed")
              wait_for_state(first_id + 4, task_id, "review")
              as_daemon(created["path"], "sh -c 'echo two > README'")
              answer = daemon_call(first_id + 5, "workspace/diff", {"task": task_id})
              return task_id, created["base"], answer["payload"]["result"]["tree"]

          def landing_send(message):
              machine.succeed(f"printf '%s\n' '{json.dumps(message)}' > /tmp/landing.in")

          def landing_received(predicate, what):
              """The first message on the native connection that `predicate` accepts."""
              messages = []
              for _ in range(300):
                  lines = machine.succeed("cat /tmp/landing.out").splitlines()
                  messages = [json.loads(line) for line in lines if line.strip()]
                  found = [m for m in messages if predicate(m)]
                  if found:
                      return found[0]
                  machine.sleep(1)
              raise AssertionError(f"no {what} in {messages}")

          def land_signed(request_id, task_id, tree, parent, email="reviewer@example.com"):
              """Starts a landing on the native connection and signs its payload with the reviewer's key."""
              person = {"name": "Reviewer", "email": email, "seconds": 1798000000, "offset": 0}
              landing_send({
                  "version": 1,
                  "routing": {"tenant": "default", "daemon": daemon_id, "kind": "landing/start", "request": request_id},
                  "payload": {"jsonrpc": "2.0", "id": request_id, "method": "landing/start",
                              "params": {"task": task_id, "tree": tree, "target": "refs/heads/main", "parent": parent,
                                         "author": person, "committer": person, "message": "Land the task.\n"}},
              })
              started = landing_received(lambda m: m["payload"].get("id") == request_id, "answer to landing/start")
              binding = started["payload"]["result"]
              request = landing_received(
                  lambda m: m["routing"]["kind"] == "signing/request" and m["payload"].get("id") == binding["nonce"],
                  "signing/request",
              )
              payload = request["payload"]["params"]["payload"]
              encoded = base64.b64encode(payload.encode()).decode()
              machine.succeed(f"echo {encoded} | base64 -d > /root/payload")
              signature = machine.succeed(f"{gpg} --armor --detach-sign --output - /root/payload")
              landing_send({
                  "version": 1,
                  "routing": {"tenant": "default", "daemon": daemon_id, "kind": "signing/request", "request": binding["nonce"]},
                  "payload": {"jsonrpc": "2.0", "id": binding["nonce"], "result": {"binding": binding, "signature": signature}},
              })

          # The bearer token without `Origin` makes this a native connection,
          # the only kind a signing request reaches under ADR 0072.
          machine.succeed(
              "mkfifo /tmp/landing.in"
              " && (sleep infinity > /tmp/landing.in &)"
              " && (websocat ws://127.0.0.1:${toString port}/api/v1/ws --no-close"
              f" -H 'Authorization: Bearer {token}' < /tmp/landing.in > /tmp/landing.out 2>&1 &)"
          )

          land_task, base, tree = reviewed_task(80)
          assert remote_ref("refs/heads/main") == base
          land_signed(86, land_task, tree, base)
          machine.wait_until_succeeds(
              f"journalctl -u {daemon_unit} -o cat | grep -qF 'Landed task {land_task} as '",
              timeout=600,
          )
          landed = remote_ref("refs/heads/main")
          assert landed != base, landed
          assert remote_ref(f"refs/heads/angelia/{land_task}") == landed
          assert remote_ref(f"{landed}^") == base, landed
          commit = machine.succeed(f"{root_git} -C {remote} cat-file commit {landed}")
          assert "\ngpgsig -----BEGIN PGP SIGNATURE-----" in commit, commit
          verified = machine.succeed(
              f"GNUPGHOME=/root/signer PATH=${testTools}/bin:$PATH {root_git} -C {remote} verify-commit --raw {landed} 2>&1"
          )
          assert f"VALIDSIG {fingerprint}" in verified, verified
          wait_for_state(87, land_task, "landed")

          # The coordinator audits the landing with the key the daemon verified.
          def landed_events(task_id):
              return machine.succeed(
                  "sqlite3 -readonly /var/lib/private/angelia-coordinator/coordinator.db"
                  " \"SELECT actor_kind, daemon_id, landing_repository, landing_target, landing_commit, landing_signer"
                  f" FROM audit_events WHERE action = 'landed' AND subject_kind = 'task' AND subject_id = '{task_id}'\""
              ).strip()

          audited = landed_events(land_task)
          assert audited == f"daemon|{daemon_id}|{land['id']}|refs/heads/main|{landed}|{fingerprint}", audited

          # The clone still has the first commit as its HEAD, so the next
          # workspace starts there and its landing names a parent `main` has
          # moved past.
          moved_task, stale, moved_tree = reviewed_task(90)
          assert stale == base, stale
          land_signed(96, moved_task, moved_tree, stale)
          machine.wait_until_succeeds(
              f"journalctl -u {daemon_unit} -o cat"
              f" | grep -qF 'The landing of task {moved_task} stopped: the target refs/heads/main is at {landed}'",
              timeout=600,
          )
          assert remote_ref("refs/heads/main") == landed
          assert remote_ref(f"refs/heads/angelia/{moved_task}") == ""
          wait_for_state(97, moved_task, "review")
          assert landed_events(moved_task) == "", landed_events(moved_task)
          # Every client of the tenant reads why the landing stopped, and the
          # task that landed carries no stop.
          stopped = wait_for_stop(98, moved_task, "target_moved")
          assert landed in stopped["message"], stopped
          assert "landing_stopped" not in task_of(99, land_task)

          # A second listed key holds an email the reviewer's key lacks. A
          # landing with that committer email passes `landing/start`, and the
          # reviewer's signature over it is rejected before any push.
          other_gpg = "${testTools}/bin/gpg --homedir /root/other --batch --pinentry-mode loopback --passphrase '''"
          machine.succeed("install -d -m 0700 /root/other")
          machine.succeed(f"{other_gpg} --quick-gen-key 'Other <other@example.com>' ed25519 sign never")
          machine.succeed(f"{other_gpg} --armor --export >> ${signersFile}")
          other_task, other_base, other_tree = reviewed_task(100)
          land_signed(106, other_task, other_tree, other_base, "other@example.com")
          machine.wait_until_succeeds(
              f"journalctl -u {daemon_unit} -o cat"
              f" | grep -qF 'is Rejected: the committer email other@example.com is not a user ID of the signing key {fingerprint}'",
              timeout=600,
          )
          assert remote_ref("refs/heads/main") == landed
          assert remote_ref(f"refs/heads/angelia/{other_task}") == ""
          assert task_state(107, other_task) == "review"
          assert landed_events(other_task) == "", landed_events(other_task)
          stopped = wait_for_stop(108, other_task, "signature_rejected")
          assert "other@example.com" in stopped["message"], stopped

          # An email no listed key holds is refused at the start with
          # `COMMITTER_REFUSED`, so no signing request goes out.
          stranger_task, stranger_base, stranger_tree = reviewed_task(110)
          stranger = {"name": "Stranger", "email": "stranger@example.com", "seconds": 1798000000, "offset": 0}
          landing_send({
              "version": 1,
              "routing": {"tenant": "default", "daemon": daemon_id, "kind": "landing/start", "request": 116},
              "payload": {"jsonrpc": "2.0", "id": 116, "method": "landing/start",
                          "params": {"task": stranger_task, "tree": stranger_tree, "target": "refs/heads/main",
                                     "parent": stranger_base, "author": stranger, "committer": stranger,
                                     "message": "Land the task.\n"}},
          })
          refused = landing_received(lambda m: m["payload"].get("id") == 116, "answer to landing/start")
          assert refused["payload"]["error"]["code"] == -32011, refused
          assert "stranger@example.com" in refused["payload"]["error"]["message"], refused
          assert remote_ref(f"refs/heads/angelia/{stranger_task}") == ""
          machine.succeed("pkill -x -f 'sleep infinity' || true ; pkill -x websocat || true ; rm -f /tmp/landing.in")

      with subtest("a restart rotates the daemon token and the old one is refused"):
          before = show(daemon_unit, "InvocationID")
          machine.succeed(f"systemctl restart {daemon_unit}")
          invocation = show(daemon_unit, "InvocationID")
          assert invocation != before
          machine.wait_until_succeeds(
              f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={invocation} | grep -qF 'Connected to ${base}/.'"
          )
          journal = machine.succeed(f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={invocation}")
          assert "Rotated the token of daemon" in journal, journal
          # SIGTERM from the restart closed the connection and ended the run with status 0.
          stopped = machine.succeed(f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={before}")
          assert "Stopped." in stopped, stopped
          second = machine.succeed("cat ${daemonState}/daemon-token").strip()
          assert second != first, "the token did not change"
          # The daemon's connection with the new token retired the old one.
          assert daemon_upgrade(first) == "401"
          assert daemon_upgrade("agd_" + "A" * 43) == "401"

          # The new process read the registry from the state directory.
          answer = daemon_call(9, "repository/list", {})
          assert answer["payload"]["result"] == {"repositories": [app, lib, shell_app, plain, land]}, answer
          # The pending .envrc request outlived the restart, and removing
          # the workspace forgets it.
          record = record_of(68, env_task)
          assert record["phase"] == "approval" and record["approval"] == pending, record
          answer = daemon_call(36, "workspace/remove", {"task": env_task, "force": True})
          assert answer["payload"]["result"] == {"removed": True}, answer
          assert record_of(69, env_task) is None

      with subtest("revoking the daemon closes its connection and stops the unit"):
          status, _ = request("POST", f"/api/v1/daemons/{daemon_id}/revoke", session)
          assert status == 204, status
          machine.wait_until_succeeds(f"test \"$(systemctl show --value -p ActiveState {daemon_unit})\" = failed")
          assert show(daemon_unit, "Result") == "exit-code", show(daemon_unit, "Result")
          assert show(daemon_unit, "ExecMainStatus") == "2", show(daemon_unit, "ExecMainStatus")
          assert show(daemon_unit, "NRestarts") == "0", show(daemon_unit, "NRestarts")
          assert "code 4003, so the daemon was revoked" in journal_of(daemon_unit)
          assert daemon_upgrade(second) == "401"
          assert not daemon_connects(second)
          status, listed = request("GET", "/api/v1/daemons", session)
          assert isinstance(listed["daemons"][0]["revoked_at"], int), listed

          # A later start is refused at once and does not restart.
          machine.fail(f"systemctl start --wait {daemon_unit}")
          assert show(daemon_unit, "ExecMainStatus") == "2", show(daemon_unit, "ExecMainStatus")
          assert show(daemon_unit, "NRestarts") == "0", show(daemon_unit, "NRestarts")
          assert "the coordinator refused the daemon token, so the daemon was revoked" in journal_of(daemon_unit)

          answer = call(thread_read(4))
          assert answer["payload"]["id"] == 4, answer
          assert answer["payload"]["error"]["code"] == -32001, answer

      with subtest("enrollment, rotation and revocation are in the audit log"):
          # The bootstrap and the login wrote events of their own before these.
          rows = machine.succeed(
              "sqlite3 -readonly /var/lib/private/angelia-coordinator/coordinator.db"
              " \"SELECT action, actor_kind, subject_kind, daemon_id FROM audit_events"
              " WHERE action LIKE 'daemon%' OR action = 'join_token_created' ORDER BY id\""
          )
          print(rows)
          owner_id = login["session"]["user_id"]
          assert [row.split("|") for row in rows.split()] == [
              ["join_token_created", "user", "join_token", ""],
              ["daemon_enrolled", "daemon", "join_token", daemon_id],
              ["daemon_token_rotated", "daemon", "daemon", daemon_id],
              ["daemon_revoked", "user", "daemon", daemon_id],
          ], rows
          revoked_by = machine.succeed(
              "sqlite3 -readonly /var/lib/private/angelia-coordinator/coordinator.db"
              " \"SELECT actor_user_id FROM audit_events WHERE action = 'daemon_revoked'\""
          ).strip()
          assert revoked_by == owner_id, revoked_by

          everything = machine.succeed("journalctl -b -o cat")
          for secret in [join, first, second]:
              assert secret not in everything

      # `--threshold` counts in tenths of the printed exposure level, so 20
      # and 50 sit above the 1.1 and 4.2 the units score and a dropped setting
      # fails here. ADR 0036 says why the daemon scores higher.
      with subtest("units are hardened"):
          machine.succeed("systemd-analyze security --no-pager --threshold=20 angelia-coordinator.service")
          machine.succeed("systemd-analyze security --no-pager --threshold=50 angelia-daemon.service")

      with subtest("the daemon runs as a developer user and registers a repository in that home"):
          home = "/home/alice"
          site = f"{home}/src/site"
          machine.succeed(f"runuser -u alice -- mkdir -p {home}/src")
          machine.succeed(f"cd {home}/src && runuser -u alice -- env HOME={home} ${testTools}/bin/jj git init --colocate site")
          machine.succeed("runuser -u bob -- touch /home/bob/private")

          # The owner revoked this daemon, so the host enrolls again with a
          # new join token. The registry stays.
          machine.succeed("rm ${daemonState}/daemon-token ${daemonState}/enrollment.json")
          machine.succeed("test \"$(stat -c '%U' ${daemonState}/repositories.json)\" = angelia-daemon")
          machine.succeed("${developerSystem}/bin/switch-to-configuration test")
          status, minted = request("POST", "/api/v1/daemons/join-tokens", session)
          assert status == 201, minted
          machine.succeed(f"printf '%s' '{minted['token']}' | install -m 0400 /dev/stdin ${joinTokenFile}")

          machine.succeed(f"systemctl start {daemon_unit}")
          invocation = show(daemon_unit, "InvocationID")
          machine.wait_until_succeeds(
              f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={invocation} | grep -qF 'Connected to ${base}/.'"
          )
          print(machine.succeed(f"journalctl -b -o cat _SYSTEMD_INVOCATION_ID={invocation}"))
          developer_id = json.loads(machine.succeed("cat ${daemonState}/enrollment.json"))["daemon_id"]
          assert developer_id != daemon_id, developer_id

          assert show(daemon_unit, "User") == "alice", show(daemon_unit, "User")
          assert show(daemon_unit, "Group") == "users", show(daemon_unit, "Group")
          assert show(daemon_unit, "ProtectHome") == "tmpfs", show(daemon_unit, "ProtectHome")
          assert home in show(daemon_unit, "BindPaths"), show(daemon_unit, "BindPaths")
          environment = show(daemon_unit, "Environment").split()
          assert f"HOME={home}" in environment, environment
          pid = show(daemon_unit, "MainPID")
          assert machine.succeed(f"stat -c %U /proc/{pid}").strip() == "alice"

          # systemd handed the state directory and everything in it to `alice`.
          machine.succeed("test \"$(stat -c '%U %a' ${daemonState})\" = 'alice 700'")
          for name in ["daemon-token", "enrollment.json", "repositories.json"]:
              machine.succeed(f"test \"$(stat -c '%U %a' ${daemonState}/{name})\" = 'alice 600'")
          machine.fail("find ${daemonState} ! -user alice | grep -q .")

          # Inside the unit's mount namespace the home is writable, `/home`
          # itself is not, and the other user's home is hidden.
          inside = f"nsenter --target {pid} --mount --"
          machine.succeed(f"{inside} setpriv --reuid=alice --regid=users --clear-groups touch {home}/written-by-the-unit")
          machine.succeed(f"test \"$(stat -c '%U' {home}/written-by-the-unit)\" = alice")
          machine.fail(f"{inside} touch /home/written-by-the-unit")
          machine.fail(f"{inside} test -e /home/bob")
          machine.succeed("test -e /home/bob/private")

          def developer_call(request_id, method, params):
              return call(json.dumps({
                  "version": 1,
                  "routing": {"tenant": "default", "daemon": developer_id, "kind": method, "request": request_id},
                  "payload": {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params},
              }))

          answer = developer_call(20, "repository/register", {"path": site})
          registered = answer["payload"]["result"]
          assert registered["vcs"] == "jj" and registered["path"] == site, answer
          answer = developer_call(21, "repository/list", {})
          assert answer["payload"]["result"] == {"repositories": [app, lib, shell_app, plain, land, registered]}, answer

          print(machine.succeed("systemd-analyze security --no-pager angelia-daemon.service"))
          machine.succeed("systemd-analyze security --no-pager --threshold=50 angelia-daemon.service")

      # The rest runs on two daemons at once. The daemon on `machine` is
      # `developer_id` from here on, and the one on `devhost` is `second_id`.
      def routed(daemon, request_id, method, params=None, thread=None):
          """A request for `daemon` in an envelope the coordinator routes."""
          routing = {"tenant": "default", "daemon": daemon, "kind": method, "request": request_id}
          if thread is not None:
              routing["thread"] = thread
          payload = {"jsonrpc": "2.0", "id": request_id, "method": method}
          if params is not None:
              payload["params"] = params
          return {"version": 1, "routing": routing, "payload": payload}

      def second_as_daemon(directory, command):
          return devhost.succeed(
              f"cd {directory} && runuser -u angelia-daemon -- env HOME=${daemonState}"
              f" PATH=${testTools}/bin:$PATH {command}"
          ).strip()

      with subtest("a daemon on a second host enrolls across the network and stays connected"):
          status, minted = request("POST", "/api/v1/daemons/join-tokens", session)
          assert status == 201, minted
          second_join = minted["token"]
          devhost.wait_for_unit("multi-user.target")
          devhost.succeed(f"printf '%s' '{second_join}' | install -m 0400 /dev/stdin ${joinTokenFile}")
          devhost.succeed(f"systemctl start {daemon_unit}")
          devhost.wait_until_succeeds(
              f"journalctl -b -o cat -u {daemon_unit} | grep -qF 'Connected to ${remoteBase}/.'",
              timeout=600,
          )
          print(devhost.succeed(f"journalctl -b -o cat -u {daemon_unit}"))
          second_id = json.loads(devhost.succeed("cat ${daemonState}/enrollment.json"))["daemon_id"]
          assert second_id not in [daemon_id, developer_id], second_id

          # The daemon listens on no port, and its one connection reaches
          # the coordinator on the other host.
          pid = devhost.succeed(f"systemctl show --value -p MainPID {daemon_unit}").strip()
          assert f"pid={pid}," not in devhost.succeed("ss -Hlntup")
          outbound = devhost.succeed("ss -Htnp state established '( dport = :${toString port} )'")
          print(outbound)
          assert outbound.count(f"pid={pid},") == 1, outbound

          status, listed = request("GET", "/api/v1/daemons", session)
          assert status == 200, listed
          live = {d["id"]: d["name"] for d in listed["daemons"] if d["revoked_at"] is None}
          assert live == {developer_id: "machine", second_id: "devhost"}, listed

      with subtest("the coordinator routes each request to the daemon it names"):
          answer = call(json.dumps(routed(second_id, 120, "thread/read", thread="th-second")))
          assert answer["routing"]["daemon"] == second_id, answer
          assert answer["payload"]["result"] == {"id": "th-second", "turns": []}, answer

          # A repository cloned from a bare remote that exists only on `devhost`.
          second_repos = "${daemonState}/repos"
          second_remote = "${daemonState}/remote.git"
          second_repo = f"{second_repos}/second"
          devhost.succeed(f"install -d -o angelia-daemon -g angelia-daemon {second_repos}")
          second_as_daemon("${daemonState}", f"git init -q --bare -b main {second_remote}")
          second_as_daemon(second_repos, f"git clone -q {second_remote} second")
          second_as_daemon(second_repo, "sh -c 'echo one > README && git add README'")
          second_as_daemon(second_repo, "git -c user.name=Test -c user.email=test@example.com commit -q -m one")
          second_as_daemon(second_repo, "git push -q origin HEAD:main")

          answer = call(json.dumps(routed(second_id, 121, "repository/register", {"path": second_repo, "packages": ["hello"]})))
          second_registered = answer["payload"]["result"]
          assert second_registered["vcs"] == "git" and second_registered["path"] == second_repo, answer
          # The same path names nothing on `machine`, so its daemon refuses it.
          answer = call(json.dumps(routed(developer_id, 122, "repository/register", {"path": second_repo})))
          error = answer["payload"]["error"]
          assert error["code"] == -32002 and second_repo in error["message"], answer
          answer = call(json.dumps(routed(second_id, 123, "repository/list", {})))
          assert answer["payload"]["result"] == {"repositories": [second_registered]}, answer
          answer = call(json.dumps(routed(developer_id, 124, "repository/list", {})))
          assert second_registered["id"] not in [r["id"] for r in answer["payload"]["result"]["repositories"]], answer

      # One native connection carries the session and the landing on
      # `devhost`, since the daemon's notifications and requests arrive on it.
      machine.succeed(
          "mkfifo /tmp/second.in && : > /tmp/second.out"
          " && (sleep infinity > /tmp/second.in &)"
          " && (websocat ws://127.0.0.1:${toString port}/api/v1/ws --no-close"
          f" -H 'Authorization: Bearer {token}' < /tmp/second.in > /tmp/second.out 2>&1 &)"
      )

      def second_send(message):
          machine.succeed(f"printf '%s\n' '{json.dumps(message)}' > /tmp/second.in")

      def second_received(predicate, what, count=1):
          """The `count`th message on the native connection that `predicate` accepts, and every message so far."""
          messages = []
          for _ in range(900):
              lines = machine.succeed("cat /tmp/second.out").splitlines()
              messages = [json.loads(line) for line in lines if line.strip()]
              found = [m for m in messages if predicate(m)]
              if len(found) >= count:
                  return found[count - 1], messages
              machine.sleep(1)
          raise AssertionError(f"no {what} in {messages}")

      def second_task(request_id):
          """A task for the daemon on `devhost`, moved to `preparing` and given a workspace."""
          answer = call(coordinator("task/create", request_id, {"daemon": second_id, "repository": second_registered["id"], "agent": "fake"}))
          task_id = answer["payload"]["result"]["id"]
          answer = call(coordinator("task/update", request_id + 1, {"task": task_id, "state": "preparing"}))
          assert answer["payload"]["result"]["state"] == "preparing", answer
          answer = call(json.dumps(routed(second_id, request_id + 4, "workspace/create", {"task": task_id, "repository": second_registered["id"]})))
          return task_id, answer["payload"]["result"]

      def second_state(request_id, task_id):
          answer = call(coordinator("task/list", request_id, {}))
          return {t["id"]: t["state"] for t in answer["payload"]["result"]["tasks"]}[task_id]

      with subtest("a fake-agent session runs on the second daemon and its messages name that daemon"):
          talk_task, created = second_task(130)
          assert created["path"] == f"${daemonState}/workspaces/{talk_task}", created
          rows = machine.succeed(
              "sqlite3 -readonly /var/lib/private/angelia-coordinator/coordinator.db"
              f" \"SELECT daemon_id FROM tasks WHERE id = '{talk_task}'\""
          ).strip()
          assert rows == second_id, rows

          prompts = ["What does this repository do?", "Thanks."]
          for number, prompt in enumerate(prompts, 1):
              request_id = 135 + number
              second_send(routed(second_id, request_id, "turn/start", {"text": prompt, "agent": "claude"}, thread=talk_task))
              started, _ = second_received(lambda m: m["payload"].get("id") == request_id, "answer to turn/start")
              assert started["routing"]["daemon"] == second_id, started
              completed, messages = second_received(
                  lambda m: m["routing"]["kind"] == "turn/completed", "turn/completed", number
              )
              turn = completed["payload"]["params"]["turn"]
              assert turn["id"] == started["payload"]["result"]["turn"] and turn["status"] == "completed", completed

          # The coordinator names the daemon that sent each message of the thread.
          threaded = [m for m in messages if m["routing"].get("thread") == talk_task]
          assert threaded and all(m["routing"]["daemon"] == second_id for m in threaded), threaded
          deltas = [m["payload"]["params"]["text"] for m in threaded if m["routing"]["kind"] == "item/delta"]
          assert deltas == ["The user wants a summary. ", "The README describes it.", "It is a demo ", "service.", "You are welcome."], deltas

          answer = call(json.dumps(routed(second_id, 138, "thread/read", thread=talk_task)))
          turns = answer["payload"]["result"]["turns"]
          assert [t["status"] for t in turns] == ["completed", "completed"], answer
          assert [item["content"]["type"] for item in turns[0]["items"]] == ["user_message", "thinking", "agent_message"], answer
          # The daemon on `machine` holds no thread of that task.
          answer = call(json.dumps(routed(developer_id, 139, "thread/read", thread=talk_task)))
          assert answer["payload"]["result"] == {"id": talk_task, "turns": []}, answer
          # The daemon reports `review` at the end of each turn.
          assert second_state(140, talk_task) == "review"

      with subtest("a landing from the second daemon fast-forwards its bare remote"):
          import base64

          gpg = '${testTools}/bin/gpg --homedir /root/second-signer --batch --pinentry-mode loopback --passphrase ""'
          machine.succeed("install -d -m 0700 /root/second-signer")
          machine.succeed(f"{gpg} --quick-gen-key 'Second <second@example.com>' ed25519 sign never")
          listed = machine.succeed(f"{gpg} --with-colons --list-keys")
          fingerprint = next(line.split(":")[9] for line in listed.splitlines() if line.startswith("fpr:"))
          # The public key travels to `devhost`, whose daemon's signers file lists it.
          exported = machine.succeed(f"{gpg} --armor --export | base64 -w0").strip()
          devhost.succeed(f"echo {exported} | base64 -d > ${signersFile} && chmod 0644 ${signersFile}")

          # The daemon reports `running` and `review` for the one turn of
          # the task, since a client makes no move past `preparing`.
          land_task, created = second_task(150)
          second_send(routed(second_id, 152, "turn/start", {"text": "What does this repository do?", "agent": "claude"}, thread=land_task))
          second_received(
              lambda m: m["routing"]["kind"] == "turn/completed" and m["routing"].get("thread") == land_task,
              "turn/completed",
          )
          for _ in range(120):
              if second_state(153, land_task) == "review":
                  break
              machine.sleep(1)
          assert second_state(153, land_task) == "review"
          second_base = created["base"]
          second_as_daemon(created["path"], "sh -c 'echo two > README'")
          answer = call(json.dumps(routed(second_id, 155, "workspace/diff", {"task": land_task})))
          tree = answer["payload"]["result"]["tree"]

          person = {"name": "Second", "email": "second@example.com", "seconds": 1798000000, "offset": 0}
          second_send(routed(second_id, 156, "landing/start", {
              "task": land_task, "tree": tree, "target": "refs/heads/main", "parent": second_base,
              "author": person, "committer": person, "message": "Land the task.\n",
          }))
          started, _ = second_received(lambda m: m["payload"].get("id") == 156, "answer to landing/start")
          binding = started["payload"]["result"]
          signing, _ = second_received(
              lambda m: m["routing"]["kind"] == "signing/request" and m["payload"].get("id") == binding["nonce"],
              "signing/request",
          )
          assert signing["routing"]["daemon"] == second_id, signing
          encoded = base64.b64encode(signing["payload"]["params"]["payload"].encode()).decode()
          machine.succeed(f"echo {encoded} | base64 -d > /root/second-payload")
          signature = machine.succeed(f"{gpg} --armor --detach-sign --output - /root/second-payload")
          second_send({
              "version": 1,
              "routing": {"tenant": "default", "daemon": second_id, "kind": "signing/request", "request": binding["nonce"]},
              "payload": {"jsonrpc": "2.0", "id": binding["nonce"], "result": {"binding": binding, "signature": signature}},
          })

          devhost.wait_until_succeeds(
              f"journalctl -u {daemon_unit} -o cat | grep -qF 'Landed task {land_task} as '",
              timeout=600,
          )
          remote_git = f"${testTools}/bin/git -c safe.directory='*' -C {second_remote}"
          landed = devhost.succeed(f"{remote_git} rev-parse refs/heads/main").strip()
          assert landed != second_base, landed
          assert devhost.succeed(f"{remote_git} rev-parse {landed}^").strip() == second_base, landed
          assert devhost.succeed(f"{remote_git} rev-parse refs/heads/angelia/{land_task}").strip() == landed
          commit = devhost.succeed(f"{remote_git} cat-file commit {landed}")
          assert "\ngpgsig -----BEGIN PGP SIGNATURE-----" in commit, commit
          # The landing touched no remote on `machine`.
          machine.fail(f"test -e {second_remote}/refs/heads/angelia/{land_task}")

          for _ in range(120):
              if second_state(157, land_task) == "landed":
                  break
              machine.sleep(1)
          assert second_state(158, land_task) == "landed"
          audited = machine.succeed(
              "sqlite3 -readonly /var/lib/private/angelia-coordinator/coordinator.db"
              " \"SELECT actor_kind, daemon_id, landing_repository, landing_target, landing_commit, landing_signer"
              f" FROM audit_events WHERE action = 'landed' AND subject_kind = 'task' AND subject_id = '{land_task}'\""
          ).strip()
          assert audited == f"daemon|{second_id}|{second_registered['id']}|refs/heads/main|{landed}|{fingerprint}", audited
          machine.succeed("pkill -x -f 'sleep infinity' || true ; pkill -x websocat || true ; rm -f /tmp/second.in")

      with subtest("a stopped second daemon is unavailable while the first still answers"):
          devhost.succeed(f"systemctl stop {daemon_unit}")
          for _ in range(60):
              answer = call(json.dumps(routed(second_id, 160, "thread/read", thread="th-second")))
              if "error" in answer["payload"]:
                  break
              machine.sleep(1)
          assert answer["payload"]["error"]["code"] == -32001, answer
          answer = call(json.dumps(routed(developer_id, 161, "thread/read", thread="th-1")))
          assert answer["routing"]["daemon"] == developer_id, answer
          assert answer["payload"]["result"] == {"id": "th-1", "turns": []}, answer
    '';
}
