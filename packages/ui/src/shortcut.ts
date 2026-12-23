// Keyboard shortcuts as the command registry of ADR 0025 binds them. A
// shortcut is written as modifiers and one key joined by `+`, such as
// `Mod+K`, `Alt+Shift+Q` or `?`, so `+` itself cannot be a key. `Mod` is Command on Apple platforms and
// Control elsewhere, so one binding serves the web, desktop and mobile apps.

export type Platform = "mac" | "other";

/** A shortcut with `Mod` resolved for one platform. */
export interface Shortcut {
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
  /** A lowercase letter or digit, another printable character, or a named key. */
  key: string;
}

/** The fields of a `KeyboardEvent` that matching reads. */
export interface KeyInput {
  key: string;
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
  repeat?: boolean;
}

const NAMED_KEYS = [
  "Enter",
  "Escape",
  "Tab",
  "Space",
  "Backspace",
  "Delete",
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "Home",
  "End",
  "PageUp",
  "PageDown",
  ...Array.from({ length: 12 }, (_, i) => `F${i + 1}`),
];

const MODIFIERS = ["Mod", "Ctrl", "Alt", "Shift", "Meta"] as const;

/**
 * A printable key other than a letter or digit, such as `?`. Its character
 * already says whether Shift was held, so Shift is neither written nor compared.
 */
function isSymbol(key: string): boolean {
  return key.length === 1 && !/^[a-z0-9]$/.test(key);
}

export function parseShortcut(text: string, platform: Platform): Shortcut {
  const parts = text.split("+");
  const last = parts.pop() ?? "";
  const shortcut: Shortcut = {
    ctrl: false,
    alt: false,
    shift: false,
    meta: false,
    key: "",
  };
  for (const part of parts) {
    if (!(MODIFIERS as readonly string[]).includes(part))
      throw new Error(
        `shortcut \`${text}\` has an unknown modifier \`${part}\``,
      );
    const name =
      part === "Mod"
        ? platform === "mac"
          ? "meta"
          : "ctrl"
        : part.toLowerCase();
    const field = name as "ctrl" | "alt" | "shift" | "meta";
    if (shortcut[field])
      throw new Error(`shortcut \`${text}\` names a modifier twice`);
    shortcut[field] = true;
  }
  if (NAMED_KEYS.includes(last)) shortcut.key = last;
  else if (/^[A-Za-z0-9]$/.test(last)) shortcut.key = last.toLowerCase();
  else if (last.length === 1 && last > " " && last <= "~") shortcut.key = last;
  else throw new Error(`shortcut \`${text}\` has an unknown key \`${last}\``);
  if (shortcut.shift && isSymbol(shortcut.key))
    throw new Error(
      `shortcut \`${text}\` names Shift with \`${shortcut.key}\`, whose character already implies it`,
    );
  return shortcut;
}

/** One string per distinct shortcut, for finding two commands on one key. */
export function shortcutId(shortcut: Shortcut): string {
  const { ctrl, alt, shift, meta, key } = shortcut;
  return [ctrl && "ctrl", alt && "alt", shift && "shift", meta && "meta", key]
    .filter(Boolean)
    .join("+");
}

/** The key of an event in the form `Shortcut.key` uses. */
function eventKey(input: KeyInput): string {
  if (input.key === " ") return "Space";
  if (input.key.length !== 1) return input.key;
  const lower = input.key.toLowerCase();
  if (/^[a-z0-9]$/.test(lower)) return lower;
  // Option on a Mac turns letters and digits into other characters, so the
  // physical key decides.
  if (input.altKey) {
    const physical = /^(?:Key([A-Z])|Digit([0-9]))$/.exec(input.code);
    if (physical !== null) return (physical[1] ?? physical[2]).toLowerCase();
  }
  return input.key;
}

export function matchesShortcut(shortcut: Shortcut, input: KeyInput): boolean {
  return (
    eventKey(input) === shortcut.key &&
    input.ctrlKey === shortcut.ctrl &&
    input.altKey === shortcut.alt &&
    input.metaKey === shortcut.meta &&
    (isSymbol(shortcut.key) || input.shiftKey === shortcut.shift)
  );
}

/** Whether a shortcut holds a modifier, which typing text never does. */
export function hasModifier(shortcut: Shortcut): boolean {
  return shortcut.ctrl || shortcut.alt || shortcut.meta;
}

const MAC_KEYS: Record<string, string> = {
  Enter: "\u21a9",
  Escape: "\u238b",
  Tab: "\u21e5",
  Backspace: "\u232b",
  Delete: "\u2326",
  ArrowUp: "\u2191",
  ArrowDown: "\u2193",
  ArrowLeft: "\u2190",
  ArrowRight: "\u2192",
};

const OTHER_KEYS: Record<string, string> = {
  Escape: "Esc",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
};

/**
 * A shortcut as the platform writes it, `⌃⌥⇧⌘K` on Apple platforms and
 * `Ctrl+Alt+Shift+K` elsewhere.
 */
export function formatShortcut(shortcut: Shortcut, platform: Platform): string {
  const key =
    shortcut.key.length === 1
      ? shortcut.key.toUpperCase()
      : ((platform === "mac" ? MAC_KEYS : OTHER_KEYS)[shortcut.key] ??
        shortcut.key);
  if (platform === "mac")
    return [
      shortcut.ctrl && "\u2303",
      shortcut.alt && "\u2325",
      shortcut.shift && "\u21e7",
      shortcut.meta && "\u2318",
      key,
    ]
      .filter(Boolean)
      .join("");
  return [
    shortcut.ctrl && "Ctrl",
    shortcut.alt && "Alt",
    shortcut.shift && "Shift",
    shortcut.meta && "Meta",
    key,
  ]
    .filter(Boolean)
    .join("+");
}

/**
 * A shortcut in the `aria-keyshortcuts` syntax, which names modifiers in
 * full and is the same on every platform.
 */
export function ariaShortcut(shortcut: Shortcut): string {
  const key =
    shortcut.key.length === 1 ? shortcut.key.toUpperCase() : shortcut.key;
  return [
    shortcut.ctrl && "Control",
    shortcut.alt && "Alt",
    shortcut.shift && "Shift",
    shortcut.meta && "Meta",
    key,
  ]
    .filter(Boolean)
    .join("+");
}
