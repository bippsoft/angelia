# 0036. NixOS modules

- Status: Accepted
- Date: 2026-12-23
- Amended: 2026-12-23, the coordinator serves and the VM test waits for its port under ADR 0043
- Amended: 2026-12-23, the VM test keeps the daemon connected across a coordinator restart under ADR 0047

## Context

[ADR 0027](0027-installer-tiers.md) ships `services.angelia-coordinator` and `services.angelia-daemon` as NixOS modules in M1. [ADR 0012](0012-secrets-through-nix.md) takes secrets only as `*File` options passed through `LoadCredential`, and [ADR 0033](0033-coordinator-configuration.md) fixes the coordinator's TOML keys and credential names. None of them says how the options are laid out, which user each unit runs as, how far each unit is hardened, or where the VM tests run. Two facts from CI bear on the last question. The `ubuntu-24.04-arm` runners have no `/dev/kvm`, and every path whose closure holds `angelia-daemon-tools` holds the unfree `claude` binary, which [ADR 0032](0032-agent-binaries-from-llm-agents-nix.md) keeps out of the project's Cachix cache by name.

## Decision

The flake exports `nixosModules.angelia-coordinator` and `nixosModules.angelia-daemon`. Each takes its default packages from the flake for the host's system through `moduleWithSystem`.

- **Settings.** `services.angelia-coordinator.settings` is a freeform submodule rendered with `pkgs.formats.toml`, and each key the coordinator reads today is a typed option inside it, following nixpkgs RFC 42. An option left at `null` is omitted from the file, so the coordinator's own default applies and is defined in one place. A key without an option passes through, and the coordinator rejects it when it does not know it.
- **Secrets.** Each `*File` option is a string holding an absolute path. A string rather than a Nix path keeps a path literal from copying the secret into the store. The module passes each one through `LoadCredential` under its credential name from ADR 0033 and also writes the path into the file, where the coordinator checks it and then reads the credential first. Assertions reject a `*File` path under the store directory, a literal secret key such as `database.password`, and a password inside `database.url`, since each of those would write the secret into the store.
- **Coordinator unit.** The unit runs under `DynamicUser` with a `StateDirectory`, which systemd exports as `STATE_DIRECTORY` per [ADR 0031](0031-coordinator-package-and-oci-image.md). `stateDir` must sit under `/var/lib`, and the unit names that directory. The unit drops every capability, filters system calls to `@system-service` without `@privileged` and `@resources`, and denies writable executable memory, new namespaces and address families other than IPv4, IPv6 and Unix sockets.
- **Daemon unit.** The daemon runs as a dedicated system user, `angelia-daemon` by default, whose home is its state directory, since agents keep configuration and git credentials there across restarts ([ADR 0022](0022-git-credentials-on-the-daemon.md)). `toolsPackage` defaults to `daemon-tools` and is put on the unit's `PATH`. The unit keeps the hardening that agents survive and leaves out `MemoryDenyWriteExecute`, `RestrictNamespaces`, `PrivateUsers` and a system call filter. The first stops the JIT in `claude` and Node, and the other three stop the bubblewrap wrapper of ADR 0032. The sandbox tiers of M3 revisit this set. The daemon module has no `settings` until the daemon reads a configuration file, and that issue adds it in the coordinator's shape.
- **Unit shape.** Both units are `Type=exec` with `Restart=on-failure`, which is the shape of a long-running server. The coordinator serves clients until SIGTERM, after which it exits 0, so a stop or restart is not counted as a failure. The daemon still exits 0 once started, which leaves its unit inactive with a successful result and does not restart it.
- **VM tests.** `checks.nixos-modules` is defined on both Linux systems, and `checks.nixos-module-assertions` evaluates host configurations and fails evaluation when an assertion does not fire as expected. The VM test stands in a `jj` and `git` environment for `daemon-tools`, so its closure holds no `claude` binary and no new path needs the Cachix filter. CI runs the VM tests in the `x86_64-linux` job, where `cachix/install-nix-action` opens `/dev/kvm` to the build users. The `aarch64-linux` job runs `nix flake check --no-build` and then builds every check that does not require `kvm`.

## Consequences

A host configures the coordinator with the same camelCase keys as the TOML file, and a new coordinator key needs a typed option only to get type checking and documentation. A secret reaches the unit through sops-nix, agenix or any other tool that places a file at run time, and a secret placed in the store fails evaluation before anything is built.

The VM test waits for the coordinator unit to be active and for port 8470 to open, then logs in, upgrades to WebSocket and checks that an upgrade without a session is refused, under [ADR 0043](0043-client-server-and-websocket-transport.md). It waits for the daemon to connect, checks that the daemon listens on no port, restarts the coordinator and waits for the same daemon process to connect again, under [ADR 0047](0047-daemon-dial-out-and-reconnect.md).

The `aarch64-linux` CI job no longer runs `nix flake check` alone, so a check there that needs KVM is skipped without failing. When the arm64 runners gain KVM, the job returns to `nix flake check -L`. The VM tests do not run the default `daemon-tools`, which `checks.daemon-tools` covers on its own. A future VM test that does run it must name each path in its closure to match the Cachix filter, or keep its closure free of `claude` the same way.
