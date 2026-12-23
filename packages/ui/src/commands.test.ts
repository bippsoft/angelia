import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { type Command, CommandRegistry, matchesQuery } from "./commands.ts";
import { formatShortcut, type KeyInput, parseShortcut } from "./shortcut.ts";

function key(fields: Partial<KeyInput> & { key: string }): KeyInput {
  return {
    code: "",
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    metaKey: false,
    ...fields,
  };
}

function command(id: string, shortcut?: string, ran?: string[]): Command {
  return {
    id,
    title: id,
    group: id.split(".")[0],
    shortcut,
    run: () => ran?.push(id),
  };
}

describe("parseShortcut", () => {
  test("resolves Mod to Command on a Mac and Control elsewhere", () => {
    assert.deepEqual(parseShortcut("Mod+K", "mac"), {
      ctrl: false,
      alt: false,
      shift: false,
      meta: true,
      key: "k",
    });
    assert.equal(parseShortcut("Mod+K", "other").ctrl, true);
  });

  test("refuses unknown modifiers and keys", () => {
    assert.throws(() => parseShortcut("Hyper+K", "other"), /unknown modifier/);
    assert.throws(() => parseShortcut("Mod+Ctrl+K", "other"), /twice/);
    assert.throws(() => parseShortcut("Ctrl+Escapee", "other"), /unknown key/);
  });

  test("refuses Shift with a character that implies it", () => {
    assert.throws(() => parseShortcut("Shift+?", "other"), /already implies/);
  });
});

describe("formatShortcut", () => {
  test("writes symbols on a Mac and words elsewhere", () => {
    assert.equal(
      formatShortcut(parseShortcut("Mod+Alt+Shift+K", "mac"), "mac"),
      "\u2325\u21e7\u2318K",
    );
    assert.equal(
      formatShortcut(parseShortcut("Mod+Alt+Shift+K", "other"), "other"),
      "Ctrl+Alt+Shift+K",
    );
    assert.equal(
      formatShortcut(parseShortcut("Escape", "other"), "other"),
      "Esc",
    );
  });
});

describe("CommandRegistry", () => {
  test("runs the command bound to a key press and returns it", () => {
    const ran: string[] = [];
    const registry = new CommandRegistry({ platform: "other" });
    registry.register([
      command("palette.open", "Mod+K", ran),
      command("help.shortcuts", "?", ran),
    ]);
    assert.equal(
      registry.handleKey(key({ key: "k", ctrlKey: true }))?.id,
      "palette.open",
    );
    assert.equal(
      registry.handleKey(key({ key: "?", shiftKey: true }))?.id,
      "help.shortcuts",
    );
    assert.equal(registry.handleKey(key({ key: "k" })), undefined);
    assert.deepEqual(ran, ["palette.open", "help.shortcuts"]);
  });

  test("matches Option shortcuts on a Mac by the physical key", () => {
    const ran: string[] = [];
    const registry = new CommandRegistry({ platform: "mac" });
    registry.register(command("theme.next", "Alt+T", ran));
    registry.handleKey(key({ key: "\u2020", code: "KeyT", altKey: true }));
    assert.deepEqual(ran, ["theme.next"]);
  });

  test("ignores plain keys while the user types, and repeats", () => {
    const ran: string[] = [];
    const registry = new CommandRegistry({ platform: "other" });
    registry.register([
      command("help.shortcuts", "?", ran),
      command("palette.open", "Mod+K", ran),
    ]);
    assert.equal(
      registry.handleKey(key({ key: "?", shiftKey: true }), { editable: true }),
      undefined,
    );
    registry.handleKey(key({ key: "k", ctrlKey: true }), { editable: true });
    registry.handleKey(key({ key: "k", ctrlKey: true, repeat: true }));
    assert.deepEqual(ran, ["palette.open"]);
  });

  test("does not run a disabled command", () => {
    const ran: string[] = [];
    const registry = new CommandRegistry({ platform: "other" });
    registry.register({
      ...command("connection.retry", "Alt+R", ran),
      enabled: () => false,
    });
    assert.equal(
      registry.handleKey(key({ key: "r", altKey: true })),
      undefined,
    );
    assert.equal(registry.run("connection.retry"), false);
    assert.deepEqual(ran, []);
  });

  test("refuses a repeated id and a shortcut another command holds, adding nothing", () => {
    const registry = new CommandRegistry({ platform: "other" });
    registry.register(command("palette.open", "Mod+K"));
    assert.throws(
      () => registry.register(command("palette.open")),
      /registered already/,
    );
    assert.throws(
      () =>
        registry.register([
          command("theme.next", "Alt+T"),
          command("search.open", "Ctrl+K"),
        ]),
      /wants `Ctrl\+K`, which `palette.open` holds/,
    );
    assert.equal(registry.get("theme.next"), undefined);
    assert.throws(() => registry.register(command("Logout")), /dotted/);
  });

  test("removes what one registration added and frees its shortcut", () => {
    const registry = new CommandRegistry({ platform: "other" });
    let changes = 0;
    registry.subscribe(() => changes++);
    const remove = registry.register(command("session.logout", "Alt+Shift+Q"));
    remove();
    remove();
    assert.equal(registry.commands().length, 0);
    assert.equal(changes, 2);
    registry.register(command("other.quit", "Alt+Shift+Q"));
  });

  test("keeps the snapshot stable until the registry changes", () => {
    const registry = new CommandRegistry({ platform: "other" });
    registry.register(command("palette.open", "Mod+K"));
    assert.equal(registry.commands(), registry.commands());
  });

  test("generates the shortcut list grouped in registration order", () => {
    const registry = new CommandRegistry({ platform: "mac" });
    registry.register([
      {
        ...command("palette.open", "Mod+K"),
        group: "General",
        title: "Open the command palette",
      },
      {
        ...command("theme.next", "Alt+T"),
        group: "Appearance",
        title: "Next theme",
      },
      { ...command("theme.use-x"), group: "Appearance", title: "Theme: X" },
      {
        ...command("help.shortcuts", "?"),
        group: "General",
        title: "Show keyboard shortcuts",
      },
    ]);
    assert.deepEqual(registry.shortcutList(), [
      {
        group: "General",
        commands: [
          {
            id: "palette.open",
            title: "Open the command palette",
            keys: "\u2318K",
          },
          { id: "help.shortcuts", title: "Show keyboard shortcuts", keys: "?" },
        ],
      },
      {
        group: "Appearance",
        commands: [
          { id: "theme.next", title: "Next theme", keys: "\u2325T" },
          { id: "theme.use-x", title: "Theme: X", keys: undefined },
        ],
      },
    ]);
    assert.equal(registry.ariaKeys("palette.open"), "Meta+K");
  });
});

describe("matchesQuery", () => {
  test("needs every word in the group or title, ignoring case", () => {
    const theme = {
      ...command("theme.use-x"),
      group: "Appearance",
      title: "Theme: Nord",
    };
    assert.ok(matchesQuery(theme, "nord"));
    assert.ok(matchesQuery(theme, "APP nord"));
    assert.ok(matchesQuery(theme, ""));
    assert.ok(!matchesQuery(theme, "nord light"));
  });
});
