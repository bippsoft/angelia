# 0027. Installer tiers

- Status: Accepted
- Date: 2026-12-19

## Context

Angelia is Nix-native, and it must serve users from those who have never installed Nix to those who manage every host declaratively. Each audience expects a different entry point, while all of them should end up running the same packages and the same configuration logic.

## Decision

There are three installer tiers, and all three share one set of Nix modules.

1. **Tier 3, power users.** NixOS, nix-darwin and Home Manager modules expose `services.angelia-daemon` and `services.angelia-coordinator` with typed options. Secrets follow [ADR 0012](0012-secrets-through-nix.md).
2. **Tier 2, Nix users.** `nix profile install` and `nix run github:bippsoft/angelia#daemon`, and the matching coordinator output, run the packages without a module.
3. **Tier 1, new users.** A `curl | sh` installer installs Nix through the upstream installer when it is missing, installs Angelia, registers a systemd user unit on Linux or a launchd agent on macOS, and finishes with daemon enrollment.

We build from tier 3 back to tier 1. Tier 3 ships in M1 with the first slice. Tiers 2 and 1 ship in M6, in that order.

## Consequences

The first users must run NixOS, nix-darwin or Home Manager. Tier 2 falls out of the flake outputs with little extra work. Tier 1 is the most OS-specific and the largest support burden, so it comes last, after the modules it wraps have settled. Because tier 1 uses the upstream Nix installer, its uninstall and upgrade behaviour follows upstream.
