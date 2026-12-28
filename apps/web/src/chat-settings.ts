// The `thinking_blocks` setting of ADR 0060, on by default. Until the
// coordinator stores settings of the user, it is kept in `localStorage`
// under `angelia.thinking_blocks` as a boolean, beside details mode, and the
// migration of ADR 0060 carries it to the account as ADR 0077 records.
import { useSyncExternalStore } from "react";

const THINKING_KEY = "angelia.thinking_blocks";

function stored(): boolean | undefined {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(THINKING_KEY) ?? "");
    return typeof value === "boolean" ? value : undefined;
  } catch {
    return undefined;
  }
}

let thinking = stored() ?? true;
const listeners = new Set<() => void>();

/** Shows the thinking blocks of the chat, or hides them. */
export function toggleThinking(): void {
  thinking = !thinking;
  localStorage.setItem(THINKING_KEY, JSON.stringify(thinking));
  listeners.forEach((listener) => listener());
}

/** Whether the chat shows thinking blocks. */
export function useThinkingBlocks(): boolean {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => thinking,
  );
}
