# 0019. Agent permissions and approval rules

- Status: Accepted
- Date: 2026-12-19
- Amended: 2026-12-26, Plan only allowed before a sandbox tier under ADR 0060
- Amended: 2026-12-29, the coordinator answers each rule match under ADR 0081

## Context

A daemon that runs agent-generated code with repository credentials is a remote code execution service by design. Agents offer modes that skip permission prompts, and those modes are only safe inside a sandbox. Sandbox tiers arrive in M3.

Approval prompts reach the user many times in a session, and answering the same prompt repeatedly is tedious. Claude Code and Codex each expose their own approval options, and those options differ in scope.

## Decision

Until a sandbox tier backs it, agents run only in their default approval mode. The daemon refuses to start an agent in any mode that skips permissions. From M3 a skip-permissions mode is allowed only inside a sandbox tier, and never on the bare host.

**Amendment under ADR 0060.** [ADR 0060](0060-client-settings.md) also allows Plan only before M3, since it permits less than the default mode. In Plan only the daemon runs the agent in its harness's read-only mode and denies every approval for a file change without asking. The denial is an automatic answer, so it is recorded as an approval item and written to the audit log, as an answer by a rule is. The default scope of a rule stays the current task, and no setting changes it.

Every tool approval goes to the UI as a server-initiated request, per [ADR 0008](0008-wire-protocol.md).

Angelia keeps its own approval rules on top of the vendors' options. When answering a prompt the user can approve once, approve for a file, approve for a directory, or remember the decision. A rule's default scope is the current task, and remembering widens it to the repository for that user. The daemon answers later prompts that match a rule without asking. Vendor-native options pass through where a vendor offers them.

Rules are stored in the coordinator. Every automatic answer is written to the audit log described in [ADR 0014](0014-observability-and-audit.md). The UI lists active rules so the user can revoke them.

## Consequences

Approval behavior is the same across Claude Code, Codex and later ACP agents, because the rules live in Angelia and not in each vendor. The first slice is slower to drive than an agent in a skip-permissions mode, which is the intended trade until M3. Because the coordinator holds the rules and the daemon applies them, the daemon needs the current rules for its tenant and must re-fetch them on reconnect.

**Amendment under ADR 0081.** [ADR 0081](0081-approval-rules-on-the-coordinator.md) keeps no copy of the rules on the daemon. The daemon asks the coordinator for a match before each prompt, and the coordinator audits the answer before returning the rule, so nothing is fetched on reconnect and a revocation takes effect at once.
