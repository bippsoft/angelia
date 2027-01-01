# 0069. Advisory exceptions

- Status: Accepted
- Date: 2026-12-28
- Amended: 2026-12-29, the RUSTSEC-2026-0724 exception removed after `zbus` 5.19.1 was listed as patched, and RUSTSEC-2026-0740 and RUSTSEC-2026-0741 fixed by updates
- Amended: 2027-01-01, RUSTSEC-2026-0752 fixed by updating `zbus`

## Context

The CI advisories job runs `cargo deny check advisories` in the root workspace and in `apps/desktop`, as [ADR 0053](0053-desktop-app.md) describes, and `main` requires it. Neither `deny.toml` ignores any advisory, and no record says when one may be ignored.

RUSTSEC-2026-0724 was published against `zbus` below 6.9.0. An affected version stops reading from the bus once a message carries a header field it does not know, so one peer on the bus can cut a program off from it. The desktop app holds two copies. `notify-rust` takes `zbus` 6, which updates to the fixed 6.9.0. `tauri-plugin-notification` 2.8.1 requires `zbus = "^5"`, and no 5.x release carries the fix. The newest stable release of the plugin is 2.8.1, and the only newer ones are `3.0.0-alpha` releases. The same run reported `field-offset` 0.3.7 as yanked, which updates to 0.3.8.

The desktop app uses `zbus` only through the plugin, to raise native notifications on the user's session bus. A peer that exploits the flaw can stop those notifications and nothing else.

## Decision

While Angelia is in prerelease, an advisory may be ignored when four conditions hold.

1. No release that fixes it is reachable without a prerelease dependency or the loss of a feature an accepted ADR describes.
2. The exposure is stated in the `reason` of the `ignore` entry, in the `deny.toml` of the workspace it affects.
3. An issue tracks the removal of the entry, and the `reason` names it.
4. Every other copy of the crate is updated to a fixed version.

`apps/desktop/deny.toml` ignores RUSTSEC-2026-0724 under these conditions, and [#159](https://github.com/bippsoft/angelia/issues/159) tracks its removal. `apps/desktop/Cargo.lock` moves to `zbus` 6.9.0, `zbus` 5.19.1 and `field-offset` 0.3.8.

A first release revisits this record before it ships.

## Consequences

The advisories job passes again on `main` and on the branches stacked on it. The desktop app keeps native notifications, with one copy of `zbus` that a peer on the session bus can still stop.

An ignore lasts until its issue closes, so a later advisory against the same crate needs its own entry. The release that drops the prerelease condition has to clear or justify every remaining entry.

**Amendment of 2026-12-29.** The advisory database now lists `^5.19.1` and `>= 6.9.0` as patched for RUSTSEC-2026-0724, since `zbus` backported the fix to its 5.x line. The exception matched nothing, so `apps/desktop/deny.toml` ignores no advisory again and #159 is closed without the plugin upgrade it waited for. The same day RUSTSEC-2026-0740 was published against `zbus` and RUSTSEC-2026-0741 against `zvariant`. Both have fixed releases on the lines the app uses, so `apps/desktop/Cargo.lock` moves to `zbus` 5.19.2 and 6.11.0 and `zvariant` 5.15.2, and neither needs an exception.

**Amendment of 2027-01-01.** RUSTSEC-2026-0752 reports a deadlock in `zbus` that can stop a D-Bus service from answering calls, and lists `^5.19.3` and `>= 6.12.0` as patched. `apps/desktop/Cargo.lock` moves to `zbus` 5.19.3 and 6.12.0, with `zbus_utils` 6.3.0, so no exception is needed.
