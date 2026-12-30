// The composer controls of ADR 0060 over what `harness/list` reports under
// ADR 0080 and ADR 0083. A harness reports its models, the thinking levels
// of each model and the modes it takes, and a control shows only where the
// harness reports it. Angelia defines no models or levels of its own, so
// every id here is the harness's and goes back to the daemon unchanged.
import type {
  Harness,
  HarnessModel,
  Mode,
  Thread,
  ThinkingLevel,
} from "@angelia/protocol";

/** A model named with its harness, as `new_task_model` holds it. */
export interface ModelRef {
  harness: string;
  model: string;
}

/** A level of a model, as `new_task_thinking` holds it. */
export interface LevelRef extends ModelRef {
  level: string;
}

/** The settings of ADR 0060 that choose the first turn of a new task. */
export interface NewTaskDefaults {
  model?: ModelRef | undefined;
  thinking?: LevelRef | undefined;
  mode?: Mode | undefined;
}

/** The `model`, `thinking` and `mode` members of a `turn/start`. */
export interface TurnChoice {
  model?: string;
  thinking?: string;
  mode?: Mode;
}

/** The models a harness reports, empty when it takes no `model`. */
export const modelsOf = (harness: Harness): HarnessModel[] =>
  harness.models ?? [];

/** The modes a harness reports, empty when it takes no `mode`. */
export const modesOf = (harness: Harness): Mode[] => harness.modes ?? [];

/** The levels a model advertises, empty when it takes no `thinking`. */
export const levelsOf = (model: HarnessModel): ThinkingLevel[] =>
  model.levels ?? [];

/** The harness of `agent` among those a daemon reported. */
export function harnessFor(
  harnesses: readonly Harness[] | undefined,
  agent: string,
): Harness | undefined {
  return harnesses?.find((harness) => harness.agent === agent);
}

/** The model the harness runs when a turn names none. */
export function defaultModel(harness: Harness): HarnessModel | undefined {
  return modelsOf(harness).find((model) => model.default);
}

/**
 * `wanted` when `model` advertises it, and otherwise the model's default
 * level, which is `undefined` when the model names none.
 */
export function levelFor(
  model: HarnessModel | undefined,
  wanted: string | undefined,
): string | undefined {
  if (model === undefined) return undefined;
  if (
    wanted !== undefined &&
    levelsOf(model).some((level) => level.id === wanted)
  )
    return wanted;
  return model.default_level ?? undefined;
}

/**
 * The choice of a new task's first turn from the defaults. A stored model
 * applies when the task starts with its harness and the harness still lists
 * it. A stored level applies only to the same harness and model, and when
 * the model no longer advertises it, or the task starts with another model,
 * the turn takes the model's default level. A member the harness does not
 * report is left out, so an older daemon never receives it.
 */
export function newTaskChoice(
  harness: Harness | undefined,
  defaults: NewTaskDefaults,
): TurnChoice {
  if (harness === undefined) return {};
  const choice: TurnChoice = {};
  const stored =
    defaults.model?.harness === harness.agent
      ? modelsOf(harness).find(({ id }) => id === defaults.model?.model)
      : undefined;
  if (stored !== undefined) choice.model = stored.id;
  const model = stored ?? defaultModel(harness);
  const thinking = defaults.thinking;
  const wanted =
    thinking?.harness === harness.agent && thinking.model === model?.id
      ? thinking.level
      : undefined;
  const level = levelFor(model, wanted);
  if (level !== undefined) choice.thinking = level;
  if (defaults.mode !== undefined && modesOf(harness).includes(defaults.mode))
    choice.mode = defaults.mode;
  return choice;
}

/**
 * Whether `model` of `harness` shows in the composer menu. With
 * `composer_models` unset the menu lists every model the harness does not
 * mark hidden, and otherwise only the listed ones.
 */
export function inMenu(
  harness: string,
  model: HarnessModel,
  composerModels: readonly ModelRef[] | undefined,
): boolean {
  if (composerModels === undefined) return !model.hidden;
  return composerModels.some(
    (ref) => ref.harness === harness && ref.model === model.id,
  );
}

/** The model, level and mode a thread runs its next turn with. */
export function threadChoice(thread: Thread | undefined): TurnChoice {
  const choice: TurnChoice = {};
  const model = thread?.model;
  const thinking = thread?.thinking;
  const mode = thread?.mode;
  if (model != null) choice.model = model;
  if (thinking != null) choice.thinking = thinking;
  if (mode != null) choice.mode = mode;
  // A turn notification carries the turn and leaves the thread as it was
  // read, so the latest turn that names a member wins.
  for (const turn of thread?.turns ?? []) {
    if (turn.model != null) choice.model = turn.model;
    if (turn.thinking != null) choice.thinking = turn.thinking;
    if (turn.mode != null) choice.mode = turn.mode;
  }
  return choice;
}

/** What the composer's controls show for one task. */
export interface ComposerControls {
  /** The models of the menu, in the harness's order. Empty hides the menu. */
  models: HarnessModel[];
  /** The model the next turn runs on, when known. */
  model: HarnessModel | undefined;
  /** The levels of that model. Empty hides the thinking control. */
  levels: ThinkingLevel[];
  /** The level the next turn runs with, when known. */
  level: string | undefined;
  /** The model's default level, which the control marks. */
  defaultLevel: string | undefined;
  /** Whether the harness offers Plan only, which shows the switch. */
  planOnly: boolean;
  /** The mode the next turn runs in. */
  mode: Mode;
}

/**
 * The controls of a task's composer. `picked` holds what the user chose in
 * this composer and wins over what the thread records. The menu keeps the
 * current model when `composer_models` leaves it out, so the menu always
 * shows what the task runs on.
 */
export function composerControls(
  harness: Harness | undefined,
  thread: Thread | undefined,
  picked: TurnChoice,
  composerModels: readonly ModelRef[] | undefined,
): ComposerControls {
  const recorded = threadChoice(thread);
  const models = harness === undefined ? [] : modelsOf(harness);
  const modelId =
    picked.model ??
    recorded.model ??
    (harness === undefined ? undefined : defaultModel(harness)?.id);
  const model = models.find(({ id }) => id === modelId);
  const menu = models.filter(
    (candidate) =>
      candidate === model ||
      inMenu(harness?.agent ?? "", candidate, composerModels),
  );
  return {
    models: menu,
    model,
    levels: model === undefined ? [] : levelsOf(model),
    level: levelFor(model, picked.thinking ?? recorded.thinking),
    defaultLevel: model?.default_level ?? undefined,
    planOnly: harness !== undefined && modesOf(harness).includes("plan"),
    mode: picked.mode ?? recorded.mode ?? "build",
  };
}

/**
 * The choice after the user picks `model` in the menu. The level stays when
 * the new model advertises the same id and otherwise moves to the new
 * model's default.
 */
export function pickModel(
  controls: ComposerControls,
  picked: TurnChoice,
  model: HarnessModel,
): TurnChoice {
  const next: TurnChoice = { ...picked, model: model.id };
  const level = levelFor(model, controls.level);
  if (level === undefined) delete next.thinking;
  else next.thinking = level;
  return next;
}

/**
 * The members of a prompt's `turn/start` from what the user picked. A
 * member goes out only when the harness reports it and it differs from
 * what the thread records, since each one holds for every later turn.
 */
export function turnChoice(
  harness: Harness | undefined,
  thread: Thread | undefined,
  picked: TurnChoice,
): TurnChoice {
  if (harness === undefined) return {};
  const recorded = threadChoice(thread);
  const choice: TurnChoice = {};
  const modelId = picked.model ?? recorded.model ?? defaultModel(harness)?.id;
  const model = modelsOf(harness).find(({ id }) => id === modelId);
  const { model: id, thinking, mode } = picked;
  if (id !== undefined && model !== undefined && id !== recorded.model)
    choice.model = id;
  const listed =
    model !== undefined &&
    levelsOf(model).some((level) => level.id === thinking);
  if (thinking !== undefined && listed && thinking !== recorded.thinking)
    choice.thinking = thinking;
  if (mode !== undefined && modesOf(harness).includes(mode))
    if (mode !== recorded.mode) choice.mode = mode;
  return choice;
}

/**
 * One list of harnesses from what several daemons reported, as Settings
 * offers them. A harness is matched by its agent and a model by its id, and
 * each keeps the first daemon's order and names.
 */
export function mergeHarnesses(
  lists: readonly (readonly Harness[])[],
): Harness[] {
  const merged = new Map<string, Harness>();
  for (const list of lists)
    for (const harness of list) {
      const held = merged.get(harness.agent);
      const models = held === undefined ? [] : modelsOf(held);
      const modes = held === undefined ? [] : modesOf(held);
      for (const model of modelsOf(harness))
        if (!models.some(({ id }) => id === model.id)) models.push(model);
      for (const mode of modesOf(harness))
        if (!modes.includes(mode)) modes.push(mode);
      merged.set(harness.agent, { ...(held ?? harness), models, modes });
    }
  return [...merged.values()];
}
