# 0076. Verified landing by fast-forward

- Status: Accepted
- Date: 2026-12-28

## Context

[ADR 0020](0020-landing-flow.md) ends a landing with five steps on the daemon. It inserts the signature, verifies it, pushes the commit to `angelia/<task>` and opens a pull request, fast-forwards the target once the required checks pass, and runs `jj git import` in a jj repository. [ADR 0067](0067-landing-commit.md) builds the payload and the signed commit. [ADR 0072](0072-bound-signing-requests.md) relays the signing request and accepts the first answer whose binding is unchanged and whose signature fits the header. [ADR 0052](0052-forge-trait-and-github-client.md) gives the daemon a `Forge` for the pull request and the checks, with the user's own token. [ADR 0005](0005-signed-fast-forward-landing-for-this-repository.md) reserves the signature for a human with their own key, so the daemon verifies a signature and never holds a key. Issue #47 adds these steps.

ADR 0072 has the coordinator treat any connection with `Authorization: Bearer` and no `Origin` as native. Any such client of the tenant can answer a `signing/request` first, and the first answer consumes the nonce. A check that some valid signature exists would let such a client land a commit signed with its own key. The verification has to name the keys a landing may be signed with.

The pinned GnuPG 2.4.9 and `git` 2.56.1 behave as follows, as running them shows.

- `gpgv --keyring <file> --status-fd 1 <signature> <data>` checks a detached signature against the keys of a binary keyring and starts no agent. It prints `NEWSIG` for each signature, then `GOODSIG` for a good one or `BADSIG`, `ERRSIG`, `EXPSIG`, `EXPKEYSIG` or `REVKEYSIG`. `VALIDSIG` carries the signing key's fingerprint, the signature class as its ninth field and the primary key's fingerprint as its tenth.
- `gpg --dearmor` turns a file of one or more armored key blocks into one binary keyring, passes a binary keyring through unchanged, refuses a file without OpenPGP data, and starts no agent. `gpg --import` into a new home starts a `gpg-agent` that outlives the command.
- `git push --force-with-lease=<ref>:<expect>` refuses to update `<ref>` on the remote unless it holds `<expect>`, and its documentation adds that an empty `<expect>` requires the ref not to exist. `git push` to a local path updates `refs/remotes/<remote>/<branch>` when the remote's fetch refspec maps it.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Key.** The keys that may sign a landing are the OpenPGP public keys in the file `--signers-file` names, armored or binary, which the modules set from `signersFile`. The host's operator writes that file into the host's configuration. No protocol method writes it, so neither a client nor the coordinator can add a key. Each daemon belongs to one tenant, and in M1 the tenant has one owner, so the file lists the owner's keys. A daemon without the file rejects every signature. The daemon reads the file at each verification, so an edited file takes effect without a restart.

**Verification.** Verification is the last check of the judgment of ADR 0072. After the binding and the header pass, the daemon writes the payload and the signature into a scratch directory `landing-<uuid>` of mode 0700 in its state directory, builds a keyring there from the signers file with `gpg --dearmor`, and runs `gpgv` with that keyring. It accepts exactly one signature with `GOODSIG` and a `VALIDSIG` of class `00`, and refuses any answer with `BADSIG`, `ERRSIG`, `EXPSIG`, `EXPKEYSIG` or `REVKEYSIG`. The fingerprint of the primary key names the signer in the log and in the pull request. A signature from any other key, or over other bytes, makes the outcome `rejected`. The scratch directory goes once the check ends. `gpgv` checks the same bytes `git verify-commit` hands to its signature program under ADR 0067, so the verdict is the one git reaches on the landed commit.

**Landing.** An accepted answer starts the landing in the background, against the remote `origin` of the registered repository.

1. `git hash-object -t commit -w` writes the signed commit.
2. `git ls-remote` reads the target. When it no longer names the parent of the binding, the landing stops before anything is pushed.
3. The commit goes to `refs/heads/angelia/<task>` with a lease on the value `git ls-remote` read for that branch, or on its absence.
4. A remote at `github.com`, in its SSH, `ssh://` or HTTPS form, names a GitHub repository. Its landing needs the GitHub client of ADR 0052, and without a token it stops. It opens a pull request from the task branch into the target, titled with the first line of the message. Every 30 seconds it reads the required checks of the target branch on the commit, until they pass. A failed check stops the landing, and so do checks that have not passed after six hours. A remote anywhere else has no forge, so it gets no pull request and no checks.
5. The commit goes to the target with `--force-with-lease=<target>:<parent>`, so a target that moved since step 2 refuses the push.
6. On GitHub the daemon reads the pull request for up to two minutes until the forge marks it merged. Only the log records the result, since the target already holds the commit.
7. In a jj repository the daemon runs `jj git import` at the repository root.

The pushes use the git credentials of the user the daemon runs as, under ADR 0022, and the GitHub token serves the API alone.

**Task state.** The daemon reports the task with `task/report` as `landing` when it accepts the answer, as `landed` once the target holds the commit, and as `review` when the landing stops. A task has one landing at a time, and `landing/start` for a task whose landing runs is refused with `error_code::WORKSPACE_REFUSED`.

**Configuration.** `angelia-daemon run` gains `--signers-file` with `ANGELIA_DAEMON_SIGNERS_FILE`, and `--github-token-file` with `ANGELIA_DAEMON_GITHUB_TOKEN_FILE`, read through the loader of ADR 0012 with the credential `githubToken` winning. The shared module options gain `signersFile`, which may sit in the Nix store since it holds public keys, and `githubTokenFile`, which may not. Under systemd the token reaches the daemon through `LoadCredential`, and under launchd as `--github-token-file`. `daemon-tools` gains GnuPG for `gpg` and `gpgv`, with 2.4.9 as its floor.

## Consequences

A native client that answers first with its own key consumes the nonce and lands nothing, and the user starts the landing again. A `signing_completed` row in the audit log of ADR 0072 now means the signature verified against a key of the daemon's signers file.

GitHub shows the landed commit as verified only when the signing key is on the committer's GitHub account and the committer's email is verified there. The daemon does not compare the committer's email with the key's user IDs, so the manual check of issue #47 confirms the result on GitHub.

The reason a landing stopped reaches the daemon's log, while a client sees only the task return to `review`. A notification that carries the reason is left to a later issue. The coordinator does not yet write the `landed` audit action of ADR 0054.

A landing lives in the daemon's memory. A restart during one loses it and leaves the task `landing`, which the client can move back to `review`. The signed commit may then already be on the task branch, and a new landing needs a new signature.

The wait for the checks holds no request open, since it runs in the background. A target that moves while the checks run costs one CI run and a new landing.

The NixOS VM test lands on a bare remote in the state directory, and the unit tests cover the forge path with a stand-in `Forge`. No test reaches GitHub.

ADR 0020 is amended to verify before the object is written, and ADR 0072 is amended for the signers file.
