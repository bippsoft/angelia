# 0076. Verified landing by fast-forward

- Status: Accepted
- Date: 2026-12-28
- Amended: 2026-12-29, the committer email must be a user ID of the signing key under #169
- Amended: 2026-12-29, the landing that a report of `landed` carries
- Amended: 2026-12-29, the reason a landing stopped reaches clients under ADR 0085
- Amended: 2026-12-29, a failed import after the fast-forward leaves the task `landed` under #187

## Context

[ADR 0020](0020-landing-flow.md) ends a landing with five steps on the daemon. It inserts the signature, verifies it, pushes the commit to `angelia/<task>` and opens a pull request, fast-forwards the target once the required checks pass, and runs `jj git import` in a jj repository. [ADR 0067](0067-landing-commit.md) builds the payload and the signed commit. [ADR 0072](0072-bound-signing-requests.md) relays the signing request and accepts the first answer whose binding is unchanged and whose signature fits the header. [ADR 0052](0052-forge-trait-and-github-client.md) gives the daemon a `Forge` for the pull request and the checks, with the user's own token. [ADR 0005](0005-signed-fast-forward-landing-for-this-repository.md) reserves the signature for a human with their own key, so the daemon verifies a signature and never holds a key. Issue #47 adds these steps.

ADR 0072 has the coordinator treat any connection with `Authorization: Bearer` and no `Origin` as native. Any such client of the tenant can answer a `signing/request` first, and the first answer consumes the nonce. A check that some valid signature exists would let such a client land a commit signed with its own key. The verification has to name the keys a landing may be signed with.

GitHub marks a signed commit verified only when the committer email is a user ID of the signing key and a verified email of the GitHub account that holds the key. A signature can verify on the daemon and still show as unverified on GitHub, as issue #169 records.

The pinned GnuPG 2.4.9, `git` 2.56.1 and `jj` 0.48.0 behave as follows, as running them shows.

- `gpgv --keyring <file> --status-fd 1 <signature> <data>` checks a detached signature against the keys of a binary keyring and starts no agent. It prints `NEWSIG` for each signature, then `GOODSIG` for a good one or `BADSIG`, `ERRSIG`, `EXPSIG`, `EXPKEYSIG` or `REVKEYSIG`. `VALIDSIG` carries the signing key's fingerprint, the signature class as its ninth field and the primary key's fingerprint as its tenth.
- `gpg --dearmor` turns a file of one or more armored key blocks into one binary keyring, passes a binary keyring through unchanged, refuses a file without OpenPGP data, and starts no agent. `gpg --import` into a new home starts a `gpg-agent` that outlives the command.
- `gpg --no-default-keyring --keyring <file> --with-colons --fixed-list-mode --list-keys` lists the keys of a binary keyring and starts no agent. Each key opens with a `pub` record whose next `fpr` record holds the primary key's fingerprint in its tenth field. A `uid` record holds the user ID in its tenth field and its validity in its second, which is `r` for a revoked user ID, and the listing keeps revoked user IDs.
- `jj` imports the refs of git in a colocated repository at the start of a command that snapshots the working copy, such as `jj op log` or `jj workspace add`. A command with `--ignore-working-copy` imports nothing.
- `git push --force-with-lease=<ref>:<expect>` refuses to update `<ref>` on the remote unless it holds `<expect>`, and its documentation adds that an empty `<expect>` requires the ref not to exist. `git push` to a local path updates `refs/remotes/<remote>/<branch>` when the remote's fetch refspec maps it.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Key.** The keys that may sign a landing are the OpenPGP public keys in the file `--signers-file` names, armored or binary, which the modules set from `signersFile`. The host's operator writes that file into the host's configuration. No protocol method writes it, so neither a client nor the coordinator can add a key. Each daemon belongs to one tenant, and in M1 the tenant has one owner, so the file lists the owner's keys. A daemon without the file rejects every signature. The daemon reads the file at each verification, so an edited file takes effect without a restart.

**Verification.** Verification is the last check of the judgment of ADR 0072. After the binding and the header pass, the daemon writes the payload and the signature into a scratch directory `landing-<uuid>` of mode 0700 in its state directory, builds a keyring there from the signers file with `gpg --dearmor`, and runs `gpgv` with that keyring. It accepts exactly one signature with `GOODSIG` and a `VALIDSIG` of class `00`, and refuses any answer with `BADSIG`, `ERRSIG`, `EXPSIG`, `EXPKEYSIG` or `REVKEYSIG`. The fingerprint of the primary key names the signer in the log and in the pull request. A signature from any other key, or over other bytes, makes the outcome `rejected`. The scratch directory goes once the check ends. `gpgv` checks the same bytes `git verify-commit` hands to its signature program under ADR 0067, so the verdict is the one git reaches on the landed commit.

**Committer.** The committer email of a landing must be a user ID of the key that signs it. After `gpgv` accepts a signature, the daemon lists the user IDs of the keyring in the same scratch directory with `gpg --list-keys`, and the outcome is `rejected` unless the committer email is the email of a user ID of the signing primary key. The email of a user ID is the text inside its last pair of angle brackets, or the whole user ID when it has none. The comparison ignores ASCII case, and a revoked, expired or invalid user ID counts as none. The reason names the email and the key. `landing/start` applies the same rule to every key of the signers file before it builds the commit. It refuses an email that no key holds, and a signers file it cannot read, with the new `error_code::COMMITTER_REFUSED`, -32011, whose message the client shows. A daemon without the signers file skips that check, since it rejects every signature. `signing/request` gains `committer`, the committer of the payload as a `CommitPerson`, so a native client can compare its email with the user IDs of the key it signs with and warn before the user signs. Both checks come before anything is written or pushed.

**Landing.** An accepted answer starts the landing in the background, against the remote `origin` of the registered repository.

1. `git hash-object -t commit -w` writes the signed commit.
2. `git ls-remote` reads the target. When it no longer names the parent of the binding, the landing stops before anything is pushed.
3. The commit goes to `refs/heads/angelia/<task>` with a lease on the value `git ls-remote` read for that branch, or on its absence.
4. A remote at `github.com`, in its SSH, `ssh://` or HTTPS form, names a GitHub repository. Its landing needs the GitHub client of ADR 0052, and without a token it stops. It opens a pull request from the task branch into the target, titled with the first line of the message. Every 30 seconds it reads the required checks of the target branch on the commit, until they pass. A failed check stops the landing, and so do checks that have not passed after six hours. A remote anywhere else has no forge, so it gets no pull request and no checks.
5. The commit goes to the target with `--force-with-lease=<target>:<parent>`, so a target that moved since step 2 refuses the push.
6. On GitHub the daemon reads the pull request for up to two minutes until the forge marks it merged. Only the log records the result, since the target already holds the commit.
7. In a jj repository the daemon runs `jj git import` at the repository root.

The target holds the commit after step 5, so nothing after it stops the landing. A merge the forge does not mark in step 6 reaches the log. So does a failed import in step 7, and the daemon keeps the repository root in memory as owing one. The next `landing/start` on that repository, and the next landing before its first step, run `jj git import` again, and a failure leaves the import owed and lets the operation go on.

The pushes use the git credentials of the user the daemon runs as, under ADR 0022, and the GitHub token serves the API alone.

**Task state.** The daemon reports the task with `task/report` as `landing` when it accepts the answer, as `landed` once the target holds the commit, whether or not the import of step 7 succeeds, and as `review` when the landing stops before that. The report of `landed` carries the repository and target of the binding, the landed commit and the primary key fingerprint the verification returned, and the coordinator writes them to its `landed` audit event under ADR 0054. A task has one landing at a time, and `landing/start` for a task whose landing runs is refused with `error_code::WORKSPACE_REFUSED`.

**Configuration.** `angelia-daemon run` gains `--signers-file` with `ANGELIA_DAEMON_SIGNERS_FILE`, and `--github-token-file` with `ANGELIA_DAEMON_GITHUB_TOKEN_FILE`, read through the loader of ADR 0012 with the credential `githubToken` winning. The shared module options gain `signersFile`, which may sit in the Nix store since it holds public keys, and `githubTokenFile`, which may not. Under systemd the token reaches the daemon through `LoadCredential`, and under launchd as `--github-token-file`. `daemon-tools` gains GnuPG for `gpg` and `gpgv`, with 2.4.9 as its floor.

## Consequences

A native client that answers first with its own key consumes the nonce and lands nothing, and the user starts the landing again. A `signing_completed` row in the audit log of ADR 0072 now means the signature verified against a key of the daemon's signers file.

GitHub shows the landed commit as verified only when the signing key is on the committer's GitHub account and the committer's email is verified there. The daemon checks that the email is a user ID of the key and cannot see the account, so the manual check of issue #47 still confirms the result on GitHub. Whether GitHub ignores case when it compares the email is not confirmed. A rejection at verification reaches the audit log through `signing/report`, and every client of the tenant as the stop `signature_rejected` of [ADR 0085](0085-reasons-a-landing-stopped.md), while a refusal of `landing/start` reaches the client that started the landing. A signers file whose keys lack the owner's committer email refuses every landing until the operator adds a key that holds it.

The protocol gains `SigningRequestParams.committer` and `error_code::COMMITTER_REFUSED`. `just codegen` carries the field into `packages/protocol`, and `packages/client` gains `errorCode.committerRefused`.

The reason a landing stopped reaches the daemon's log. Under ADR 0085 the report of `review` that ends a landing also carries a stable code and a message, which the coordinator keeps on the task for every client of the tenant until the next landing starts.

A failed import leaves the remote bookmark of the target in jj, such as `main@origin`, at the parent until an import runs. A restart loses the owed import, while any `jj` command that snapshots the root imports by itself, as the user's own `jj` at the root does. Until then a `jj` command of the daemon with `--ignore-working-copy` reads the refs from before the landing.

A landing lives in the daemon's memory. A restart during one loses it and leaves the task `landing`, which the client can move back to `review`. The signed commit may then already be on the task branch, and a new landing needs a new signature.

The wait for the checks holds no request open, since it runs in the background. A target that moves while the checks run costs one CI run and a new landing.

The NixOS VM test lands on a bare remote in the state directory, and the unit tests cover the forge path with a stand-in `Forge`. No test reaches GitHub.

ADR 0020 is amended to verify before the object is written, and ADR 0072 is amended for the signers file and for the committer.
