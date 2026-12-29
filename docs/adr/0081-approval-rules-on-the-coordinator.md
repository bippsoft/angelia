# 0081. Approval rules on the coordinator

- Status: Accepted
- Date: 2026-12-29

## Context

[ADR 0019](0019-agent-permissions-and-approval-rules.md) lets the user answer a tool approval once, for a file, for a directory, or remembered for the repository. It stores the rules in the coordinator, has the daemon answer later prompts that match a rule without asking, and writes every automatic answer to the audit log of [ADR 0014](0014-observability-and-audit.md). Its consequences expect the daemon to hold the current rules of its tenant and to fetch them again on every reconnect. Issue #40 builds the rules, and it asks that they can be listed and revoked over the protocol.

The adapters of [ADR 0070](0070-claude-code-sessions.md) and [ADR 0071](0071-codex-adapter.md) offered only the `once` scope until now. [ADR 0074](0074-permission-prompts-within-the-tool-timeout.md) bounds each Claude Code prompt by the tool timeout. The coordinator router of [ADR 0008](0008-wire-protocol.md) reads routing alone, and it writes `routing.client` on every message from a client. The audit log of [ADR 0038](0038-audit-log-storage.md) is append-only, and its actions and subject kinds are closed sets that a migration extends.

A copy of the rules on the daemon has two faults. A revocation reaches the daemon only after its next fetch or push, so a revoked rule can still answer a prompt. The audit event would be written by the daemon after the answer took effect, and a daemon that is offline at that moment would have to queue it.

## Decision

The coordinator holds the rules and answers each match itself. Before the daemon asks the user, it sends `rule/match` to the coordinator with the task, the approval item and the call. The coordinator finds the matching rule, appends the audit event of the answer in the same transaction, and returns the rule. The daemon then answers the agent with the first option of the rule's effect. A rule takes effect only after its answer is audited, and a revoked rule stops answering at once. The daemon waits 10 seconds for the match. Without an open connection to the coordinator, or without a result in time, it asks the user as before. A `rule/match` request is not sent again on reconnect.

A rule has a scope, a target and an effect. The scope `task` answers in the task where the rule was made. The scope `repository` answers in every task of the same daemon and repository that the rule's user created. The target is a call, a file or a directory of the tool that asked. A call matches the same tool with the same input. A file matches a call on that path alone, and a directory matches a call whose paths all lie inside it, with `.` covering the workspace. The effect allows or rejects. A rule that rejects wins over one that allows, and among rules of one effect the oldest wins.

The daemon derives the call from the agent's request. Claude Code file tools give the path relative to the workspace, and Bash gives its command alone. Codex commands give the command, and Codex file changes give the paths of the diff. A call on one file is offered for that file and for its parent directory. A call on several files is offered for their common directory. Any other call is offered for the call itself. Each target is offered for the task and for the repository, after `once`.

The daemon cannot name a user. When a client's answer to an `approval/request` passes the coordinator, the coordinator records the user of that connection under the daemon, the client and the request id, for 10 minutes. The daemon then sends the `approval/report` notification with the effect and scope of the answer. The coordinator takes the recorded user, writes `approval_allowed` or `approval_rejected` by that user, and for a task or repository scope creates the rule and writes `rule_created`. A report with no recorded answer is dropped. The daemon accepts an answer only under the kind of its pending request, and an answer to a request it sent to the coordinator only without a client, so a client cannot forge a match.

`rule/list` returns the rules of the tenant oldest first, and `rule/revoke` deletes one and writes `rule_revoked` by the user who revoked it. Both need the permission to use the tenant's daemons under [ADR 0051](0051-routing-between-clients-and-daemons.md). Revoking an unknown rule answers `-32010`, named `RULE_UNKNOWN`. Migration `0009` adds the `approval_rules` table, the audit actions `rule_created` and `rule_revoked`, and the subject kind `rule`. SQLite writes the match and the revocation on the durable connection of [ADR 0056](0056-sqlite-synchronous-setting.md), since a revocation withdraws a grant. Postgres takes a shared lock on the matched rule and an exclusive lock on the revoked one, so a match never answers with a rule whose revocation has committed.

## Consequences

The daemon keeps no copy of the rules and fetches nothing on reconnect, which departs from the last sentence of ADR 0019. Each prompt costs one round trip to the coordinator before it reaches the user. A daemon without a coordinator asks the user for every prompt, which is safe, since rules only ever skip a question.

Answers given by a person are now audited as well, under the user the coordinator saw answer. A daemon that loses its connection between the answer and the report loses that audit event and the rule the answer asked for. The user is asked again at the next matching prompt.

A rule on the call of a command matches that exact command. A rule for a directory covers file tools and file changes inside it, and never a command, since a command names no path the daemon can check.
