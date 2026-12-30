// The settings of ADR 0060 that choose a new task's agent and first turn
// and fill the composer's model menu. Until the coordinator stores settings
// of the user under #137, each one is kept in `localStorage` under its key
// with the `angelia.` prefix, as JSON, and ADR 0092 records the shapes the
// migration of ADR 0060 carries to the account. An unset key is absent.
import type { LevelRef, ModelRef, NewTaskDefaults } from "@angelia/client";
import type { Mode } from "@angelia/protocol";
import { useSyncExternalStore } from "react";

export interface ModelSettings extends NewTaskDefaults {
  /** `new_task_agent`, the agent the new task form preselects. */
  agent?: string | undefined;
  /** `composer_models`, the models the composer menu lists. */
  composerModels?: ModelRef[] | undefined;
}

const KEYS = {
  agent: "angelia.new_task_agent",
  model: "angelia.new_task_model",
  thinking: "angelia.new_task_thinking",
  mode: "angelia.new_task_mode",
  composerModels: "angelia.composer_models",
} as const satisfies Record<keyof ModelSettings, string>;

const isString = (value: unknown): value is string =>
  typeof value === "string" && value !== "";

function isModelRef(value: unknown): value is ModelRef {
  const ref = value as Partial<ModelRef> | null;
  return (
    typeof ref === "object" &&
    ref !== null &&
    isString(ref.harness) &&
    isString(ref.model)
  );
}

const isLevelRef = (value: unknown): value is LevelRef =>
  isModelRef(value) && isString((value as Partial<LevelRef>).level);

const isMode = (value: unknown): value is Mode =>
  value === "build" || value === "plan";

const isModelList = (value: unknown): value is ModelRef[] =>
  Array.isArray(value) && value.every(isModelRef);

/** The value under `key` when it has the expected shape. */
function read<T>(key: string, valid: (value: unknown) => value is T) {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? "");
    return valid(value) ? value : undefined;
  } catch {
    return undefined;
  }
}

function stored(): ModelSettings {
  return {
    agent: read(KEYS.agent, isString),
    model: read(KEYS.model, isModelRef),
    thinking: read(KEYS.thinking, isLevelRef),
    mode: read(KEYS.mode, isMode),
    composerModels: read(KEYS.composerModels, isModelList),
  };
}

let settings = stored();
const listeners = new Set<() => void>();

/** Stores `value` under `key`, or clears the key when it is `undefined`. */
export function setModelSetting<K extends keyof ModelSettings>(
  key: K,
  value: ModelSettings[K],
): void {
  if (value === undefined) localStorage.removeItem(KEYS[key]);
  else localStorage.setItem(KEYS[key], JSON.stringify(value));
  settings = { ...settings, [key]: value };
  listeners.forEach((listener) => listener());
}

/** The current values, for code outside a component. */
export function modelSettings(): ModelSettings {
  return settings;
}

export function useModelSettings(): ModelSettings {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => settings,
  );
}
