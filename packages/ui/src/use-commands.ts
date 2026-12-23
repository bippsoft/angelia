import { useSyncExternalStore } from "react";

import type { Command, CommandRegistry } from "./commands.ts";

/** The registered commands, re-read whenever one registers or leaves. */
export function useCommands(registry: CommandRegistry): readonly Command[] {
  return useSyncExternalStore(registry.subscribe, registry.commands);
}
