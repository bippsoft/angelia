# 0079. Signing screen

- Status: Accepted
- Date: 2026-12-29
- Amended: 2026-12-29, Sign hands the payload to the local `gpg` and the wait shows the expiry under ADR 0082

## Context

[ADR 0020](0020-landing-flow.md) sends the signer the exact payload bytes with a readable rendering of repository, branch, parents, tree, author, committer, message and full diff. [ADR 0021](0021-signature-format-and-signers.md) has the client parse the raw payload itself, render what it parsed and hand exactly those bytes to the signer. [ADR 0072](0072-bound-signing-requests.md) relays `signing/request` to native clients alone, with a binding of nonce, tenant, repository, task, target and parent, and the daemon accepts only an answer that repeats the binding unchanged. [ADR 0076](0076-verified-landing-by-fast-forward.md) then verifies the signature against the signers file. Issue #63 adds the screen that shows a request before any key is used, and issue #64 adds the `gpg` signer behind it.

The payload holds the tree, the parents, the author, the committer and the message. It does not hold the repository, the task or the target, which exist only in the binding. It holds no diff either, and `workspace/diff` of [ADR 0063](0063-workspace-diffs.md) diffs the task base against a tree the caller names. When the target moved after the task started, [ADR 0067](0067-landing-commit.md) lands a tree built on the new tip, so the base and the parent differ.

[ADR 0053](0053-desktop-app.md) embeds the web build in the desktop app, so the code in the window is the code that shipped with the app and a screen added to `apps/web` reaches both clients.

Issue #169 adds the committer identity to `signing/request`, so the daemon can refuse a committer email that is not on the signing key, and the screen compares it with the payload.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Where the payload is parsed.** `packages/client/src/signing.ts` parses the payload in TypeScript, in the same bundle the desktop window runs. The parser reads the headers in the order `tree`, each `parent`, `author` and `committer`, then a blank line and the message byte for byte. It refuses a payload without that order, an object id that is not 40 or 64 hexadecimal digits, a person line that is not `name <email> seconds +hhmm`, and a continuation line right after `committer`, since git would read each of those differently from the screen. It keeps the names of any headers after `committer`.

**Checks.** `reviewSigningRequest` compares the request with its routing and its payload, and every difference is a problem that blocks signing.

| Check | Compares |
| --- | --- |
| Nonce | The binding's nonce is 32 lowercase hexadecimal digits |
| Routing | `routing.request` names the nonce |
| Tenant | The binding's tenant is the tenant of the routing |
| Target | The target is a branch under `refs/heads/`, by a conservative subset of `git check-ref-format` |
| Object ids | The binding's parent and the payload's tree have the length of the request's signature header |
| Parent | The payload has one parent, and it is the binding's parent |
| Headers | The payload carries no header after `committer`, such as `gpgsig` or `encoding` |
| Text | No name, email or message holds a bidirectional control character |
| Committer | The request's `committer` is the payload's committer, in name, email and time |

The checks of the binding and those of the payload are two lists in that file, so a field a later change adds to the request gets one more entry.

**What the screen shows.** `signingFields` is the one list of facts the screen shows. Repository, task and target come from the binding, since the payload has none and the daemon compares the binding with the answer. Parent, tree, author, committer and message come from the payload. The screen shows no text the daemon or the coordinator sends for display, and it shows the raw payload with its size in bytes.

**Diff.** The screen reads every page of `workspace/diff` for the binding's task with the payload's tree, from the daemon in the request's routing. A page that names another tree or task, a file count that differs from the files sent, and a diff that fails to load each block signing. When the diff's base differs from the payload's parent, the screen says that the diff also holds the target's changes since the base. Binary files and files the daemon left out for size show as notes.

**Screen.** The desktop app registers the handler of `signing/request`, holds each request until the user acts, and shows a banner above the open view for each one. The banner links to `/signing/$nonce`, which draws the Sign mockup in the center column. The mockup puts the signer choice and the landing steps in the inspector, and no view supplies an inspector section yet under [ADR 0059](0059-interface-design.md), so Sign and Decline sit below the diff and the request's expiry shows only while `gpg` runs, under ADR 0082. The window raises a native notification for a request while it is in the background. A request leaves the list after the daemon's 15 minutes without an answer. Decline answers with an error, as ADR 0072 asks, under code -32602 with the problems that blocked the request, since ADR 0072 names no code and the daemon reads any error as a decline.

**Web client.** `platform.signing` is false in a browser, so the web client registers no handler and answers a `signing/request` with method not found. Its `/signing/$nonce` route says that signing happens in the desktop app and offers no action.

**Signing.** The Sign button is enabled only when no check blocks the request and the diff has loaded. It hands the local `gpg` the payload of the reviewed request, and while `gpg` runs the screen shows the request's expiry, as [ADR 0082](0082-signing-through-the-local-gpg.md) records.

## Consequences

Unit tests in `packages/client` run the parser and the checks under `web-test`, and Playwright runs the screen in the `web-e2e` check. The coordinator never relays a signing request to a browser, so the Playwright tests of the desktop screen replace the Tauri IPC with a stand-in that carries the page's traffic over its own origin and hands it the request. The Rust side of the desktop app is unchanged, and no test runs the screen inside the app.

The diff is rendered by the daemon, and the screen ties it to the payload by the tree id alone. A daemon that lies about the content of a tree can show a diff that differs from the commit. Checking the diff against the tree would need the blobs and trees themselves, which a later record can take up. A target that moved since the base gives a diff wider than the commit, and the screen says so.

Blocking is enforced in the page. A signer that #64 adds takes the reviewed request, so the screen's check and the bytes signed come from the same object.

A decline under -32602 reads as invalid params, which fits a blocked request better than a user's choice. A code of its own needs a protocol change.

ADR 0053 is amended, since the signing screen adds no command to the desktop app.
