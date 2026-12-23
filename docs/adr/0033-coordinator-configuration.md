# 0033. Coordinator configuration

- Status: Accepted
- Date: 2026-12-22

## Context

[ADR 0010](0010-coordinator-storage.md), [ADR 0012](0012-secrets-through-nix.md) and [ADR 0014](0014-observability-and-audit.md) name coordinator options such as `stateDir`, `database.url`, `database.passwordFile` and the OTLP exporter, but none of them fixes the file format, how the environment overrides the file, what a systemd credential is called, or how traces leave the process. ADR 0031 has the coordinator read its state directory from `STATE_DIRECTORY` and its web client from `ANGELIA_WEB_DIR`. The NixOS module, the OCI image and a developer shell all have to configure the same program the same way.

## Decision

The coordinator reads one TOML file named by `--config`. Its keys are the camelCase names of the module options, so `database.passwordFile` in the module is `passwordFile` under `[database]` in the file, and the module can render the file with `pkgs.formats.toml`. The file is loaded with `figment`, which merges layers and names the key and the file or variable that set a bad value in each error. An unknown key is an error, so a misspelled option fails at start.

Each key can be overridden by an environment variable. The name is `ANGELIA_COORDINATOR_` followed by each level of the key in SCREAMING_SNAKE_CASE, with `__` between levels, so `database.passwordFile` is `ANGELIA_COORDINATOR_DATABASE__PASSWORD_FILE`. An empty variable counts as unset. Precedence runs from built-in defaults, to `STATE_DIRECTORY` and `ANGELIA_WEB_DIR`, to the file, to `ANGELIA_COORDINATOR_*` variables. When `STATE_DIRECTORY` lists several directories, the first is used.

Every path in the configuration is absolute. A relative `*File` path is rejected without echoing it, since a secret pasted in place of a path would otherwise reach the log.

Each secret has a name that is its option without the `File` suffix, such as `database.password`, `bootstrapToken` and `tls.key`. That name is also its systemd credential in `$CREDENTIALS_DIRECTORY`. The credential is read first and the `*File` path second, because under `LoadCredential` the service may not be allowed to read the original path. Setting a secret's own key in the file or the environment is rejected with an error that names where it was set. A password inside `database.url` is rejected the same way, and a `*File` path inside `/nix/store` is rejected at start as well as by the module assertion.

`database.url` accepts only the `postgres` and `postgresql` schemes. SQLite is chosen by leaving it unset.

OTLP export uses OTLP over HTTP with protobuf bodies. `otlp.endpoint` is the collector base URL, and spans go to `<endpoint>/v1/traces`. Only `http` endpoints are accepted until the coordinator settles on a rustls crypto provider, since the default provider for `reqwest` pulls a license outside [ADR 0002](0002-license-split.md). The exporter sits behind the `otlp` cargo feature, which is on by default, so the release build exports when the endpoint is set. The OpenTelemetry layer is installed even with export off, so each span has a trace context and an RPC can carry it on to a process that does export. Envelopes carry the W3C `traceparent` string and not `tracestate`.

Logs go to stderr through the `tracing-subscriber` fmt layer. `log.filter` is an `EnvFilter` directive with a default of `info`, and `RUST_LOG` is not read, so the configuration is the one place a filter is set. `log.format` is `text` or `json`.

The default listen address is `127.0.0.1:8470`.

## Consequences

The NixOS module maps its options to the file one to one, and the same file works under launchd or a shell with `ANGELIA_COORDINATOR_*` variables for local changes. A secret has one name across the credential, the error messages and the redacted log line. An operator who sends traces to a remote collector over TLS runs a local collector until the crypto provider is chosen. Each new secret is added to the list the literal-value check walks, and each new key is added to the typed settings, since unknown keys fail.
