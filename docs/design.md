# Angelia design

- Status: Agreed, prerelease
- Date: 2026-12-19

Angelia is a Nix-native environment for agentic software development. Coding agents such as Claude Code and Codex work on development hosts in isolated, reproducible workspaces, and their work reaches a protected branch only after a human has reviewed it and signed the exact commit with their own OpenPGP key. This document records the agreed plan. Each decision in it has an architecture decision record in [`docs/adr/`](adr/), and the records carry the reasoning and the facts behind each choice.

## Product statements

1. **Nix drives the environment.** Toolchains, agent versions, agent configuration and deployment are declared in Nix. Every task runs in an environment that was built before the agent started.
2. **Three programs make one system.** `angelia-daemon` runs on development hosts. `angelia-coordinator` runs on a coordination server, container or VM, and can share a machine with the other two. The client is the web UI, the Angelia desktop app, the Angelia mobile app and the `angelia` CLI.
3. **One coordinator joins one or many daemons** into a single development experience, and later federates daemons owned by different tenants.
4. **Several vendors' agents are supported.** Claude Code and Codex come first, and ACP covers the remaining agents.
5. **Landing is a cryptographic act.** The desktop and mobile apps review and sign commits with a stored key or a YubiKey. A landing is a fast-forward push of a commit Angelia built and the user signed.
6. **Identity is OIDC,** in single-tenant and multi-tenant deployments.

## System overview

The daemon dials out to the coordinator over one WebSocket connection, so development hosts open no inbound ports. It dials again with jittered backoff after a lost connection, and any coordinator replica accepts it, since its token is checked against the shared database ([ADR 0047](adr/0047-daemon-dial-out-and-reconnect.md)). Clients also connect to the coordinator, which routes traffic between clients and daemons. It routes each message by its routing metadata alone, and it answers with error -32001 for a daemon that is not connected to the replica the client reached ([ADR 0051](adr/0051-routing-between-clients-and-daemons.md)). A client logs in over HTTP and opens a WebSocket on port 8470 with its session token ([ADR 0043](adr/0043-client-server-and-websocket-transport.md)). The owner logs in with a password or, once `webauthn.rpId` names the relying party, with a passkey that requires user verification ([ADR 0050](adr/0050-passkeys-for-the-owner.md)). A reverse proxy in front of the coordinator is optional and handles TLS, mTLS and load balancing.

The coordinator is the source of truth for users, tenants, tasks, approval rules and the audit log. The daemon is the source of truth for workspace state, which covers repositories, workspaces, environments and agent processes. A client registers a repository on a daemon by its path, and the daemon keeps the registry in its state directory and refuses a jj repository that is not colocated with git ([ADR 0055](adr/0055-repository-registration-and-version-control-detection.md)). Each daemon belongs to exactly one tenant.

All three programs speak one protocol, JSON-RPC 2.0 over WebSocket. Its types are defined in Rust in `angelia-protocol`, and the JSON Schema and TypeScript types are generated from them. Sessions follow a Thread, Turn and Item model, and approvals are requests that the daemon initiates towards the client. Every message is an envelope whose routing metadata is separate from its payload, so end-to-end encryption between client and daemon can wrap the payload later without changing the protocol ([ADR 0008](adr/0008-wire-protocol.md), [ADR 0013](adr/0013-transport-security-and-end-to-end-encryption.md)).

### Lifecycle of a task

1. A user creates a task in a client, naming a repository, an agent and a prompt.
2. The coordinator records the task and forwards it to the daemon that holds the repository. The task's state moves only along the coordinator's transition table, and each change reaches the clients that subscribed to task changes. A client starts the preparation, records the workspace and archives a task, and the task's daemon makes every other move ([ADR 0054](adr/0054-tasks-and-their-lifecycle.md)).
3. The daemon creates a workspace. A jj repository gets a colocated `jj workspace add --colocate`, which is also a git worktree. A git repository gets a `git worktree`. jj is the default ([ADR 0017](adr/0017-jj-default-version-control.md)). Each workspace lives at `workspaces/<task>` in the daemon's state directory, records the commit it started from as the task base, and keeps intermediate commits unsigned. Its removal refuses changes since the base unless the client forces it, and a forced removal of a git workspace first keeps the agent's files and commits in `refs/angelia/removed/<task>` ([ADR 0057](adr/0057-task-workspaces.md)).
4. The daemon resolves and builds the environment, in order from an approved `.envrc`, the flake `devShell`, `devenv.nix`, or a generated fallback flake ([ADR 0018](adr/0018-task-environments.md)). The daemon stores the approved SHA-256 hashes of `.envrc` per repository, refuses any other content with an approval request that shows the file, and loads an approved one through `direnv export json` ([ADR 0061](adr/0061-envrc-approval-and-loading.md)). Without an `.envrc` it builds the flake devShell the repository's registration names, or `default`. It caches each shell under a key over `flake.lock` and the tracked `.nix` files, never writes `flake.lock`, and reports build progress, failures, cache hits and lock drift to clients ([ADR 0062](adr/0062-flake-devshell-environments.md)). A workspace with none of the three gets a flake the daemon generates in its state directory from the repository's `packages`, with the daemon's own pinned nixpkgs as its one input, so it builds offline. Before any source the daemon clears the write bits of `flake.nix` and `flake.lock` in the workspace ([ADR 0066](adr/0066-generated-fallback-flakes.md)).
5. The daemon starts the agent inside that environment through its structured protocol and streams Items to the coordinator. It runs `claude` or `codex` from its own tools package in the workspace, refuses every flag that skips permissions, reports the process to clients with `agent/status`, and reports the task to the coordinator with `task/report`, which moves it to `running` at the start and to `review` once the agent exits. The first `turn/start` names the task's agent, the daemon keeps the thread in memory, and every client of the tenant receives its turns, its items and its requests ([ADR 0070](adr/0070-claude-code-sessions.md)). An archive stops the agent through `task/archived`, and a shutdown of the daemon stops every agent first ([ADR 0065](adr/0065-agent-process-supervision.md)).
6. Tool approvals arrive in the client as an approval dock. Approval rules stored in the coordinator can answer them, and every automatic answer is audited ([ADR 0019](adr/0019-agent-permissions-and-approval-rules.md)). Before each prompt the daemon asks the coordinator for a matching rule, and the coordinator writes the audit event before it returns one. A rule covers a call, a file or a directory, in its task or, when remembered, in the tasks of its user in the same repository, and a rule that rejects wins. Clients list and revoke rules with `rule/list` and `rule/revoke` ([ADR 0081](adr/0081-approval-rules-on-the-coordinator.md)). The daemon takes the first answer with a result to an approval or a question, and an error answer from a client without a handler leaves the request waiting. A client that reads a thread receives each request of it that still waits ([ADR 0089](adr/0089-delivery-of-approvals-and-questions.md)).
7. The user reviews the diff, batches inline comments back to the agent, and repeats until the change is ready. The daemon serves the diff in pages against the task base, compared with the git tree that landing commits, with renames, binary files, whitespace options and line counts for each file ([ADR 0063](adr/0063-workspace-diffs.md)). The daemon keeps the draft comments of each task in its state directory under a revision that refuses a stale save, and a submit renders them with an optional message into one prompt that starts a turn of either agent ([ADR 0075](adr/0075-review-comments.md)).
8. The user starts a landing from the review view, and the flow below runs.

### Landing

The daemon builds the final commit itself, so the signed bytes are produced in one place under Angelia's control whichever VCS the repository uses ([ADR 0020](adr/0020-landing-flow.md)). The review view's Land form, in the web client and the desktop app alike, reads the target and its tip on `origin` with `landing/target`, which fetches the tip when the repository lacks it. It shows the tree of the diff on screen, that tip as the parent, the author, the committer and the message before it sends them with `landing/start`. The committer starts from the identity the user entered last, and the form says that its email must be a user ID of the signing key ([ADR 0090](adr/0090-landing-target-and-the-land-form.md)).

1. The daemon squashes the task's changes onto the current target tip and builds the commit object with `gix-object`. The commit starts from the tree of the approved diff, and a path that the target also changed since the base refuses the landing until the workspace is reviewed again on the new tip. The payload is the commit without its signature header, which is `gpgsig` in a SHA-1 repository and `gpgsig-sha256` in a SHA-256 one ([ADR 0067](adr/0067-landing-commit.md)).
2. The client receives the raw payload and a readable rendering of target repository and branch, parents, tree, author, committer, message and the full diff. The client derives the rendering from the raw payload itself.
3. The user signs the exact payload bytes on their device. In M1 the desktop app signs through the local `gpg`. PC/SC signing on desktop and NFC or USB-C signing on mobile, all through `openpgp-card`, follow in M4 ([ADR 0021](adr/0021-signature-format-and-signers.md)).
4. The daemon inserts the signature header and verifies the signature with `gpgv` against the public keys of the file `signersFile` names, which the host's operator sets, so a signature from any other key is refused. It also refuses a commit whose committer email is not a user ID of the signing key, since GitHub would not mark that commit verified. It then writes the object ([ADR 0076](adr/0076-verified-landing-by-fast-forward.md)).
5. The daemon stops when `origin` no longer holds the expected parent on the target. Otherwise it pushes the commit to `angelia/<task>` with `git push --force-with-lease`, and for a remote on GitHub it opens a pull request so CI runs.
6. Once the required checks pass, the daemon fast-forwards the target branch to the same SHA with a lease on the parent, so a target that moved refuses the push, and GitHub marks the pull request merged. In a jj repository the daemon then runs `jj git import`. The task moves to `landed` once the target holds the commit, or back to `review` when the landing stops before that. A failed import only reaches the log, and the daemon runs it again before the next landing on the repository. A landing that stops, and a signing request whose answer was rejected or declined, report a stable code and a message. The coordinator keeps them on the task until the next landing starts, every client of the tenant receives them with the task, and the web client shows them on the task page ([ADR 0085](adr/0085-reasons-a-landing-stopped.md)). The daemon's report of `landed` names the repository, the target ref, the landed commit and the fingerprint of the key it verified, and the coordinator writes them as a `landed` audit event in the transaction of the move ([ADR 0054](adr/0054-tasks-and-their-lifecycle.md)).

The daemon reaches the forge through the `Forge` trait, which opens the pull request, reads the required checks of the target branch on the signed SHA and confirms the merge. GitHub is its one implementation in M1, called with the user's own token ([ADR 0023](adr/0023-forge-abstraction.md), [ADR 0052](adr/0052-forge-trait-and-github-client.md)).

Each signing request is bound to a nonce, the tenant, the repository, the target ref and the expected parent, so a replayed approval or a substituted payload fails. The daemon draws the nonce and accepts only the first answer to it with the binding unchanged. The coordinator passes the request to native clients alone, limits each daemon to five requests in five minutes, and writes each request, refusal and outcome to the audit log ([ADR 0072](adr/0072-bound-signing-requests.md)). Repositories are configured with a ruleset that requires signed commits and linear history, and [`docs/github/`](github/) ships a template for it ([ADR 0005](adr/0005-signed-fast-forward-landing-for-this-repository.md)).

### Agents

Claude Code runs as the unmodified `claude` binary in stream-json mode for users who log in with their own subscription, and permission prompts reach Angelia through an MCP tool the daemon hosts. One process holds the session across turns in `--permission-mode manual`, an interrupt ends the process, and the next turn resumes the session. The tool is served over a Unix socket that `angelia-daemon mcp-relay` connects `claude` to ([ADR 0070](adr/0070-claude-code-sessions.md)). The daemon answers each prompt within 24 hours, a minute inside the tool timeout it gives `claude`, and a prompt nobody answers stops the turn ([ADR 0074](adr/0074-permission-prompts-within-the-tool-timeout.md)). Users with an API key or gateway credential can use the ACP adapter instead, and the daemon refuses that path without such a credential ([ADR 0015](adr/0015-claude-code-integration.md)). Codex runs through its App Server over stdio, with Rust types generated from the schema of the version pinned in Nix ([ADR 0016](adr/0016-codex-integration.md), [ADR 0044](adr/0044-codex-app-server-code-generation.md)). One App Server serves every turn of a task in a thread started with approvals reviewed by the user and the `workspace-write` sandbox. Its approvals and questions reach the client as approval and ask requests, its file changes become diff items, and the adapter reports `review` at the end of each turn ([ADR 0071](adr/0071-codex-adapter.md)). `harness/list` reports each harness with the models and reasoning efforts that an App Server started for no task lists, and each Codex turn carries the model, effort and mode the task chose last. A Plan only turn runs under the `readOnly` sandbox, and the daemon declines its file changes without asking. It reports each denial with `approval/declined`, which the coordinator audits as `approval_rejected` with the daemon as the actor, while a user's answer arrives with `approval/report` and is audited with the user as the actor ([ADR 0080](adr/0080-harness-list-and-codex-turn-controls.md), [ADR 0081](adr/0081-approval-rules-on-the-coordinator.md)). Claude Code reports the four models of the pinned `claude` with the five levels of `--effort`. A turn that changes the model, level or mode restarts `claude` with `--resume`, and a Plan only turn runs with `--permission-mode plan` and without the file change tools. Its file changes are declined without asking, and a turn whose `init` line reports another mode is stopped ([ADR 0083](adr/0083-claude-code-turn-controls.md)). Other agents arrive through ACP in M2. Until a sandbox tier exists, agents run only in their default approval mode or in Plan only, which permits no edits, and YOLO modes require a sandbox ([ADR 0060](adr/0060-client-settings.md)).

## Repository layout

The repository is one monorepo ([ADR 0004](adr/0004-monorepo-layout.md)).

```
crates/       Cargo workspace, every crate named angelia-*
apps/         web, desktop (Tauri around web), mobile (from M4)
packages/     ui, protocol (generated TypeScript)
nix/          modules, packages
docs/         design.md, adr/, design/, github/
justfile      root recipes, delegating to justfiles in sub-trees
flake.nix     flake-parts, crane, treefmt-nix, git-hooks.nix
```

`nix flake check` runs clippy, `cargo nextest`, `cargo-deny`, the web typecheck, lint and unit tests, the Playwright browser tests, the codegen drift check, both storage backends, the NixOS VM tests and the nix-darwin and Home Manager module checks ([ADR 0041](adr/0041-nix-darwin-and-home-manager-modules.md)). CI runs the VM tests on `x86_64-linux` only, since the arm64 runners have no KVM ([ADR 0036](adr/0036-nixos-modules.md)). The `cargo-deny` advisories check needs the network, so CI runs it as a separate job on every pull request, every push to `main` and once a day. The coordinator crate is AGPL-3.0, and the daemon, client and protocol crates are Apache-2.0 ([ADR 0002](adr/0002-license-split.md)).

## Clients

The web client covers the session sidebar, agent chat, diff review, terminal and browser preview, and it can review but cannot sign. The coordinator serves it from its own origin, so the session cookie authenticates its WebSocket, and its protocol client reconnects with backoff and replays its subscriptions ([ADR 0046](adr/0046-web-shell-protocol-client-and-browser-tests.md)). Diff review and the inline diffs of the chat render through `react-diff-view`, highlighted by highlight.js grammars through `lowlight` ([ADR 0049](adr/0049-diff-viewer-library.md)). The desktop app wraps the same React code in Tauri 2 and adds signing, local terminals and native notifications. It embeds the web build and is its own Cargo workspace, with its own `deny.toml`. Its own origin cannot use the session cookie, so it reaches the coordinator from Rust with a bearer token the page never sees, and it logs in with the password ([ADR 0053](adr/0053-desktop-app.md)). The desktop app's signing screen parses the payload of each signing request in the page, shows repository, task and target from the binding and every commit field from the payload, and blocks signing when the two differ or the diff of the payload's tree does not load ([ADR 0079](adr/0079-signing-screen.md)). Sign hands that payload to the local `gpg` with the key that `signing_key` names in `client.json`, waits while GnuPG's pinentry takes the PIN and the YubiKey takes the touch, and answers a refusal or a timeout of `gpg` with error -32013 ([ADR 0082](adr/0082-signing-through-the-local-gpg.md)). The mobile app is Tauri 2 with a custom NFC plugin for YubiKey APDUs, and it is a review and signing surface first ([ADR 0024](adr/0024-mobile-stack.md)).

The chat surface is built from DOM elements, with token themes, one-line tool cards, a status line and keyboard-first control ([ADR 0026](adr/0026-chat-surface.md)). The daemon keeps the last resolution of each task in its state directory, every client of the tenant receives each new one, and a client reads them all after each connect, so a reload and a pending approval need no new build ([ADR 0078](adr/0078-environment-records-on-the-daemon.md)). The open task's page reads its thread with `thread/read` and folds the daemon's turn and item notifications into it. Each item status colors its card with its own token, a card opens and closes from its head, and `thinking.toggle` shows or hides the thinking blocks, which start folded ([ADR 0077](adr/0077-chat-messages-tool-cards-and-thinking.md)). Each file of an edit card is highlighted in the theme's tokens, and the agent's plan shows once, as a tree of its latest revision in which a step left out unfinished is abandoned and a long plan folds to its current steps ([ADR 0084](adr/0084-inline-diffs-and-the-todo-tree.md)). Each approval and question of the open task waits in a dock at the foot of the chat. An approval offers Once and the targets the daemon offers, with Remember for the repository, and Approve and Deny send the chosen scope. A question form starts from the agent's recommended choices and takes single choice, multiple choice and text answers ([ADR 0086](adr/0086-approval-dock-and-ask-form.md)). The status line names the model of the latest turn, the inspector footer shows context use and the summed cost of the turns, and the composer sends each prompt as a `turn/start`, stops a turn in progress and searches the open thread's prompts and those the device kept ([ADR 0087](adr/0087-composer-and-status-line.md)). The client has three columns, which are the session sidebar, the open view with its status line, and an inspector that collapses to a rail. Themes set twenty color tokens under a layering rule, twelve palettes ship as built-in themes with `oxocarbon-dark` and `oxocarbon-light` as the default for now, the interface uses a sans face with a monospace face for code, and icons from one sprite replace the glyph sets. The mockups in `docs/design/` are the reference for the layout and the color system, while their details may change ([ADR 0059](adr/0059-interface-design.md)). Every action is registered in a central command registry that binds it to a shortcut ([ADR 0025](adr/0025-frontend-stack.md)). Themes are JSON in a fixed token set, a deployment adds its own through `packages.web.withThemes`, and the registry generates the command palette and the shortcut list ([ADR 0048](adr/0048-token-themes-glyph-sets-and-command-registry.md)). The session sidebar lists the tenant's tasks from the `task/list` subscription, keeps the higher revision of each, and marks the tasks that wait on the user ([ADR 0058](adr/0058-session-sidebar.md)). Each row and the status line show the source and phase of the task's environment as the page learned them, and an environment view shows the build facts, the last lines of a failed build and an `.envrc` that waits for approval with the button that approves it ([ADR 0073](adr/0073-environment-status-in-the-client.md)). Settings of the user, such as the palette, the chat defaults and the shortcuts, live on the coordinator and reach every client through `settings/read` and `settings/changed`. Settings of a device, such as the inspector state, notifications and the signer, stay on it in `localStorage` or the desktop app's `client.json`. The composer sends the model, thinking level and mode with each turn, and shows only the controls that `harness/list` reports for the harness, with the thinking levels each model advertises ([ADR 0060](adr/0060-client-settings.md)). Settings, Models and agents chooses the agent, model, level and mode of a new task and the models of the composer menu, and these stay in the browser until the coordinator stores settings of the user ([ADR 0092](adr/0092-composer-controls-and-models-and-agents.md)). Settings, Daemons lets the owner mint a join token, shown once with the commands that enroll a host, and lists each daemon with its connection, with a revoke that asks first. A `403` on the daemon listing hides the section ([ADR 0093](adr/0093-daemons-section-in-settings.md)).

## Milestones

Each milestone has an epic issue whose sub-issues are sized for one focused pull request ([ADR 0007](adr/0007-milestones-and-first-slice.md), [ADR 0029](adr/0029-issue-tracking-and-pull-requests.md)).

**M0 Bootstrap.** Monorepo skeleton, flake, justfile hierarchy, CI, the ruleset on this repository, and this design with its ADRs.

**M1 First slice.** One coordinator, one daemon and one owner account, proving the architecture from prompt to signed landing.
- Protocol v1 and its code generation.
- Daemon enrollment and dial-out.
- jj and git workspaces.
- Task environments from `.envrc`, flake `devShell` and the generated fallback.
- Claude Code through stream-json and Codex through App Server.
- The fake agent for tests.
- Coordinator storage on SQLite and Postgres, and the local owner account.
- Web chat and diff review, and the desktop app.
- Landing signed through local `gpg`.
- NixOS, nix-darwin and Home Manager modules.

**M2 Identity and fleet.** OIDC, RBAC with a signer role, the GitHub App for git credentials, the multi-daemon fleet view, devenv environments, Nix MCP tools for agents, a binary cache per coordinator, and the ACP adapter.

**M3 Sandboxes.** Bubblewrap and seatbelt tiers, a microVM tier with a read-only shared `/nix/store` and egress allowlists, and YOLO mode allowed only inside them.

**M4 Mobile.** The Tauri mobile app, the card transport plugin for NFC and USB-C, PC/SC signing on desktop, and push notifications.

**M5 Multi-tenancy.** Tenants, end-to-end encryption between client and daemon, and preparation for load balancing.

**M6 Installers and breadth.** `nix profile` and `nix run` installs, a `curl | sh` installer, Forgejo support, SSH signing, and a gpg shim for agents that sign.

Angelia is in prerelease. No version numbers are cut until these milestones are met ([ADR 0030](adr/0030-prerelease-without-versioning.md)).

## Decision records

| ADR | Decision |
| --- | --- |
| [0001](adr/0001-three-programs-and-naming.md) | Three programs and their names |
| [0002](adr/0002-license-split.md) | AGPL coordinator, Apache-2.0 elsewhere |
| [0003](adr/0003-clean-room-specifications.md) | Reimplementing behavior from specifications |
| [0004](adr/0004-monorepo-layout.md) | Monorepo layout and justfile hierarchy |
| [0005](adr/0005-signed-fast-forward-landing-for-this-repository.md) | Signed fast-forward landing for this repository |
| [0006](adr/0006-platform-targets.md) | Platform targets |
| [0007](adr/0007-milestones-and-first-slice.md) | Milestones and first slice |
| [0008](adr/0008-wire-protocol.md) | Wire protocol |
| [0009](adr/0009-load-balancing-readiness.md) | Load balancing readiness |
| [0010](adr/0010-coordinator-storage.md) | Coordinator storage |
| [0011](adr/0011-identity-and-authentication.md) | Identity and authentication |
| [0012](adr/0012-secrets-through-nix.md) | Secrets through Nix |
| [0013](adr/0013-transport-security-and-end-to-end-encryption.md) | Transport security and end-to-end encryption |
| [0014](adr/0014-observability-and-audit.md) | Observability and audit |
| [0015](adr/0015-claude-code-integration.md) | Claude Code integration |
| [0016](adr/0016-codex-integration.md) | Codex integration |
| [0017](adr/0017-jj-default-version-control.md) | jj as the default version control |
| [0018](adr/0018-task-environments.md) | Task environments |
| [0019](adr/0019-agent-permissions-and-approval-rules.md) | Agent permissions and approval rules |
| [0020](adr/0020-landing-flow.md) | Landing flow |
| [0021](adr/0021-signature-format-and-signers.md) | Signature format and signers |
| [0022](adr/0022-git-credentials-on-the-daemon.md) | Git credentials on the daemon |
| [0023](adr/0023-forge-abstraction.md) | Forge abstraction |
| [0024](adr/0024-mobile-stack.md) | Mobile stack |
| [0025](adr/0025-frontend-stack.md) | Frontend stack |
| [0026](adr/0026-chat-surface.md) | Chat surface |
| [0027](adr/0027-installer-tiers.md) | Installer tiers |
| [0028](adr/0028-testing-strategy.md) | Testing strategy |
| [0029](adr/0029-issue-tracking-and-pull-requests.md) | Issue tracking and pull requests |
| [0030](adr/0030-prerelease-without-versioning.md) | Prerelease without versioning |
| [0031](adr/0031-coordinator-package-and-oci-image.md) | Coordinator package and OCI image |
| [0032](adr/0032-agent-binaries-from-llm-agents-nix.md) | Agent binaries from llm-agents.nix |
| [0033](adr/0033-coordinator-configuration.md) | Coordinator configuration |
| [0034](adr/0034-rustls-crypto-provider.md) | rustls crypto provider |
| [0035](adr/0035-storage-trait-and-runtime-queries.md) | Storage trait and runtime queries |
| [0036](adr/0036-nixos-modules.md) | NixOS modules |
| [0037](adr/0037-protocol-code-generation.md) | Protocol code generation |
| [0038](adr/0038-audit-log-schema-and-api.md) | Audit log schema and API |
| [0039](adr/0039-local-owner-bootstrap-and-sessions.md) | Local owner bootstrap, passwords and sessions |
| [0040](adr/0040-fake-agent-transcripts.md) | Fake agent and its transcript format |
| [0041](adr/0041-nix-darwin-and-home-manager-modules.md) | nix-darwin and Home Manager modules |
| [0042](adr/0042-postgres-backend-and-test-server.md) | Postgres backend and its test server |
| [0043](adr/0043-client-server-and-websocket-transport.md) | Client server, login and WebSocket transport |
| [0044](adr/0044-codex-app-server-code-generation.md) | Codex App Server code generation |
| [0045](adr/0045-daemon-enrollment-and-join-tokens.md) | Daemon enrollment with join tokens |
| [0046](adr/0046-web-shell-protocol-client-and-browser-tests.md) | Web shell, protocol client and browser tests |
| [0047](adr/0047-daemon-dial-out-and-reconnect.md) | Daemon dial-out and reconnect |
| [0048](adr/0048-token-themes-glyph-sets-and-command-registry.md) | Token themes, glyph sets and the command registry |
| [0049](adr/0049-diff-viewer-library.md) | Diff viewer library |
| [0050](adr/0050-passkeys-for-the-owner.md) | Passkeys for the owner |
| [0051](adr/0051-routing-between-clients-and-daemons.md) | Routing between clients and daemons |
| [0052](adr/0052-forge-trait-and-github-client.md) | Forge trait and GitHub client |
| [0053](adr/0053-desktop-app.md) | Desktop app |
| [0054](adr/0054-tasks-and-their-lifecycle.md) | Tasks and their lifecycle |
| [0055](adr/0055-repository-registration-and-version-control-detection.md) | Repository registration and version control detection |
| [0056](adr/0056-sqlite-synchronous-setting.md) | SQLite synchronous setting |
| [0057](adr/0057-task-workspaces.md) | Task workspaces |
| [0058](adr/0058-session-sidebar.md) | Session sidebar |
| [0059](adr/0059-interface-design.md) | Interface design |
| [0060](adr/0060-client-settings.md) | Client settings and where they are stored |
| [0061](adr/0061-envrc-approval-and-loading.md) | Approval and loading of `.envrc` |
| [0062](adr/0062-flake-devshell-environments.md) | Flake devShell environments |
| [0063](adr/0063-workspace-diffs.md) | Workspace diffs |
| [0064](adr/0064-font-files-in-the-web-build.md) | Font files in the web build |
| [0065](adr/0065-agent-process-supervision.md) | Agent process supervision |
| [0066](adr/0066-generated-fallback-flakes.md) | Generated fallback flakes |
| [0067](adr/0067-landing-commit.md) | Landing commit |
| [0068](adr/0068-task-creation-flow.md) | Task creation flow |
| [0069](adr/0069-advisory-exceptions.md) | Advisory exceptions |
| [0070](adr/0070-claude-code-sessions.md) | Claude Code sessions |
| [0071](adr/0071-codex-adapter.md) | Codex adapter over the App Server |
| [0072](adr/0072-bound-signing-requests.md) | Bound signing requests |
| [0073](adr/0073-environment-status-in-the-client.md) | Environment status in the client |
| [0074](adr/0074-permission-prompts-within-the-tool-timeout.md) | Permission prompts within the tool timeout |
| [0075](adr/0075-review-comments.md) | Review comments |
| [0076](adr/0076-verified-landing-by-fast-forward.md) | Verified landing by fast-forward |
| [0077](adr/0077-chat-messages-tool-cards-and-thinking.md) | Chat messages, tool cards and thinking blocks |
| [0078](adr/0078-environment-records-on-the-daemon.md) | Environment records on the daemon |
| [0079](adr/0079-signing-screen.md) | Signing screen |
| [0080](adr/0080-harness-list-and-codex-turn-controls.md) | Harness list and Codex turn controls |
| [0081](adr/0081-approval-rules-on-the-coordinator.md) | Approval rules on the coordinator |
| [0082](adr/0082-signing-through-the-local-gpg.md) | Signing through the local `gpg` |
| [0083](adr/0083-claude-code-turn-controls.md) | Claude Code turn controls |
| [0084](adr/0084-inline-diffs-and-the-todo-tree.md) | Inline diffs and the todo tree |
| [0085](adr/0085-reasons-a-landing-stopped.md) | Reasons a landing stopped |
| [0086](adr/0086-approval-dock-and-ask-form.md) | Approval dock and ask form |
| [0087](adr/0087-composer-and-status-line.md) | Composer and status line |
| [0088](adr/0088-review-view.md) | Review view |
| [0089](adr/0089-delivery-of-approvals-and-questions.md) | Delivery of approvals and questions |
| [0090](adr/0090-landing-target-and-the-land-form.md) | Landing target and the Land form |
| [0092](adr/0092-composer-controls-and-models-and-agents.md) | Composer controls and the Models and agents section |
| [0093](adr/0093-daemons-section-in-settings.md) | The Daemons section of Settings |
| [0094](adr/0094-repository-registration-form.md) | Repository registration form |
