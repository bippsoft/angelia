import { useId, useState } from "react";

import { type CommandRegistry, matchesQuery } from "./commands.ts";
import { Dialog } from "./dialog.tsx";
import { useCommands } from "./use-commands.ts";

export interface CommandPaletteProps {
  registry: CommandRegistry;
  open: boolean;
  onClose: () => void;
}

/** Lists the enabled commands, filters them as the user types and runs one. */
export function CommandPalette({
  registry,
  open,
  onClose,
}: CommandPaletteProps) {
  return (
    <Dialog open={open} onClose={onClose} label="Commands" className="palette">
      <PaletteBody registry={registry} onClose={onClose} />
    </Dialog>
  );
}

function PaletteBody({
  registry,
  onClose,
}: {
  registry: CommandRegistry;
  onClose: () => void;
}) {
  const commands = useCommands(registry);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const listId = useId();

  const shown = commands.filter(
    (command) => registry.isEnabled(command) && matchesQuery(command, query),
  );
  const current = Math.min(active, shown.length - 1);

  const choose = (id: string) => {
    // Closing first lets a command open another dialog.
    onClose();
    registry.run(id);
  };

  return (
    <>
      <input
        role="combobox"
        aria-label="Command"
        aria-expanded="true"
        aria-controls={listId}
        aria-activedescendant={
          current >= 0 ? `${listId}-${shown[current].id}` : undefined
        }
        autoFocus
        spellCheck={false}
        autoComplete="off"
        placeholder="Type a command"
        value={query}
        onChange={(event) => {
          setQuery(event.target.value);
          setActive(0);
        }}
        onKeyDown={(event) => {
          if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            const step = event.key === "ArrowDown" ? 1 : -1;
            setActive((current + step + shown.length) % shown.length);
          } else if (event.key === "Enter" && current >= 0) {
            event.preventDefault();
            choose(shown[current].id);
          }
        }}
      />
      <ul role="listbox" id={listId} aria-label="Commands">
        {shown.map((command, index) => (
          <li
            key={command.id}
            id={`${listId}-${command.id}`}
            role="option"
            aria-selected={index === current}
            onMouseMove={() => setActive(index)}
            onClick={() => choose(command.id)}
          >
            <span className="group">{command.group}</span>
            <span className="title">{command.title}</span>
            {registry.keys(command.id) !== undefined && (
              <kbd>{registry.keys(command.id)}</kbd>
            )}
          </li>
        ))}
      </ul>
      {shown.length === 0 && <p className="hint">No command matches.</p>}
    </>
  );
}
