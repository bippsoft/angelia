# 0012. Secrets through Nix

- Status: Accepted
- Date: 2026-12-19

## Context

The daemon and coordinator are configured through NixOS, nix-darwin and Home Manager modules, as [ADR 0027](0027-installer-tiers.md) sets out. Any value written into a module option is copied into the Nix store, which is world-readable on the host and is often pushed to a binary cache. A secret placed in an ordinary option is therefore published. Users already manage secrets with sops-nix, agenix or systemd credentials, and the modules have to work with all three.

## Decision

Every secret is declared as a file path option whose name ends in `File`. Examples are `apiKeyFile`, `oidc.clientSecretFile`, `database.passwordFile` and `joinTokenFile`, the daemon option of [ADR 0045](0045-daemon-enrollment-and-join-tokens.md). No module option accepts a secret value directly.

The services read each file at start. On NixOS the modules pass the files through systemd `LoadCredential`, and the programs read them from `$CREDENTIALS_DIRECTORY`. Outside systemd, each `*File` setting can also be given as an environment variable holding a path, so the programs behave the same under launchd or a shell.

Module assertions reject a `*File` option whose value is a path inside `/nix/store`, since that path means the secret was evaluated into the store.

## Consequences

The same module configuration works with sops-nix, agenix and plain files placed by other means, because each produces a path at run time. A secret is never part of a derivation, so building or caching a configuration does not expose it. Rotating a secret means replacing the file and restarting the service, without a rebuild. The programs carry one small loader that resolves a secret from `$CREDENTIALS_DIRECTORY` or from a path, and every secret in the codebase goes through it.
