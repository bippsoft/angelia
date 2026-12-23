# 0031. Coordinator package and OCI image

- Status: Accepted
- Date: 2026-12-22
- Amended: 2026-12-23, CA bundle added to the image under ADR 0034
- Amended: 2026-12-23, port 8470 exposed under ADR 0043

## Context

[ADR 0027](0027-installer-tiers.md) runs the programs through `nix run` and the Nix modules, and [ADR 0006](0006-platform-targets.md) names Linux and the OCI image as the production targets for the coordinator. The coordinator serves the web client, so its package has to carry the web build and the program has to find it at run time. The coordinator keeps its SQLite database under a state directory, as [ADR 0010](0010-coordinator-storage.md) sets out, and an image needs a fixed place for that directory. The coordinator has no listener yet, and no ADR fixes its port.

## Decision

The flake exports `daemon`, `coordinator` and `cli` as packages and apps, and `default` is the CLI. `angelia-coordinator-unwrapped` is the crane build of the binary. `angelia-coordinator` and `coordinator` wrap it with `makeBinaryWrapper` and copy the web build to `share/angelia/web` in the same output.

- **Web client.** The wrapper sets `ANGELIA_WEB_DIR` to the bundled `share/angelia/web` unless the environment already sets it. The coordinator serves the web client from `ANGELIA_WEB_DIR`, so a development build can point it at another directory.
- **State directory.** The coordinator reads its state directory from `STATE_DIRECTORY`, the variable systemd sets for `StateDirectory=`. The NixOS module, a launchd agent and the image then reach the same code path.
- **Image.** `coordinator-image` is built with `dockerTools.buildLayeredImage` on Linux only. Its entrypoint is the wrapped coordinator. It runs as user and group `10001`, named `angelia` in `/etc/passwd`, and contains no shell. It carries the `cacert` bundle and sets `SSL_CERT_FILE` to it, since the OTLP exporter of [ADR 0034](0034-rustls-crypto-provider.md) needs CA certificates on Linux.
- **Volume.** `/var/lib/angelia-coordinator` is the only volume, owned by `10001` with mode `0700`, and the image sets `STATE_DIRECTORY` to it.
- **Secrets.** The image carries no secret and no secret variable. Secrets are mounted as files and named by the `*File` settings of [ADR 0012](0012-secrets-through-nix.md).
- **Ports.** The image exposes `8470/tcp`, the port of the client server in [ADR 0043](0043-client-server-and-websocket-transport.md), and sets `ANGELIA_COORDINATOR_LISTEN_ADDRESS` to `0.0.0.0:8470`. The coordinator's default of `127.0.0.1:8470` would listen on the container's own loopback, which nothing outside the container reaches.

The image tag is the hash Nix derives for it, since [ADR 0030](0030-prerelease-without-versioning.md) cuts no versions.

## Consequences

`nix run .#coordinator` and the image start the same wrapped program with the same web build. A fresh named volume inherits the ownership of the image directory, so the non-root user can write to it without an init step. A bind mount from the host must be writable by uid `10001`. The image has no shell, so debugging happens from a sidecar or with `docker cp`. A deployment publishes the port with `-p 8470:8470` or its orchestrator's equivalent, and it sets `tls.certificate` and `tls.keyFile` or puts a reverse proxy in front, since the image serves plain HTTP by default.
