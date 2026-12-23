// The app's one command registry and the keyboard listener that feeds it,
// under ADR 0025 and ADR 0048. Screens register their own commands while
// they are mounted, and the registry refuses a shortcut that is taken.
import { CommandRegistry, type Platform } from "@angelia/ui";

function platform(): Platform {
  const nav = navigator as Navigator & {
    userAgentData?: { platform: string };
  };
  return /mac|iphone|ipad/i.test(nav.userAgentData?.platform ?? nav.platform)
    ? "mac"
    : "other";
}

export const registry = new CommandRegistry({ platform: platform() });

function isEditable(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target instanceof HTMLTextAreaElement) return true;
  if (target instanceof HTMLSelectElement) return true;
  return (
    target instanceof HTMLInputElement &&
    !["checkbox", "radio", "button", "submit", "reset"].includes(target.type)
  );
}

/** Routes every key press in the page through the registry. */
export function listenForShortcuts(): () => void {
  const listener = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing) return;
    const command = registry.handleKey(event, {
      editable: isEditable(event.target),
    });
    if (command !== undefined) event.preventDefault();
  };
  window.addEventListener("keydown", listener);
  return () => window.removeEventListener("keydown", listener);
}
