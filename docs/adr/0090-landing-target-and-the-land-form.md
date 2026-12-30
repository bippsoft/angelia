# 0090. Landing target and the Land form

- Status: Accepted
- Date: 2026-12-30

## Context

Issue #205 adds a Land action to the review view of [ADR 0088](0088-review-view.md), which starts a landing with `landing/start` of [ADR 0072](0072-bound-signing-requests.md). Its params name the task, the tree of the approved diff, the target as a full ref under `refs/heads/`, the parent, the author, the committer and the message. [ADR 0067](0067-landing-commit.md) takes the parent as the full id of a commit in the workspace's repository and builds the commit onto it. [ADR 0076](0076-verified-landing-by-fast-forward.md) stops the landing before any push when `git ls-remote` finds the target on `origin` at another commit. The parent therefore has to be the target's current tip on `origin`, and the repository has to hold that commit.

No method gives a client that value. `workspace/create` and `workspace/diff` report the base, which is the commit the workspace started from and falls behind once the target moves. `repository/list` reports the path, the version control, the shell and the packages, and no branch. Nothing in the protocol names the branch a repository lands on either, so a client cannot offer a default target.

The pinned `git` behaves as follows, as the daemon's tests show.

- `git ls-remote --symref origin HEAD` prints `ref: refs/heads/<branch>` and `HEAD`, separated by a tab, when the remote's `HEAD` names a branch that exists. It prints no such line when `HEAD` names a branch the remote lacks.
- `git ls-remote --refs origin <ref>` prints the commit of that ref, or nothing when the remote lacks it.
- `git fetch --no-tags origin <ref>` brings that commit and its history into the object store, which every git worktree and colocated jj workspace of the repository shares under [ADR 0017](0017-jj-default-version-control.md).

ADR 0076 refuses a committer email that is not a user ID of a key in the signers file with `COMMITTER_REFUSED`, and GitHub marks the commit verified only when the email is also a verified email of the account that holds the key. [ADR 0060](0060-client-settings.md) lists the settings of the user, and the coordinator does not store them yet.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Method.** `landing/target` is a request from client to daemon. `LandingTargetParams` names the task and an optional target as a full ref under `refs/heads/`. The result `LandingTarget` names the target and the parent, which is the full id of the target's tip on `origin`. The daemon finds the repository of the task's workspace and runs `git` at its root.

1. Without a target it reads the branch `HEAD` names on `origin` with `git ls-remote --symref`. A remote whose `HEAD` names no branch is refused.
2. It reads the tip with `git ls-remote --refs`, as step 2 of the landing in ADR 0076 does. A target that `origin` lacks is refused.
3. When the repository lacks the tip, it runs `git fetch --quiet --no-tags origin <target>` and checks again that the tip is a commit there.

A target outside `refs/heads/`, or one that `git check-ref-format` refuses, is invalid params, as `landing/start` treats it. A task without a workspace is invalid params too. A failure in steps 1 to 3 is refused with `WORKSPACE_REFUSED` and a message that names the cause. The method writes nothing but the fetched objects and the remote-tracking ref the fetch updates.

**Land form.** The review view gains Land in its toolbar and the command `review.land` on `L`, which registers while the view is mounted, as ADR 0088 does for its letter shortcuts. Both are enabled while the task is in `review` and the diff on screen has changes. Land opens a form below the toolbar, which shows every value `landing/start` sends. These are the tree of the diff on screen, the target and the tip `landing/target` read, the moment, the committer, the author and the message. The form reads the default target once when it opens, and Read the tip reads a branch the user typed. It does not start the landing until it has read the tip of the branch the field names. The author is the committer unless the user clears The author is the committer. The moment is the time the form opened, in whole seconds with the device's offset from UTC, and the form shows it as git writes it. The message loses its leading and trailing whitespace and gains one final newline.

**Committer.** The committer name and email start from the identity the user entered last. The form says that the email must be a user ID of the OpenPGP key that signs, that the daemon refuses any other email before it asks for a signature, and that GitHub marks the commit verified only when the email is also verified on the account that holds the key. A refusal with `COMMITTER_REFUSED` shows the daemon's message with the same advice. The identity is kept once a landing starts, as the setting `committer` of ADR 0060 with the scope of the user. Until settings of the user are stored, it stays in `localStorage` under `angelia.committer` as a JSON object of `name` and `email`, as [ADR 0092](0092-composer-controls-and-models-and-agents.md) keeps its keys. Settings shows no control for it yet.

**After the start.** The form shows the nonce of the binding. In the desktop app it links to the signing screen of [ADR 0079](0079-signing-screen.md), and in the web client it says that the desktop app signs, since the web client cannot under ADR 0072. The review view shows the stop of [ADR 0085](0085-reasons-a-landing-stopped.md) as the task page does, and it says when the task is `landing` and when it has `landed`.

## Consequences

Both clients start a landing from the same code, since the desktop app embeds the web build under [ADR 0053](0053-desktop-app.md), and the Rust side of the desktop app does not change.

The parent is the tip at the moment the form read it. A target that moves after the read is caught by ADR 0067 when the paths conflict, or by the check of ADR 0076 before any push, and the user reads the tip again. Each read reaches `origin` over the network with the git credentials of [ADR 0022](0022-git-credentials-on-the-daemon.md), and the form shows that it reads the tip until the daemon answers.

A repository whose `origin` has no `HEAD` branch offers no default target, so the user names one. A repository without `origin` gets no target, and it could not land before this record either.

The committer kept on one device does not follow the user to another until the coordinator stores settings of the user. The migration of ADR 0060 then treats `committer` as it treats `details`.

The protocol gains `landing/target`, `LandingTargetParams` and `LandingTarget`, and `just codegen` carries them into `packages/protocol`. `packages/client` gains `readLandingTarget`, `landingParams`, `commitPerson` and `identityProblems`, which `landing.test.ts` covers. `apps/web/e2e/land.spec.ts` runs the form against the real daemon and the fake agent up to the `signing/request`, which a native connection of the test receives and hands to the page. It also runs the web client against the fake daemon for a refused committer, another target and the states of the landing. The signature through the local `gpg` stays a manual step on the desktop app.

ADR 0088 is amended, since its view now has Land, and ADR 0060 is amended for the `committer` setting.
