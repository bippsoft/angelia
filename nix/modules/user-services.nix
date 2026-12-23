# What the nix-darwin and Home Manager modules share when they run the
# coordinator and the daemon as the user's own services, per ADR 0041.
{ lib }:
{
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
    mode `0700` when it is missing.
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

  # The daemon with `toolsPackage` put first on the `PATH` it inherits, so the
  # pinned tools win and the user's own commands stay reachable.
  daemonLauncher =
    pkgs: cfg:
    pkgs.runCommand "angelia-daemon-launcher"
      {
        nativeBuildInputs = [ pkgs.makeBinaryWrapper ];
        meta.mainProgram = "angelia-daemon";
      }
      ''
        makeBinaryWrapper ${lib.getExe cfg.package} $out/bin/angelia-daemon \
          --prefix PATH : ${cfg.toolsPackage}/bin
      '';
}
