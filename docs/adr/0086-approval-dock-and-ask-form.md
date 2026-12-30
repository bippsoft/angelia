# 0086. Approval dock and ask form

- Status: Accepted
- Date: 2026-12-29
- Amended: 2026-12-29, the daemon takes only a result as the answer, and a page that reads a thread receives its waiting requests, under ADR 0089

## Context

Issue #58 shows the approval requests of a task in a dock with Approve, Deny and the rule scopes, and renders the agent's questions as a form with its recommendation preselected. Approve and Deny need shortcuts, the scopes Once, File, Directory and Remember must create rules, and the form must take single choice, multiple choice and text questions. The tests run in Playwright with fixtures of the fake agent.

[ADR 0026](0026-chat-surface.md) puts an approval dock and an inline form for agent questions in the first slice. [ADR 0059](0059-interface-design.md) places the approval card and the question card inside the chat column and has the approval card offer the scopes of [ADR 0019](0019-agent-permissions-and-approval-rules.md), following that record where a mockup differs. The Main mockup draws the approval card with a warning border and a `warning_tint` head, the call in the code face, and the actions Approve once, an Allow for menu and Deny. Its question card shows the choices with one marked Recommended, then Answer and Skip.

[ADR 0081](0081-approval-rules-on-the-coordinator.md) has the daemon offer `once` and a `task` and a `repository` scope for each target of a call. A call on one file offers that file and its parent directory, a call on several files offers their common directory, and any other call offers the call itself. The daemon accepts an answer only when it names an offered option and an offered scope, and it reports the answer with `approval/report`, after which the coordinator stores a rule for a scope other than `once`. A rule allows or rejects.

The daemon sends `approval/request` and `ask/request` to every client of the tenant and takes the first answer it receives, an error answer included. It sends a request that still waits again under the same id each time its own connection to the coordinator opens, and not when a client connects. It records each request as an `approval` or `ask_form` item that is `pending` until it is answered or withdrawn. The Claude adapter and the Codex adapter set no `recommended` choices on a question today. The Claude adapter turns each choice an answer names into its label and appends the answer's text, and both adapters read an empty list of answers as no answer.

The command registry of [ADR 0048](0048-token-themes-glyph-sets-and-command-registry.md) applies a shortcut without Control, Alt or Meta only outside a text field, and the composer of #59 holds focus while the user works. `main` already binds `Alt+N` to `task.new`, and #59 binds `Alt+C`, `Alt+P` and `Alt+S`.

No other tool's source was studied, so [ADR 0003](0003-clean-room-specifications.md) calls for no specification step.

## Decision

**Requests.** `apps/web/src/approvals.ts` answers `approval/request` and `ask/request` for the whole page. Each request waits under its task, which is `routing.thread`, and its item until the user acts. The answer leaves through the handler's promise, so it keeps the request's routing and its id. An `item/updated` that moves the item out of `pending`, or a `turn/completed` for its turn, removes the request without an answer, since any answer, an error included, would count as the user's if it reached the daemon first. The chat also hides a request whose item its thread shows as answered. A request sent again under the same id takes the place of the first one and keeps the form the user has filled in. The answer buttons are disabled while the connection is down, since the protocol client drops an answer it cannot send.

**Dock.** `ApprovalDock` in `apps/web/src/routes/approval-dock.tsx` sits at the foot of the chat column, above the composer, and shows each request of the open task that waits, questions first and then approvals, oldest first. It is a region named Waiting on you, and each card is a region named by its head.

**Approval card.** The head reads Approval needed with the alert icon in `warning` on `warning_tint` and the tool name. The body shows the agent's reason when the vendor reports one, the call's title in the code face, a group named Applies to, a sentence that says what the chosen scope covers, and the actions.

1. **Scopes.** The group holds Once, then one choice for each target the request offers, which reads This call, This file with its path or This directory with its path, where `.` reads the workspace. A checkbox named Remember in this repository picks the `repository` scope of the chosen target in place of its `task` scope. It is disabled for Once and for a target the request offers in only one of the two. Once is chosen first, since ADR 0019 keeps the task as the default of a rule and nothing wider happens without a choice.
2. **Actions.** Approve sends the vendor's first `allow_once` option, or else its first allowing option. Deny sends its first `reject_once` option, or else its first rejecting option. Each sends the chosen scope, so a denial with a scope creates a rule that rejects. The vendor's other options, such as Deny and stop, follow as buttons with the vendor's label and send the same scope.

**Ask card.** The head reads Question from the agent, or the count of questions. Each question is a group whose name is its header and its text. A single choice question shows radio buttons and a multiple choice question checkboxes, each with its label, its description and the Recommended chip on `layer_3` for a choice the agent recommends. The agent's recommended choices start checked, and a single choice question takes the first of them. A single choice question that allows free text adds Other, which opens a text field named Your own answer and replaces the choices. A multiple choice question that allows free text shows that field beside its choices, and a question without choices is a text field named Answer. Answer sends one answer for each question the user answered, in the agent's order, and leaves out a question left blank. Skip, the agent decides, sends no answers. Enter in a text field submits the form.

**Commands.** The first card of each kind registers these commands in the group Approvals and questions while it is mounted.

| Command | Shortcut | Action |
| --- | --- | --- |
| `approval.approve` | `Alt+Y` | Approves the first waiting call |
| `approval.deny` | `Alt+X` | Denies the first waiting call |
| `approval.scope.next` | `Alt+O` | Steps the scope through Once, each target in the task and each target in the repository |
| `ask.answer` | `Alt+Enter` | Sends the answers of the first question card |
| `ask.skip` | `Alt+Shift+Enter` | Skips the first question card |

Each shortcut carries Alt, so it works while the composer has focus. Approve, Deny, Answer and Skip name their shortcut in `aria-keyshortcuts`, and details mode lists the shortcuts below the actions.

**Helpers.** `@angelia/client` holds the logic the dock and the form share with a later native client, in `packages/client/src/approval.ts`. That covers the targets of a request, the offered scope a choice names, the next scope, the option Approve and Deny send, the words of a target and a scope, the preselected draft of a question and the answers a set of drafts sends.

**Browser fixtures.** The daemon test of [ADR 0077](0077-chat-messages-tool-cards-and-thinking.md) also writes `apps/web/e2e/threads/claude-ask-user-question.json` from the fake agent's `ask-user-question` fixture with its allow branch. `apps/web/e2e/approval-dock.spec.ts` cuts a recorded thread back to the moment the adapter asks and has the stand-in daemon send that item's prompt or questions. After an answer with a scope other than Once, the stand-in daemon sends `approval/report` as the real daemon does, and the test reads the rule back with `rule/list`. The fake daemon keeps each answer a client sends to its requests. Questions with recommendations and with several choices are written in the test, since no adapter reports them.

## Consequences

The acceptance criteria of #58 hold in `apps/web/e2e/approval-dock.spec.ts`. It approves a recorded Bash call once, creates a task rule for a file with `Alt+Y`, steps to a repository rule for the workspace with `Alt+O` and denies it with `Alt+X`, removes a request another client answered, and answers single choice, multiple choice, text and skipped forms. `packages/client/src/approval.test.ts` covers the helpers in the `web-test` check.

The dock departs from the Main mockup in four places, as ADR 0059 allows. Approve once, the Allow for menu and Deny become one always visible scope group with Approve and Deny, since ADR 0081 makes a rule that rejects as well as one that allows, and the mockup's README asks that the scope stay visible. The menu entry Until this task ends for this command is the task scope of the call, so it exists only for a call that names no path. The bare keys `y`, `a` and `n` and `Esc` of the mockup's hints become the Alt shortcuts above, since a bare key does not reach the registry from the composer and `Alt+N` is taken. Waiting on you in the inspector still reads the task state alone and links to no card.

Preselection shows only when an adapter fills `recommended`, and neither does today. The Claude tool's options and the Codex questions carry no recommended field, and deriving one, for example from a label, is a change to each adapter.

A page that loads while a request waits does not receive it, since the daemon sends it again only when its own connection opens. The thread shows the item as waiting, and the dock stays empty until the daemon reconnects or the 24 hours of [ADR 0074](0074-permission-prompts-within-the-tool-timeout.md) end. Sending waiting requests again to a client that subscribes to the thread would close that gap and is a change to the daemon.

**Amendment under ADR 0089.** The daemon now sends each waiting request of a thread again to the client that reads the thread, under [ADR 0089](0089-delivery-of-approvals-and-questions.md), so a page that loads while a request waits shows it in the dock. The dock needs no change, since a request sent again under the same id already takes the place of the first one.

A client of the tenant that does not handle `approval/request` answers it with method not found, and the daemon takes that error as the answer. The web client and the desktop app share the handler, so no shipped client does that. The browser tests' own task driver does, so the fake daemon waits for the first answer with a result.

**Amendment under ADR 0089.** The daemon now takes only an answer with a result, and it logs an error answer and leaves the request waiting, under [ADR 0089](0089-delivery-of-approvals-and-questions.md). A client without a handler no longer answers for the user, and the fake daemon's wait for a result matches the real daemon.
