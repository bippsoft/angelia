# The `services.angelia-daemon` options the NixOS, nix-darwin and Home Manager
# modules share, per ADR 0036 and ADR 0041. The NixOS module adds the
# dedicated user and state directory, which a user's own agent does not have.
{ lib, ... }:
let
  inherit (lib) mkOption types;
in
{
  options.services.angelia-daemon = {
    enable = lib.mkEnableOption "angelia-daemon, which hosts agent sessions on a development host";

    package = mkOption {
      type = types.package;
      defaultText = lib.literalExpression "angelia.packages.\${system}.angelia-daemon";
      description = "The daemon package.";
    };

    toolsPackage = mkOption {
      type = types.package;
      defaultText = lib.literalExpression "angelia.packages.\${system}.daemon-tools";
      description = ''
        The `claude`, `codex`, `jj` and `git` binaries the daemon runs, put
        first on its `PATH`. The default holds the unfree `claude` binary of
        ADR 0032.
      '';
    };
  };
}
