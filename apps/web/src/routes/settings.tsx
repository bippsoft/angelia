import { Icon } from "@angelia/ui";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";

import { setTheme, useAppearance } from "../appearance.ts";
import { registry } from "../commands.ts";
import { setDetails, useLayout } from "../layout.ts";
import { DaemonsLink } from "./settings-daemons.tsx";

/**
 * The left column in Settings, which lists the settings sections built so
 * far, Appearance, Models and agents, and Daemons for the owner.
 */
export function SettingsNav({ footer }: { footer: ReactNode }) {
  return (
    <nav className="column sessions" aria-label="Settings">
      <header className="column-header">
        <h2>Settings</h2>
        <Link to="/" className="icon-button" aria-label="Back to sessions">
          <Icon name="chev" className="flipped" />
        </Link>
      </header>
      <div className="column-body">
        <ul>
          <li>
            <Link
              to="/settings"
              className="task-row"
              activeOptions={{ exact: true }}
              activeProps={{ "aria-current": "page" }}
            >
              <Icon name="eye" />
              <span className="task-text">
                <span className="task-name">Appearance</span>
              </span>
            </Link>
          </li>
          <li>
            <Link
              to="/settings/models"
              className="task-row"
              activeProps={{ "aria-current": "page" }}
            >
              <Icon name="bot" />
              <span className="task-text">
                <span className="task-name">Models and agents</span>
              </span>
            </Link>
          </li>
          <DaemonsLink />
        </ul>
      </div>
      {footer}
    </nav>
  );
}

/** Settings, Appearance, with details mode, the palette and the font. */
export function AppearancePage() {
  const { details } = useLayout();
  const { themes, theme } = useAppearance();
  return (
    <section className="settings" aria-labelledby="appearance-title">
      <div className="toolbar">
        <h2 id="appearance-title">
          <Icon name="eye" />
          Appearance
        </h2>
        <span className="hint">Changes apply at once</span>
      </div>
      <div className="settings-body">
        <section className="panel setting">
          <div>
            <h3>Details</h3>
            <p className="hint">
              Adds secondary text and key hints to every view. Off keeps the
              interface to names, states and actions.
            </p>
          </div>
          <button
            type="button"
            role="switch"
            className="toggle"
            aria-checked={details}
            aria-keyshortcuts={registry.ariaKeys("details.toggle")}
            onClick={() => setDetails(!details)}
          >
            Show details
            <span className="toggle-states" aria-hidden="true">
              <span data-on={details ? "" : undefined}>on</span>
              <span data-on={details ? undefined : ""}>off</span>
            </span>
          </button>
        </section>
        <fieldset className="panel">
          <legend>Palette</legend>
          <div className="choices">
            {themes.map((candidate) => (
              <label key={candidate.id} className="choice">
                <input
                  type="radio"
                  name="palette"
                  value={candidate.id}
                  checked={candidate.id === theme.id}
                  onChange={() => setTheme(candidate.id)}
                />
                <span className="swatches" aria-hidden="true">
                  {(["layer_1", "layer_2", "accent", "success"] as const).map(
                    (token) => (
                      <span
                        key={token}
                        style={{ background: candidate.colors[token] }}
                      />
                    ),
                  )}
                </span>
                {candidate.name}
              </label>
            ))}
          </div>
          {details && (
            <p className="hint">
              Each palette sets a background, three layers, borders and state
              colors. A deployment adds its own through{" "}
              <code>packages.web.withThemes</code>.
            </p>
          )}
        </fieldset>
        <section className="panel">
          <h3>Font</h3>
          <p>IBM Plex Sans with Geist Mono for code</p>
          {details && (
            <p className="hint">
              The theme names both faces, and the build ships this pair.
            </p>
          )}
        </section>
      </div>
    </section>
  );
}
