// The answers of the approval dock and the ask form under ADR 0019, ADR 0026
// and ADR 0081. The daemon offers `once` and a `task` and a `repository`
// scope for each target of the call, and it accepts only a scope it offered,
// so every scope the dock sends is one of the request's own, unchanged. The
// dock shows the targets as choices beside Once, and Remember picks the
// `repository` scope of the chosen target in place of its `task` scope.
import type {
  Answer,
  ApprovalOption,
  ApprovalPrompt,
  ApprovalScope,
  Choice,
  Question,
  RuleTarget,
} from "@angelia/protocol";

/** One target the request offers a rule for, with its two scopes. */
export interface ScopeTarget {
  /** Tells the targets of one request apart. */
  key: string;
  target: RuleTarget;
  task: ApprovalScope | undefined;
  repository: ApprovalScope | undefined;
}

/** What the dock has chosen, which starts as Once. */
export interface ScopeSelection {
  /** The key of the chosen target, absent for Once. */
  target: string | undefined;
  /** Whether the rule answers in the repository and not in the task alone. */
  remember: boolean;
}

export const ONCE: ScopeSelection = { target: undefined, remember: false };

const keyOf = (value: RuleTarget | ApprovalScope): string =>
  JSON.stringify(value);

/** The targets of `prompt` in the order the daemon offered them. */
export function scopeTargets(prompt: ApprovalPrompt): ScopeTarget[] {
  const targets = new Map<string, ScopeTarget>();
  for (const scope of prompt.scopes) {
    if (scope.type === "once") continue;
    const key = keyOf(scope.target);
    const held = targets.get(key) ?? {
      key,
      target: scope.target,
      task: undefined,
      repository: undefined,
    };
    held[scope.type] = scope;
    targets.set(key, held);
  }
  return [...targets.values()];
}

/**
 * The offered scope that `selection` names. A selection the request does not
 * offer falls back to the other scope of its target, and then to Once.
 */
export function scopeOf(
  prompt: ApprovalPrompt,
  selection: ScopeSelection,
): ApprovalScope {
  const target = scopeTargets(prompt).find(
    (held) => held.key === selection.target,
  );
  const once = prompt.scopes.find((scope) => scope.type === "once");
  const chosen =
    target === undefined
      ? once
      : selection.remember
        ? (target.repository ?? target.task)
        : (target.task ?? target.repository);
  return chosen ?? once ?? { type: "once" };
}

/** The selection that names `scope`. */
export function selectionOf(scope: ApprovalScope): ScopeSelection {
  return scope.type === "once"
    ? ONCE
    : { target: keyOf(scope.target), remember: scope.type === "repository" };
}

/**
 * The selection after `selection`, stepping through every offered scope in
 * the order Once, then each target in the task, then each target in the
 * repository, and back to Once.
 */
export function nextScope(
  prompt: ApprovalPrompt,
  selection: ScopeSelection,
): ScopeSelection {
  const targets = scopeTargets(prompt);
  const order: ApprovalScope[] = [
    ...prompt.scopes.filter((scope) => scope.type === "once"),
    ...targets.flatMap((target) => (target.task ? [target.task] : [])),
    ...targets.flatMap((target) =>
      target.repository ? [target.repository] : [],
    ),
  ];
  if (order.length === 0) return ONCE;
  const current = keyOf(scopeOf(prompt, selection));
  const at = order.findIndex((scope) => keyOf(scope) === current);
  const next = order[(at + 1) % order.length] ?? order[0];
  return next === undefined ? ONCE : selectionOf(next);
}

/** The option that Approve or Deny sends, the vendor's plain one first. */
export function answerOption(
  prompt: ApprovalPrompt,
  effect: "allow" | "reject",
): ApprovalOption | undefined {
  const { options } = prompt;
  return (
    options.find((option) => option.kind === `${effect}_once`) ??
    options.find((option) => option.kind.startsWith(effect))
  );
}

/** The vendor's other options, which pass through beside Approve and Deny. */
export function otherOptions(prompt: ApprovalPrompt): ApprovalOption[] {
  const shown = [answerOption(prompt, "allow"), answerOption(prompt, "reject")];
  return prompt.options.filter((option) => !shown.includes(option));
}

/** The words a target reads as in the dock, and the path it names. */
export function targetLabel(target: RuleTarget): {
  label: string;
  path: string | undefined;
} {
  switch (target.type) {
    case "call":
      return { label: "This call", path: undefined };
    case "file":
      return { label: "This file", path: target.path };
    case "directory":
      return {
        label: "This directory",
        path: target.path === "." ? "the workspace" : `${target.path}/`,
      };
  }
}

/** What the scope `scope` covers, as one sentence for the dock. */
export function describeScope(scope: ApprovalScope): string {
  if (scope.type === "once") return "Applies to this call only.";
  const { label, path } = targetLabel(scope.target);
  const what = `${label.replace(/^This/, "this")}${path === undefined ? "" : ` ${path}`}`;
  return scope.type === "task"
    ? `Saved as a rule for ${what} until this task ends.`
    : `Saved as a rule for ${what} in every task of yours in this repository.`;
}

/** The user's answer to one question while the form is open. */
export interface QuestionDraft {
  /** The ids of the chosen choices. */
  choices: readonly string[];
  /** Whether Other is chosen, for one choice among several with own words. */
  other: boolean;
  text: string;
}

/**
 * Whether the question offers Other as a choice of its own, which a single
 * choice question with free text does. A multiple choice question shows the
 * text field beside its choices, and a question without choices is text.
 */
export function hasOther(question: Question): boolean {
  return (
    question.free_text === true &&
    question.multiple !== true &&
    (question.choices ?? []).length > 0
  );
}

/** Whether the question shows a text field once `draft` holds. */
export function takesText(question: Question, draft: QuestionDraft): boolean {
  if ((question.choices ?? []).length === 0) return true;
  if (question.free_text !== true) return false;
  return question.multiple === true || draft.other;
}

/** A draft with the agent's recommended choices preselected. */
export function draftOf(question: Question): QuestionDraft {
  const offered = new Set((question.choices ?? []).map((choice) => choice.id));
  const recommended = (question.recommended ?? []).filter((id) =>
    offered.has(id),
  );
  return {
    choices: question.multiple === true ? recommended : recommended.slice(0, 1),
    other: false,
    text: "",
  };
}

/** Whether the agent recommends `choice`. */
export function isRecommended(question: Question, choice: Choice): boolean {
  return (question.recommended ?? []).includes(choice.id);
}

/**
 * The draft after the user picks `choice`, or Other when it is `undefined`.
 * One choice replaces the last, and a multiple choice question toggles it.
 */
export function pick(
  question: Question,
  draft: QuestionDraft,
  choice: string | undefined,
): QuestionDraft {
  if (choice === undefined) return { ...draft, choices: [], other: true };
  if (question.multiple !== true)
    return { ...draft, choices: [choice], other: false };
  return {
    ...draft,
    choices: draft.choices.includes(choice)
      ? draft.choices.filter((id) => id !== choice)
      : [...draft.choices, choice],
  };
}

/**
 * The answers the form sends, one for each question the user answered, in
 * the agent's order. A question left blank has no answer, and Skip sends
 * none at all.
 */
export function answersOf(
  questions: readonly Question[],
  drafts: ReadonlyMap<string, QuestionDraft>,
): Answer[] {
  const answers: Answer[] = [];
  for (const question of questions) {
    const draft = drafts.get(question.id) ?? draftOf(question);
    const offered = new Set(
      (question.choices ?? []).map((choice) => choice.id),
    );
    const choices = draft.other
      ? []
      : draft.choices.filter((id) => offered.has(id));
    const text = takesText(question, draft) ? draft.text.trim() : "";
    if (choices.length === 0 && text === "") continue;
    answers.push({
      question: question.id,
      choices,
      ...(text === "" ? {} : { text }),
    });
  }
  return answers;
}
