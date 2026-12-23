// The command registry of ADR 0025 and ADR 0048. Every user action is a
// command with an identifier, and the keyboard handler, the command palette
// and the shortcut list all read from here, so an action outside the
// registry has no shortcut to bind.
import {
  ariaShortcut,
  formatShortcut,
  hasModifier,
  type KeyInput,
  matchesShortcut,
  parseShortcut,
  type Platform,
  type Shortcut,
  shortcutId,
} from "./shortcut.ts";

export interface Command {
  /** Dotted and lowercase, such as `session.logout`. */
  id: string;
  /** The action as the palette and the shortcut list name it. */
  title: string;
  /** The heading the shortcut list files the command under. */
  group: string;
  /** A shortcut in the syntax of `parseShortcut`. Without one, the palette reaches it. */
  shortcut?: string;
  /** Leaves the command registered but unavailable while false. */
  enabled?: () => boolean;
  run: () => unknown;
}

export interface ShortcutListEntry {
  id: string;
  title: string;
  /** As the platform writes it, or `undefined` for a palette-only command. */
  keys: string | undefined;
}

export interface ShortcutListGroup {
  group: string;
  commands: ShortcutListEntry[];
}

interface Entry {
  command: Command;
  shortcut: Shortcut | undefined;
}

const ID = /^[a-z][a-z0-9-]*(?:\.[a-z0-9-]+)+$/;

export class CommandRegistry {
  readonly platform: Platform;
  #entries = new Map<string, Entry>();
  #snapshot: readonly Command[] = [];
  #listeners = new Set<() => void>();

  constructor({ platform }: { platform: Platform }) {
    this.platform = platform;
  }

  /**
   * Adds commands and returns the function that removes them. A repeated id
   * or a shortcut another command holds throws, and nothing is added.
   */
  register(commands: Command | readonly Command[]): () => void {
    const list = "run" in commands ? [commands] : commands;
    const added: Entry[] = [];
    const taken = new Map<string, string>();
    for (const { command, shortcut } of this.#entries.values())
      if (shortcut !== undefined) taken.set(shortcutId(shortcut), command.id);

    for (const command of list) {
      if (!ID.test(command.id))
        throw new Error(
          `command id \`${command.id}\` must be dotted lowercase words`,
        );
      if (
        this.#entries.has(command.id) ||
        added.some((entry) => entry.command.id === command.id)
      )
        throw new Error(`command \`${command.id}\` is registered already`);
      const shortcut =
        command.shortcut === undefined
          ? undefined
          : parseShortcut(command.shortcut, this.platform);
      if (shortcut !== undefined) {
        const holder = taken.get(shortcutId(shortcut));
        if (holder !== undefined)
          throw new Error(
            `command \`${command.id}\` wants \`${command.shortcut}\`, which \`${holder}\` holds`,
          );
        taken.set(shortcutId(shortcut), command.id);
      }
      added.push({ command, shortcut });
    }

    for (const entry of added) this.#entries.set(entry.command.id, entry);
    this.#changed();
    return () => {
      let removed = false;
      for (const entry of added)
        if (this.#entries.get(entry.command.id) === entry) {
          this.#entries.delete(entry.command.id);
          removed = true;
        }
      if (removed) this.#changed();
    };
  }

  /** Every registered command in registration order. The array changes only when the registry does. */
  readonly commands = (): readonly Command[] => this.#snapshot;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  get(id: string): Command | undefined {
    return this.#entries.get(id)?.command;
  }

  isEnabled(command: Command): boolean {
    return command.enabled?.() ?? true;
  }

  /** Runs a command by id and reports whether it ran. */
  run(id: string): boolean {
    const command = this.get(id);
    if (command === undefined || !this.isEnabled(command)) return false;
    void command.run();
    return true;
  }

  /** The shortcut of a command as the platform writes it. */
  keys(id: string): string | undefined {
    const shortcut = this.#entries.get(id)?.shortcut;
    return shortcut && formatShortcut(shortcut, this.platform);
  }

  /** The shortcut of a command for `aria-keyshortcuts`. */
  ariaKeys(id: string): string | undefined {
    const shortcut = this.#entries.get(id)?.shortcut;
    return shortcut && ariaShortcut(shortcut);
  }

  /**
   * Runs the enabled command bound to a key press and returns it, so the
   * caller can stop the browser's default action. While the user types in a
   * field, only shortcuts with Ctrl, Alt or Meta apply.
   */
  handleKey(input: KeyInput, { editable = false } = {}): Command | undefined {
    if (input.repeat === true) return undefined;
    for (const { command, shortcut } of this.#entries.values()) {
      if (shortcut === undefined || !matchesShortcut(shortcut, input)) continue;
      if (editable && !hasModifier(shortcut)) return undefined;
      if (!this.isEnabled(command)) return undefined;
      void command.run();
      return command;
    }
    return undefined;
  }

  /** The shortcut list, with groups in the order their first command registered. */
  shortcutList(): ShortcutListGroup[] {
    const groups = new Map<string, ShortcutListEntry[]>();
    for (const { command, shortcut } of this.#entries.values()) {
      let entries = groups.get(command.group);
      if (entries === undefined) groups.set(command.group, (entries = []));
      entries.push({
        id: command.id,
        title: command.title,
        keys: shortcut && formatShortcut(shortcut, this.platform),
      });
    }
    return [...groups].map(([group, commands]) => ({ group, commands }));
  }

  #changed(): void {
    this.#snapshot = [...this.#entries.values()].map((entry) => entry.command);
    this.#listeners.forEach((listener) => listener());
  }
}

/**
 * Whether every word of a palette query appears in a command's group or
 * title, ignoring case.
 */
export function matchesQuery(command: Command, query: string): boolean {
  const haystack = `${command.group} ${command.title}`.toLowerCase();
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((word) => haystack.includes(word));
}
