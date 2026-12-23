import type { CommandRegistry } from "./commands.ts";
import { Dialog } from "./dialog.tsx";
import { useCommands } from "./use-commands.ts";

export interface ShortcutHelpProps {
  registry: CommandRegistry;
  open: boolean;
  onClose: () => void;
}

/** The shortcut list generated from the registry, one table per group. */
export function ShortcutHelp({ registry, open, onClose }: ShortcutHelpProps) {
  // Re-render when commands register or leave.
  useCommands(registry);
  return (
    <Dialog
      open={open}
      onClose={onClose}
      label="Keyboard shortcuts"
      className="shortcut-help"
    >
      <h2>Keyboard shortcuts</h2>
      {registry.shortcutList().map(({ group, commands }) => (
        <table key={group} aria-label={group}>
          <caption>{group}</caption>
          <tbody>
            {commands.map((command) => (
              <tr key={command.id} data-command={command.id}>
                <td>
                  {command.keys === undefined ? (
                    <span className="hint">palette</span>
                  ) : (
                    <kbd>{command.keys}</kbd>
                  )}
                </td>
                <td>{command.title}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ))}
      <form method="dialog">
        <button type="submit">Close</button>
      </form>
    </Dialog>
  );
}
