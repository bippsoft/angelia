# 0085. Reasons a landing stopped

- Status: Accepted
- Date: 2026-12-29
- Amended: 2026-12-29, a failed import after the fast-forward is no stop under #187

## Context

[ADR 0076](0076-verified-landing-by-fast-forward.md) lands a signed commit in the background on the daemon and reports the task with `task/report` as `landing`, then as `landed` or back to `review`. The reason a landing stopped reaches only the daemon's log. A client sees the task return to `review` and cannot tell whether the target moved, a required check failed, the checks ran out of time, the remote refused a push or the signature was rejected. Issue #170 asks for a stable code and a message that reach every client of the tenant, and for the web client to show the reason on the task until the next landing starts.

A rejected or declined answer to `signing/request` never moves the task, since the daemon reports `landing` only once it accepts an answer under [ADR 0072](0072-bound-signing-requests.md). The task waits in `review` while the request is open. Its outcome reaches the coordinator in `signing/report`, which names the nonce and not the task, and the coordinator audits it without telling clients.

[ADR 0054](0054-tasks-and-their-lifecycle.md) makes the coordinator the source of truth for tasks and pushes each stored change to the subscribed clients of the tenant with `task/changed`. A client lists the tasks again after each connect. [ADR 0078](0078-environment-records-on-the-daemon.md) keeps per-task records on the daemon instead, which a client reads after each connect with its own method.

No other tool's source was studied, so ADR 0003 calls for no specification step.

## Decision

**Codes.** `angelia_protocol::task::LandingStopCode` names why a landing stopped.

| Code                 | When                                                                                                                              |
| -------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| `target_moved`       | The target no longer holds the parent the signer saw, before the first push or after the lease of the fast-forward failed         |
| `checks_failed`      | A required check failed on the commit                                                                                             |
| `checks_timed_out`   | The required checks did not pass within six hours                                                                                 |
| `push_refused`       | The remote refused the push to the task branch or to the target, for any reason but a moved target                                |
| `signature_rejected` | The answer to the signing request failed the judgment of ADR 0072, including the verification and the committer check of ADR 0076 |
| `signing_declined`   | The signer declined the signing request                                                                                           |
| `no_forge`           | The remote is on GitHub and the daemon has no GitHub token                                                                        |
| `forge_failed`       | A call to the forge failed, other than a transient read of the checks, which the daemon repeats                                   |
| `failed`             | Any other failure on the daemon before the target holds the commit, such as a local `git` command or the state directory          |

A landing stops only before the target holds the signed commit. A failed `jj git import` after the fast-forward reports `landed` under ADR 0076 and carries no stop.

`LandingStopped` holds the code and a message, which is the daemon's error as its log writes it, cut at 2,000 bytes on a character boundary and never empty. A refused push carries the output of the remote, so a hook's reason reaches the client.

**Report.** `TaskReport` gains the optional `stopped`, and a report that carries it names `review`. The daemon sends it when a landing it runs stops, and after it sends `signing/report` for a rejected or declined answer to a request that was pending. An answer to a nonce that is not pending names no task, so it reports no stop. A task whose landing runs keeps it, so an answer that raced that landing reports no stop either.

**Storage.** The coordinator keeps the stop on the task. Migration `0011_landing_stopped.sql` adds `landing_stop_code` and `landing_stop_message` to `tasks` in both backends, set and cleared together. `TaskChange` gains `stopped`, and `update_task` stores it only when the change leaves the task in `review`, under the lock it already takes. Any other change with a stop fails with `StorageError::InvalidLanding`. A move to `landing` clears the stop, and every other change keeps it. A stop is written at `NORMAL` under ADR 0056, since the daemon's log keeps the reason and a lost stop costs only the message.

**Coordinator.** A report with `stopped` for a task in `landing` moves it to `review` with the stop. For a task in `review` it stores the stop without a move, which raises the revision. For a task in any other state the coordinator drops the stop and logs it, since the user has moved on from that landing. `Task` gains the optional `landing_stopped`, so `task/list` and `task/changed` carry the stop to every client of the tenant, and a client that connects later reads it from the listing.

**Web client.** The task page shows a panel above the chat while the task carries a stop. Its heading names the code in words, its body holds the message, and it leaves the page when `task/changed` brings the task without one.

## Consequences

The reason a landing stopped survives a reload and a restart of the coordinator, and it needs no daemon method and no read after each connect. The daemon's log keeps the full reason. A stop reaches the coordinator only while the daemon is connected, as the report of `landed` does under ADR 0054, so a lost report leaves the task in `landing` with no reason.

A signing request that expires unanswered settles on neither side and reports no stop, so the task keeps the reason of an earlier landing, if any. A request a new `landing/start` replaced reports nothing either. The reason stays through a return of the task to `running`, since the next landing is what clears it.

The message is the daemon's text and may name refs, commits, key fingerprints, emails and the output of the remote. Every client of the tenant already sees the task, and the owner reads the same text in the daemon's log.

The protocol gains `LandingStopCode`, `LandingStopped`, `TaskReport.stopped` and `Task.landing_stopped`, and `just codegen` carries them into `packages/protocol`. No error code is added. ADR 0076 is amended to point here from its consequence about the daemon's log, and ADR 0054 for the stop a task carries.
