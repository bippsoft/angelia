// Details mode and the inspector of ADR 0059, kept in `localStorage` beside
// the theme of ADR 0048. `angelia.details` holds a boolean and
// `angelia.inspector` holds "shown" or "hidden". A narrow window collapses the
// inspector to its rail first, and showing it there lasts until the window
// changes width, so the stored choice stays the one made in a wide window.
import { useSyncExternalStore } from "react";

const DETAILS_KEY = "angelia.details";
const INSPECTOR_KEY = "angelia.inspector";
/** Below this width the three columns leave the center too little room. */
const NARROW = "(max-width: 1099px)";

export interface Layout {
  /** Whether details mode adds secondary text and key hints. */
  details: boolean;
  /** Whether the inspector shows as a column rather than as its rail. */
  inspector: boolean;
}

function stored<T>(key: string, parse: (value: unknown) => T | undefined) {
  try {
    const text = localStorage.getItem(key);
    return text === null ? undefined : parse(JSON.parse(text));
  } catch {
    return undefined;
  }
}

const narrowQuery = window.matchMedia(NARROW);
let details =
  stored(DETAILS_KEY, (value) =>
    typeof value === "boolean" ? value : undefined,
  ) ?? false;
let inspectorShown =
  stored(INSPECTOR_KEY, (value) =>
    value === "shown" ? true : value === "hidden" ? false : undefined,
  ) ?? true;
let narrowShown = false;

function current(): Layout {
  return {
    details,
    inspector: narrowQuery.matches ? narrowShown : inspectorShown,
  };
}

let state = current();
const listeners = new Set<() => void>();

function publish(): void {
  state = current();
  listeners.forEach((listener) => listener());
}

narrowQuery.addEventListener("change", () => {
  narrowShown = false;
  publish();
});

export function setDetails(on: boolean): void {
  details = on;
  localStorage.setItem(DETAILS_KEY, JSON.stringify(on));
  publish();
}

export function toggleDetails(): void {
  setDetails(!details);
}

export function toggleInspector(): void {
  if (narrowQuery.matches) narrowShown = !narrowShown;
  else {
    inspectorShown = !inspectorShown;
    localStorage.setItem(
      INSPECTOR_KEY,
      JSON.stringify(inspectorShown ? "shown" : "hidden"),
    );
  }
  publish();
}

export function useLayout(): Layout {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => state,
  );
}
