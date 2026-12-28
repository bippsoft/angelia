# What the nix-darwin and Home Manager modules share when they run the
# coordinator and the daemon as the user's own services, per ADR 0041.
{ lib }:
let
  # The status `angelia-daemon` exits with when the coordinator refuses its
  # join token or daemon token or revokes it while connected, as in
  # `daemon.nix`. Retrying cannot help.
  daemonRefusedStatus = 2;
in
{
  inherit daemonRefusedStatus;

  # The home of nix-darwin's `system.primaryUser`, with the fallback nix-darwin
  # uses. Without a primary user, nix-darwin's assertion on
  # `launchd.user.agents` reports the problem.
  primaryUserHome =
    config:
    let
      name = config.system.primaryUser;
      declared = if name == null then null else config.users.users.${name}.home or null;
    in
    if name == null then
      "/var/empty"
    else if declared == null then
      "/Users/${name}"
    else
      declared;

  # Neither launchd nor these modules copy the secret, so the coordinator opens
  # the `*File` path itself.
  launchdSecretNote = "The coordinator reads the file at start, so the user the agent runs as must be able to read it.";

  stateDirDescription = ''
    Directory holding the SQLite database. The coordinator creates it with
    mode `0700` when it is missing. It belongs on a persistent local disk
    whose fsync reaches the disk, since a network filesystem breaks WAL mode
    and a tmpfs empties on reboot.
  '';

  # The keys both launchd agents carry. `KeepAlive` with `SuccessfulExit`
  # false starts the job again after a failed exit only, which is what
  # `Restart=on-failure` does under systemd, and `ThrottleInterval` matches
  # `RestartSec`. launchd discards output without a log path.
  launchdJob =
    { name, home }:
    {
      RunAtLoad = true;
      KeepAlive.SuccessfulExit = false;
      ThrottleInterval = 5;
      StandardOutPath = lib.mkDefault "${home}/Library/Logs/${name}.log";
      StandardErrorPath = lib.mkDefault "${home}/Library/Logs/${name}.log";
    };

  # `umask 0077` for the coordinator's database, in the decimal form a
  # property list holds.
  coordinatorUmask = 63;

  # `angelia-coordinator owner bootstrap` with the module's configuration. It
  # runs as the user the agent runs as, so it reads `bootstrapTokenFile` from
  # its path, and on Linux it needs no credential from the unit.
  ownerBootstrap =
    pkgs: cfg:
    pkgs.writeShellApplication {
      name = "angelia-coordinator-owner-bootstrap";
      text = ''
        exec ${lib.getExe cfg.package} --config ${cfg.configFile} owner bootstrap "$@"
      '';
    };

  # Where the user's own daemon keeps its token under ADR 0045. The daemon
  # creates the directory with mode `0700` when it is missing.
  daemonStateDir =
    {
      home,
      isDarwin,
      stateHome ? null,
    }:
    if isDarwin then
      "${home}/Library/Application Support/angelia-daemon"
    else
      "${stateHome}/angelia-daemon";

  # `angelia-daemon run` as an argument list, with `launcher` as the
  # program. Under launchd no credential reaches the daemon, so
  # `readJoinTokenFile` passes `joinTokenFile` as `--join-token-file` and
  # `githubTokenFile` as `--github-token-file`. Under systemd the unit loads
  # them as the credentials `joinToken` and `githubToken`.
  daemonRunArgs =
    {
      cfg,
      launcher,
      stateDir,
      readJoinTokenFile,
    }:
    [
      launcher
      "run"
      "--coordinator"
      cfg.coordinatorUrl
      "--state-dir"
      stateDir
    ]
    ++ lib.optionals (cfg.name != null) [
      "--name"
      cfg.name
    ]
    ++ lib.optionals (readJoinTokenFile && cfg.joinTokenFile != null) [
      "--join-token-file"
      cfg.joinTokenFile
    ]
    ++ lib.optionals (readJoinTokenFile && cfg.githubTokenFile != null) [
      "--github-token-file"
      cfg.githubTokenFile
    ]
    ++ lib.optionals (cfg.signersFile != null) [
      "--signers-file"
      "${cfg.signersFile}"
    ];

  # A launchd program running `args`. `KeepAlive.SuccessfulExit` false starts
  # the job again after any failed exit, and launchd has no counterpart of
  # `RestartPreventExitStatus`, so the script ends a refusal with status 0
  # and the job stays stopped. The refusal stays in the log. A stop by
  # launchd sends SIGTERM, and the daemon exits 0 after closing its
  # connection.
  launchdRun =
    pkgs: args:
    pkgs.writeShellApplication {
      name = "angelia-daemon-run";
      text = ''
        status=0
        ${lib.escapeShellArgs args} || status=$?
        if [ "$status" -eq ${toString daemonRefusedStatus} ]; then
          exit 0
        fi
        exit "$status"
      '';
    };

  # The daemon with `toolsPackage` put first on the `PATH` it inherits, so the
  # pinned tools win and the user's own commands stay reachable. Agents start
  # only from the `bin` of `toolsPackage`, under ADR 0065.
  daemonLauncher =
    pkgs: cfg:
    pkgs.runCommand "angelia-daemon-launcher"
      {
        nativeBuildInputs = [ pkgs.makeBinaryWrapper ];
        meta.mainProgram = "angelia-daemon";
      }
      ''
        makeBinaryWrapper ${lib.getExe cfg.package} $out/bin/angelia-daemon \
          --prefix PATH : ${cfg.toolsPackage}/bin \
          --set ANGELIA_DAEMON_AGENT_DIR ${cfg.toolsPackage}/bin
      '';
}
