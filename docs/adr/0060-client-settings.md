# 0060. Client settings and where they are stored

- Status: Accepted
- Date: 2026-12-26
- Amended: 2026-12-28, `angelia.thinking_blocks` on the device until settings of the user are stored, under ADR 0077
- Amended: 2026-12-29, the composer controls checked on the pinned `claude`, under ADR 0083
- Amended: 2026-12-29, letter shortcuts of the review view registered only while it is mounted, under ADR 0088
- Amended: 2026-12-29, the defaults of a new task in Models and agents and on the device until settings of the user are stored, under ADR 0092
- Amended: 2026-12-30, a Daemons section for the owner that no mockup draws, under ADR 0093
- Amended: 2026-12-30, the committer of a landing as `committer`, on the device until settings of the user are stored, under ADR 0090

## Context

[ADR 0059](0059-interface-design.md) adopted the interface design of 2026-12-26 and left client settings to issue #123. The design draws Settings in eight sections in `docs/design/mockups/Settings*.dc.html`, which are Appearance, Chat, Models and agents, Approval rules, Signing, Environment, Keyboard, and Account and passkeys. `docs/design/README.md` calls palette, font, details mode and the inspector state global in the client. With details on, the Appearance mockup adds the line "settings are saved for this account" to the settings list.

Four records constrain where settings can live.

- **ADR 0048.** [ADR 0048](0048-token-themes-glyph-sets-and-command-registry.md) stores the chosen theme whole in `localStorage` under `angelia.theme` and the glyph set under `angelia.glyphs`. The choice belongs to the browser and not to the account, and a stored theme applies before the first paint. `@angelia/ui` reads no browser global, and `apps/web/src/appearance.ts` holds the browser wiring.
- **ADR 0053.** ADR 0048 expected the desktop app to pass its own storage. [ADR 0053](0053-desktop-app.md) never says how, and the desktop build runs the same `appearance.ts` against the webview's `localStorage` under `tauri://localhost`. The app's `settings.json` holds `coordinatorUrl`, and the Rust side sends the session token to that address. Script in the window must not be able to change it.
- **ADR 0010 and ADR 0039.** Under [ADR 0010](0010-coordinator-storage.md) the coordinator stores everything on SQLite or Postgres behind one storage trait, and every storage test runs against both. Under [ADR 0039](0039-local-owner-bootstrap-and-sessions.md) each session belongs to one user, so the coordinator can key data by the session's user.
- **ADR 0054.** [ADR 0054](0054-tasks-and-their-lifecycle.md) set the pattern of a listing with `subscribe`, a `coordinator_to_client` notification and a revision that the client compares.

Issue #120 restyles the shell in parallel, and it keeps the ADR 0048 storage for palette, font, details mode and the inspector until this record lands. Devices will therefore hold those values in `localStorage` when the decided storage arrives.

Many of the drawn controls change behavior that an accepted record fixes. These include the default scope of a rule, whether the environment is built before the agent starts, and native notifications. The composer draws a model menu, a thinking level and a Build and Plan only switch. [ADR 0026](0026-chat-surface.md) requires every chat feature to work across Claude Code stream-json, the Codex App Server and ACP. Today `TurnStartParams` in `angelia-protocol` carries only `text`, so no model, level or mode reaches a daemon.

## Decision

**Scopes.** A setting has one of two scopes.

- **Per user.** The coordinator stores it, and it follows the user to every device and client.
- **Per device.** The device stores it, because it depends on the window, the operating system or hardware attached to that device.

No drawn setting is per repository. The records the design shows per repository are approval rules under [ADR 0019](0019-agent-permissions-and-approval-rules.md) and approved `.envrc` hashes under [ADR 0018](0018-task-environments.md). Both are records the agent's work depends on, and they stay with the records that own them. The model, thinking level and mode chosen in a task's composer are per task. They travel with each turn, as described under Composer controls, and they are not settings.

**Settings.** The table lists every setting this record keeps, with the key it is stored under. Keys are `snake_case`, as the protocol's members are.

| Section | Setting | Key | Values | Default | Scope |
| --- | --- | --- | --- | --- | --- |
| Appearance | Palette | `palette` | a theme id | unset | user |
| Appearance | Font | `font` | a pairing id of `docs/design/tokens/fonts.json` | unset | user |
| Appearance | Details | `details` | boolean | `false` | user |
| Shell | Inspector shown or hidden | `inspector` | `shown` or `hidden` | `shown` | device |
| Chat | Thinking blocks | `thinking_blocks` | boolean | `true` | user |
| Chat | Inline diffs | `inline_diffs` | boolean | `true` | user |
| Chat | Failed tools open by themselves | `open_failed_tools` | boolean | `true` | user |
| Chat | Thinking for new tasks | `new_task_thinking` | a harness, a model id and a level id the harness reported for that model | unset | user |
| Chat | Mode for new tasks | `new_task_mode` | `build` or `plan` | `build` | user |
| Chat | Send with | `send_with` | `enter` or `mod_enter` | `enter` | user |
| Chat | Notify when a task waits on me | `notifications` | boolean | `true` | device |
| Models and agents | Agent for new tasks | `new_task_agent` | an agent name | unset | user |
| Models and agents | Model for new tasks | `new_task_model` | a harness and a model id | unset | user |
| Models and agents | Models in the composer menu | `composer_models` | a list of harness and model ids | unset | user |
| Signing | Signer | `signer` | `gpg` or `pcsc` | `gpg` | device |
| Signing | Key | `signing_key` | an OpenPGP fingerprint | unset | device |
| Signing | Committer | `committer` | a name and an email | unset | user |
| Keyboard | Shortcuts | `shortcuts` | a map from command id to a shortcut or `null` | empty | user |

[ADR 0092](0092-composer-controls-and-models-and-agents.md) shows Thinking for new tasks and Mode for new tasks in Models and agents, under Model for new tasks, since the level is a level of that model. Their keys and values stay as the table gives them.

An unset value means the following.

- **`palette`.** The device follows `prefers-color-scheme` and applies the default dark or light palette that #121 chooses, as ADR 0048 does without a stored choice.
- **`font`.** The client uses the two families the theme carries, which are IBM Plex Sans and Geist Mono for the built-in themes. A chosen pairing replaces both faces of every theme.
- **`new_task_agent`.** The new task form preselects the first agent the daemon offers. Once #122 defines agents, the value names an agent definition.
- **`new_task_model`.** The harness starts with its own default model.
- **`new_task_thinking`.** The first turn uses the default level of the task's model. A stored level applies only when the new task starts with the same harness and model. When that model no longer advertises the stored level, or the task starts with another model, the first turn uses the model's default.
- **`composer_models`.** The menu lists every model the daemons report that the harness does not mark hidden.
- **`signing_key`.** The local `gpg` signs with its own default key.
- **`committer`.** The Land form of [ADR 0090](0090-landing-target-and-the-land-form.md) starts with an empty name and email.

The palette and the font are per user because the design saves them for the account, and an unset palette still lets each device follow its own color scheme. The inspector is per device because a narrow window collapses it, as ADR 0059 requires, and a phone and a wide monitor need different answers. A narrow window collapses the inspector without changing the stored value. Notifications are per device because only the desktop app can raise them, and a user can want them on one machine and not another. The signer and the key are per device because the key is attached to that device.

With `send_with` set to `enter`, Shift+Enter inserts a line break. With `mod_enter`, Enter inserts a line break. Under ADR 0048 the registry ignores unmodified keys in a text field, so the composer handles Enter itself and `send_with` is a setting of its own and not a shortcut. The signer choice appears once the PC/SC signer of [ADR 0021](0021-signature-format-and-signers.md) ships in M4, and until then the signer is `gpg`.

**Settings an ADR fixes.** Several drawn controls would change behavior that an accepted record fixes. Each is either kept by amending that record or dropped, and a dropped control is drawn as a fixed row with no control, as the mockups already draw the PIN and the flake edits.

| Section | Drawn control | Decision | Record |
| --- | --- | --- | --- |
| Appearance | Palette, stored for the account | Kept, amended | ADR 0048 made the choice belong to the browser |
| Appearance | Details as a global setting | Kept, amended | ADR 0059 calls it a global client setting, which becomes per user |
| Chat | Thinking blocks | Kept, amended | ADR 0026 lists a toggle for thinking blocks, which becomes this setting |
| Chat | Inline diffs | Kept, amended | ADR 0026 puts inline diffs in edit cards. With the setting off, the diff opens with the card as tool output does |
| Chat | Mode for new tasks, and the Plan only switch | Kept, amended | ADR 0019 allows only the default approval mode until M3. Plan only permits less than the default, so ADR 0019 now allows it |
| Chat | Notify when a task waits on me | Kept, amended | ADR 0053 always raises a notification for an approval and a finished turn. The setting switches both off on that device |
| Keyboard | Editable shortcuts | Kept, amended | ADR 0048 left rebinding for later |
| Approval rules | "Allow for" starts at Task, Directory or Repository | Dropped | ADR 0019 makes the task the default scope of a rule, so a rule ends with its task unless the user widens it. The directory is a target under [ADR 0008](0008-wire-protocol.md) and not a scope |
| Signing | Offer to release the key | Dropped | ADR 0021 makes the PC/SC signer offer to stop `scdaemon`. Stopping it without asking would cut off other GnuPG users of the card, such as an SSH agent |
| Environment | Build the shell first | Dropped | ADR 0018 builds the environment before the agent starts, because agents edit Nix poorly and evaluation is slow |
| Environment | Reuse built shells | Dropped | ADR 0018 caches flake and fallback environments by the lock file hash |
| Environment | `flake.lock` drift warning | Dropped | ADR 0018 flags drift in the UI, and the reviewer needs that fact before signing |

The design also draws controls that are open proposals or later work, and this record stores nothing for them yet. Dictation waits for #127. Push to the phone arrives in M4, the binary cache in M2 and SSH signatures in M6. The remaining rows of the Settings sections show records or status rather than preferences, so they are not settings. These rows are the harnesses, the active rules, the rules answered today, the never-allowed list, the shell order, the approved `.envrc` files, where a user can sign, the PIN, the account, the passkeys and the coordinator address. The account and passkey rows follow [ADR 0039](0039-local-owner-bootstrap-and-sessions.md) and [ADR 0050](0050-passkeys-for-the-owner.md). [ADR 0093](0093-daemons-section-in-settings.md) adds a Daemons section that no mockup draws, which lists records and stores no setting.

**Per-user storage.** Each user has at most one row in a new `user_settings` table. The row holds the user id, which references `users` with `ON DELETE CASCADE`, a JSON object of the user's values as text, a revision and the time of the last change. Times follow the convention of [ADR 0038](0038-audit-log-schema-and-api.md). The value is text in both backends, since `sqlx` is built without its `json` feature under [ADR 0035](0035-storage-trait-and-runtime-queries.md), and the coordinator encodes and decodes it with `serde_json`. One document per user means a new setting needs a protocol change and no migration.

`SettingsStorage` in `storage::settings` joins the supertraits of `Storage`. An update creates the row with revision 0 through `INSERT ... ON CONFLICT DO NOTHING`, so two first writes cannot both insert. It then reads the row under the write lock, which `BEGIN IMMEDIATE` takes on SQLite and `SELECT ... FOR UPDATE` on Postgres, as ADR 0054 does for tasks. It sets and clears the named members, keeps every other member including members this build does not know, and writes the next revision. Two devices that change different settings at once therefore keep both changes. A change to the same setting keeps the later write. The migration takes the next free number in both directories when it lands. Conformance cases cover the merge, a clear, the revision, concurrent updates of different keys, a preserved unknown member and the size limit, on both backends.

Settings writes stay at `synchronous = NORMAL` under [ADR 0056](0056-sqlite-synchronous-setting.md). No other program acts on a stored preference, and a user repeats a change that a crash lost. Settings changes are not audited, since none of them widens what an agent may do.

**Protocol.** `angelia_protocol::settings` defines `Settings`, whose members are the per-user keys above and are all optional, `SettingKey`, which names them, and three methods.

| Method | Frame | Direction | Params | Result |
| --- | --- | --- | --- | --- |
| `settings/read` | request | client to coordinator | optional `subscribe` | the user's settings and revision |
| `settings/update` | request | client to coordinator | `set`, a partial `Settings`, and `clear`, a list of `SettingKey` | the user's settings and revision after the change |
| `settings/changed` | notification | coordinator to client | the user's settings and revision | |

A session reads and changes only its own user's settings, so the methods need no permission beyond a session. A user with no row reads revision 0 and no values. The coordinator decodes each value against its type and refuses a document larger than 16 KiB, a key both set and cleared, and an empty update, each as invalid params. It does not check a palette id or a model id, since the themes belong to the client build and the models to the daemons. Under the rule on unknown members of ADR 0008, a coordinator ignores a member a newer client sends, and the result shows the client what was stored.

The connection marks a client that calls `settings/read` with `subscribe` before it reads, so a change committed after the read is pushed. After each stored update the coordinator sends `settings/changed` to every marked connection of the same user on its replica, the caller included. Other users of the tenant receive nothing. A client keeps the copy with the higher revision, as it does for tasks. Delivery across replicas waits for the router of M5, as ADR 0054 records for `task/changed`.

**Device storage.** `Platform` in `apps/web/src/platform.ts` gains `device`, a store with synchronous `get`, `set` and `remove` over the per-device keys. Packages under `packages/` still read no browser global, and the app passes the store in.

- **Browser.** The store is `localStorage`, with each key prefixed by `angelia.`. The values are JSON, as ADR 0048 writes them.
- **Desktop app.** The store is `client.json` in the app's configuration directory, beside the `settings.json` of ADR 0053. Two commands carry it. `device_settings_read` returns the whole file, which the page reads once before its first render, and `device_settings_write` replaces one key. The Rust side accepts only the per-device keys of this record and never writes `settings.json`, so script in the window cannot redirect the session token. `capabilities/main.json` allows the two commands. A file the app owns keeps the values independent of how each webview persists `localStorage` for a custom-scheme origin, and the signer of #63 and #64 reads `signer` and `signing_key` from it.

The device also keeps `theme`, the whole theme last applied for the user's palette, which is the `angelia.theme` of ADR 0048 under its new role. The client applies it before the first paint and before login. ADR 0048's rule still holds for it, so once `themes.json` loads, it is replaced by its current version, or dropped when the deployment no longer supplies it.

**Applying settings.** The shell registers `settings/read` with `subscribe: true` as a subscription of the protocol client after `account/session`, as the sidebar of [ADR 0058](0058-session-sidebar.md) registers `task/list`, and reads `settings/changed` with `client.on`. Until the first answer arrives, the client uses the device's cached theme and the defaults above. A change applies at once in the client and goes out as `settings/update`. A refused or failed update restores the last stored copy and shows the error. A change made while the connection is down waits for the next open, within the 30 s timeout of [ADR 0046](0046-web-shell-protocol-client-and-browser-tests.md), and fails after it. Logging out forgets the per-user values and keeps the device store.

`theme.next`, the status line palette button and the palette list write `palette`. The font picker writes `font`, `details.toggle` writes `details` and `inspector.toggle` writes the device's `inspector`. When the build does not know the account's palette id, the client keeps the cached theme if its id matches, and otherwise applies the default palette of the device's color scheme.

**Shortcuts.** `shortcuts` maps a command id to a shortcut in the syntax of ADR 0048, or to `null` for a command the user unbound. The registry takes the map and gives each command its override, or else its default. The Keyboard section refuses to save a shortcut that another command holds, so two overrides never collide. A default that collides with another command's override is left unbound, and the Keyboard section shows that command as unbound by a conflict. The registry still throws when two defaults collide, which stays a fault the Playwright tests find. An override for a command that is not registered is kept and applies when its screen mounts. Reset to defaults clears `shortcuts`. Because `Mod` stands for Command or Control, one map serves every platform. The Keyboard section lists the commands the registry holds and not the list the mockup draws. The letter shortcuts the mockup draws for approvals and review act only while their view has focus. The registry cannot express that yet, so the first issue that adds one records that change to the registry. [ADR 0088](0088-review-view.md) registers the review shortcuts only while the review view is mounted, which gives them that focus without a change to the registry.

**Migration from the ADR 0048 storage.** Devices hold `angelia.theme`, possibly `angelia.glyphs`, and the keys #120 adds for font, details mode and the inspector. This record names those keys `angelia.font`, `angelia.details` and `angelia.inspector`, holding a pairing id, a boolean and `shown` or `hidden` as JSON, so that #120 can use the same names. If #120 records other names or shapes, the migration reads those. The migration runs once per device.

1. **Desktop store.** On its first start with `client.json` missing, the desktop app copies every `angelia.` key from the webview's `localStorage` into `client.json` under the key without the prefix, then removes those keys from `localStorage`. A browser needs no copy, since its device store is the same `localStorage` with the same prefix.
2. **Device values.** `theme` and `inspector` are already per-device keys, so they stay where they are. `glyphs` is removed, since #120 removes the glyph sets.
3. **Account values.** After the first `settings/read` answer of a session, while the device store has no `migrated` key, the client collects `palette` from the id of the cached theme when one is cached, and `font` and `details` when they are stored. It drops each one the account already holds, so a second device to migrate does not overwrite what the first device stored, and it then shows the account's values. It sends what remains as one `settings/update`.
4. **Completion.** Once the update succeeds, or when nothing remained to send, the client removes `font` and `details` from the device store and writes `migrated` as `1`. A failed update leaves every key in place, and the next session tries again.

[ADR 0077](0077-chat-messages-tool-cards-and-thinking.md) keeps `thinking_blocks` on the device as `angelia.thinking_blocks`, a boolean, until the per-user storage lands. The migration treats it as it treats `details`, so step 3 collects it and step 4 removes it.

ADR 0092 keeps `new_task_agent`, `new_task_model`, `new_task_thinking`, `new_task_mode` and `composer_models` on the device the same way, under their keys with the `angelia.` prefix and in the JSON shapes it records. The migration treats each one as it treats `details`. ADR 0090 keeps `committer` the same way as `angelia.committer`, which the Land form writes when a landing starts, and Settings shows no control for it yet.

Two devices that migrate in the same moment can both find the account empty, and the later write wins, which loses nothing the user cannot choose again. The migration code stays until the M2 epic closes and is then removed, since Angelia has no installed base beyond prerelease under [ADR 0030](0030-prerelease-without-versioning.md).

**Composer controls.** The model menu, the thinking level and the Build and Plan only switch were checked against the three adapters, as ADR 0026 and ADR 0059 require. The evidence is what the repository holds. For Codex that is the stable schema of `codex` 0.179.0 committed in `crates/angelia-codex-protocol/schema` under [ADR 0044](0044-codex-app-server-code-generation.md). For Claude Code it is [ADR 0015](0015-claude-code-integration.md), the flags `angelia-fake-agent` accepts and the `init` line of its transcripts. No record in `docs/adr/` describes the ACP adapter of M2.

| Control | Claude Code stream-json | Codex App Server | ACP |
| --- | --- | --- | --- |
| Model menu | The fake agent accepts `--model`, and the `init` line reports `model`. No method lists models, so the daemon carries the list for the pinned version. Under ADR 0083 the pinned `claude` 2.1.356 takes `--model` with an alias or a full name, and the `init` line reports the full name | `model/list` returns each model with `displayName`, `isDefault`, `hidden`, `defaultReasoningEffort` and `supportedReasoningEfforts`. `turn/start` takes `model` for this turn and later turns | Not confirmed |
| Thinking level | Nothing in the repository shows a flag, a message or a list of levels. Under ADR 0083 the pinned `claude` 2.1.356 lists `--effort` with `low`, `medium`, `high`, `xhigh` and `max`, and warns about any other value | `model/list` advertises `supportedReasoningEfforts` and `defaultReasoningEffort` for each model. Each option is a `reasoningEffort` id with a `description`. `turn/start` takes `effort` for this turn and later turns, and `ReasoningEffort` is a non-empty string, not a fixed set | Not confirmed |
| Build and Plan only | The fake agent accepts `--permission-mode`, and the `init` line reports `permissionMode` as `default`. Under ADR 0083 the pinned `claude` 2.1.356 accepts `--permission-mode plan`, and the `init` line then reports `plan` | The stable schema reports `collaborationMode` with the `ModeKind` values `plan` and `default` in `ThreadSettings` and `thread/settings/updated`, but no stable request sets it. `turn/start` takes `sandboxPolicy`, whose `readOnly` variant permits no writes | Not confirmed |

The record decides the following from that check.

- **Turns carry the choice.** `TurnStartParams` gains optional `model`, `thinking` and `mode` members. `model` is an id the harness reported, `thinking` is a level id the harness reported for that model, and `mode` is `build` or `plan`. Each applies to its turn and every later turn of the task, as the Codex overrides do. The daemon records them on the turn, so `thread/read` returns the task's current choice and the composer shows it after a reload. The first turn of a new task takes them from `new_task_model`, `new_task_thinking` and `new_task_mode`.
- **The daemon reports what each harness offers.** A new `harness/list` request, client to daemon, returns each harness the daemon offers and whether it is ready. For each harness it lists the models with their names. For each model it lists the thinking or reasoning levels the harness advertises, each with its own id, a display name and an optional description, and it names the model's default level. It also says whether the harness offers Plan only. The composer shows a control only when the harness reports it, so an adapter that lacks a control shows none. The client sends `model`, `thinking` or `mode` only to a daemon whose `harness/list` reported them, so an older daemon never ignores a mode it does not know. The Harnesses rows of Models and agents read the same answer.
- **Thinking levels come from the harness.** The composer lists the levels `harness/list` reports for the selected model, by their own ids and display names, and marks the model's default. Angelia defines no levels of its own and maps none. The Codex adapter reports each `reasoningEffort` id as both id and display name, with its `description`, and the Claude Code adapter reports each value of `--effort` the same way under ADR 0083. A model with no reported levels shows no thinking control. When the user picks another model, the composer keeps the level if the new model advertises the same id and otherwise moves to the new model's default. This departs from the mockups, which draw Off, Low, Medium and High, and the Chat section's Thinking for new tasks becomes a choice of model and level.
- **Plan only is enforced by the daemon.** The daemon starts or switches the agent in the harness's read-only mode. For Codex that is `sandboxPolicy` `readOnly` with the default approval policy, and Codex's own plan collaboration mode would need the experimental API, which ADR 0044 reserves for a new decision. For Claude Code it is `--permission-mode plan`, which ADR 0083 confirms for the pinned version. In both, the daemon also denies every approval for a file change without asking, so Plan only holds whatever the harness does. The denial is an automatic answer, so it is recorded as an approval item and written to the audit log, as ADR 0019 requires of an answer by a rule.
- **Claude Code changes between turns.** The repository shows no way to change the model or the mode inside a running stream-json session, and ADR 0015 records that the SDK control protocol has no public specification. The daemon therefore restarts `claude` between turns with `--resume` and the new flags when a turn changes either one, or the level under ADR 0083.
- **ACP waits for its record.** The ACP adapter's record checks the three controls, and until it does an ACP agent reports none of them.

**Amendments.** This record amends five records and `docs/design.md`, and each amendment marks what it supersedes.

- **ADR 0048.** The palette becomes a per-user setting, `angelia.theme` becomes the device's cache of it, and the registry gains user shortcuts.
- **ADR 0019.** Plan only is allowed before M3, since it permits less than the default mode.
- **ADR 0026.** The thinking block toggle and inline diffs become settings, and failed tool cards open by themselves unless the user turns that off.
- **ADR 0053.** Native notifications can be switched off per device, and the desktop app stores per-device settings in `client.json` through two new commands.
- **ADR 0059.** Details mode is per user, and the inspector state is per device.

## Consequences

A user's appearance, chat defaults and shortcuts follow them to every client of the coordinator, while each device keeps its own inspector state, notifications and signer. The protocol gains `Settings`, `SettingKey`, the params and results of three settings methods, `harness/list`, and three optional members of `TurnStartParams`. The coordinator gains one table and one storage trait in both backends. The desktop app gains two commands and one file.

The theme still applies before the first paint, because the device caches it. A palette chosen on another device reaches this one with the first `settings/read` answer, so this device paints with the palette it cached and switches when the answer arrives.

Five drawn controls are dropped, and the Settings sections show their behavior as fixed. ADR 0018 caches an environment by the lock file hash, and with Reuse built shells dropped, the cache key carries more weight. A change to `flake.nix` that leaves `flake.lock` unchanged keeps the same key, and the issue that builds the flake environment confirms that such a change still rebuilds the shell.

Plan only on Codex runs under a read-only sandbox and not under Codex's own plan mode. The agent therefore behaves as in a normal turn whose writes fail, rather than following Codex's planning instructions. On Claude Code a change of model or mode costs a process restart between turns.

Every setting added later is one optional member of `Settings`, a default in this record's table, and no migration. A setting that turns out to need a repository scope needs a new record, since this one stores nothing per repository.
