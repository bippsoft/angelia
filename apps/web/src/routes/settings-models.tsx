import {
  AGENTS,
  inMenu,
  levelsOf,
  mergeHarnesses,
  modelsOf,
  modesOf,
  type ModelRef,
} from "@angelia/client";
import type { Harness } from "@angelia/protocol";
import { Icon } from "@angelia/ui";
import { type ReactNode, useId } from "react";

import {
  type HarnessOffer,
  listHarnesses,
  useHarnessOffers,
} from "../harnesses.ts";
import { useLayout } from "../layout.ts";
import { setModelSetting, useModelSettings } from "../model-settings.ts";
import { refreshOffers, useOffers } from "../new-task.ts";

/** A model of a harness as one option value. */
const refValue = ({ harness, model }: ModelRef) => `${harness}\n${model}`;

function refOf(value: string): ModelRef | undefined {
  const [harness, model] = value.split("\n");
  return harness && model ? { harness, model } : undefined;
}

/** The model `ref` names among `harnesses`. */
function findModel(harnesses: readonly Harness[], ref: ModelRef | undefined) {
  const harness = harnesses.find(({ agent }) => agent === ref?.harness);
  return harness === undefined
    ? undefined
    : modelsOf(harness).find(({ id }) => id === ref?.model);
}

/** One row of a settings panel, with its name, a hint and a control. */
function Row({
  name,
  hint,
  children,
}: {
  name: string;
  hint: string;
  children: (id: string) => ReactNode;
}) {
  const id = useId();
  return (
    <div className="setting">
      <div>
        <label htmlFor={id} className="setting-name">
          {name}
        </label>
        <p className="hint">{hint}</p>
      </div>
      {children(id)}
    </div>
  );
}

/**
 * The agent, model, thinking level and mode a new task starts with. The
 * level is a level of the chosen model, so it shows once a model is chosen.
 */
function NewTasks({ harnesses }: { harnesses: readonly Harness[] }) {
  const settings = useModelSettings();
  const agents = [
    ...new Set([...AGENTS, ...harnesses.map(({ agent }) => agent)]),
  ];
  const nameOf = (agent: string) =>
    harnesses.find((harness) => harness.agent === agent)?.name ?? agent;
  const chosen = settings.model;
  const model = findModel(harnesses, chosen);
  const thinking = settings.thinking;
  const level =
    thinking !== undefined &&
    thinking.harness === chosen?.harness &&
    thinking.model === chosen.model &&
    model !== undefined &&
    levelsOf(model).some(({ id }) => id === thinking.level)
      ? thinking.level
      : "";
  const mode = settings.mode ?? "build";

  return (
    <section className="panel" aria-labelledby="new-tasks-title">
      <h3 id="new-tasks-title">New tasks</h3>
      <Row name="Agent" hint="The agent the new task form preselects.">
        {(id) => (
          <select
            id={id}
            value={settings.agent ?? ""}
            onChange={(event) =>
              setModelSetting("agent", event.target.value || undefined)
            }
          >
            <option value="">The first agent offered</option>
            {agents.map((agent) => (
              <option key={agent} value={agent}>
                {nameOf(agent)}
              </option>
            ))}
          </select>
        )}
      </Row>
      <Row
        name="Model"
        hint="Used when a new task starts with this model's harness."
      >
        {(id) => (
          <select
            id={id}
            value={chosen === undefined ? "" : refValue(chosen)}
            onChange={(event) => {
              const ref = refOf(event.target.value);
              setModelSetting("model", ref);
              // The level follows the model when the new model advertises
              // it, as the composer's level does.
              const next = findModel(harnesses, ref);
              const keeps =
                ref !== undefined &&
                thinking !== undefined &&
                next !== undefined &&
                levelsOf(next).some(({ id }) => id === thinking.level);
              setModelSetting(
                "thinking",
                keeps ? { ...ref, level: thinking.level } : undefined,
              );
            }}
          >
            <option value="">The harness's default</option>
            {chosen !== undefined && model === undefined && (
              <option value={refValue(chosen)}>{chosen.model}</option>
            )}
            {harnesses.map((harness) =>
              modelsOf(harness).length === 0 ? null : (
                <optgroup key={harness.agent} label={harness.name}>
                  {modelsOf(harness).map((candidate) => (
                    <option
                      key={candidate.id}
                      value={refValue({
                        harness: harness.agent,
                        model: candidate.id,
                      })}
                    >
                      {candidate.name}
                    </option>
                  ))}
                </optgroup>
              ),
            )}
          </select>
        )}
      </Row>
      {chosen !== undefined &&
        model !== undefined &&
        levelsOf(model).length > 0 && (
          <Row
            name="Thinking"
            hint="A level of this model. A task keeps its own once you change it in the composer."
          >
            {(id) => (
              <select
                id={id}
                value={level}
                onChange={(event) =>
                  setModelSetting(
                    "thinking",
                    event.target.value === ""
                      ? undefined
                      : { ...chosen, level: event.target.value },
                  )
                }
              >
                <option value="">The model's default</option>
                {levelsOf(model).map((candidate) => (
                  <option key={candidate.id} value={candidate.id}>
                    {candidate.id === model.default_level
                      ? `${candidate.name} (default)`
                      : candidate.name}
                  </option>
                ))}
              </select>
            )}
          </Row>
        )}
      <div className="setting">
        <div>
          <span className="setting-name" id="new-task-mode">
            Mode
          </span>
          <p className="hint">
            Plan only lets the agent read and propose changes without editing
            files.
          </p>
        </div>
        <div className="segmented" role="group" aria-labelledby="new-task-mode">
          {(["build", "plan"] as const).map((choice) => (
            <button
              key={choice}
              type="button"
              aria-pressed={mode === choice}
              onClick={() =>
                setModelSetting("mode", choice === "build" ? undefined : choice)
              }
            >
              {choice === "build" ? "Build" : "Plan only"}
            </button>
          ))}
        </div>
      </div>
    </section>
  );
}

/** Whether each harness of each connected daemon is ready. */
function Harnesses({
  daemons,
}: {
  daemons: readonly { daemon: string; name: string; offer?: HarnessOffer }[];
}) {
  const { details } = useLayout();
  return (
    <section className="panel" aria-labelledby="harnesses-title">
      <h3 id="harnesses-title">Harnesses</h3>
      {daemons.length === 0 && (
        <p className="hint">No daemon is connected, so no harness is listed.</p>
      )}
      <ul className="harness-list">
        {daemons.flatMap(({ daemon, name, offer }) => {
          if (offer === undefined || offer.status === "listing")
            return [
              <li key={daemon}>
                <span>{name}</span>
                <span className="hint">Listing harnesses</span>
              </li>,
            ];
          if (offer.status === "failed")
            return [
              <li key={daemon}>
                <span>{name}</span>
                <span className="error">
                  <Icon name="x" /> Did not list its harnesses. {offer.message}
                </span>
              </li>,
            ];
          if (offer.harnesses.length === 0)
            return [
              <li key={daemon}>
                <span>{name}</span>
                <span className="hint">Reports no harnesses</span>
              </li>,
            ];
          return offer.harnesses.map((harness) => (
            <li key={`${daemon}\n${harness.agent}`}>
              <span className="harness-name">
                {harness.name}
                {details && (
                  <span className="hint">
                    {modelsOf(harness).length === 1
                      ? "1 model"
                      : `${modelsOf(harness).length} models`}
                    {modesOf(harness).includes("plan") && " · Plan only"}
                  </span>
                )}
              </span>
              {harness.ready ? (
                <span className="harness-ready">
                  <Icon name="check" /> Ready on {name}
                </span>
              ) : (
                <span className="error">
                  <Icon name="x" /> Not ready on {name}
                  {harness.error != null && `. ${harness.error}`}
                </span>
              )}
            </li>
          ));
        })}
      </ul>
    </section>
  );
}

/**
 * The models the composer menu lists. With `composer_models` unset, every
 * model the harness does not mark hidden is checked, and the first change
 * stores the whole list.
 */
function ComposerMenu({ harnesses }: { harnesses: readonly Harness[] }) {
  const { composerModels } = useModelSettings();
  const all = harnesses.flatMap((harness) =>
    modelsOf(harness).map((model) => ({ harness: harness.agent, model })),
  );
  const listed = all
    .filter(({ harness, model }) => inMenu(harness, model, composerModels))
    .map(({ harness, model }) => ({ harness, model: model.id }));
  const toggle = (ref: ModelRef, on: boolean) => {
    // A stored model the daemons no longer report stays stored.
    const kept = (composerModels ?? listed).filter(
      (held) => held.harness !== ref.harness || held.model !== ref.model,
    );
    setModelSetting("composerModels", on ? [...kept, ref] : kept);
  };
  return (
    <fieldset className="panel">
      <legend>Models in the composer menu</legend>
      {harnesses.every((harness) => modelsOf(harness).length === 0) && (
        <p className="hint">No connected daemon reports a model.</p>
      )}
      {harnesses.map((harness) =>
        modelsOf(harness).length === 0 ? null : (
          <div
            key={harness.agent}
            className="choices"
            role="group"
            aria-label={harness.name}
          >
            {modelsOf(harness).map((model) => (
              <label key={model.id} className="choice">
                <input
                  type="checkbox"
                  checked={inMenu(harness.agent, model, composerModels)}
                  onChange={(event) =>
                    toggle(
                      { harness: harness.agent, model: model.id },
                      event.target.checked,
                    )
                  }
                />
                <span className="choice-text">
                  <span className="choice-label">{model.name}</span>
                  <span className="choice-description">
                    {harness.name}
                    {model.hidden && " · hidden by the harness"}
                  </span>
                </span>
              </label>
            ))}
          </div>
        ),
      )}
      <div className="setting">
        <p className="hint">
          {composerModels === undefined
            ? "Every model the harness does not hide is listed."
            : "The menu also keeps the model a task runs on."}
        </p>
        {composerModels !== undefined && (
          <button
            type="button"
            className="secondary"
            onClick={() => setModelSetting("composerModels", undefined)}
          >
            List every model
          </button>
        )}
      </div>
    </fieldset>
  );
}

/**
 * Settings, Models and agents of ADR 0060, with the defaults of a new task,
 * the harnesses each connected daemon reports and the models of the
 * composer menu. The values stay in this browser until #137 under ADR 0092.
 */
export function ModelsPage() {
  const offers = useOffers();
  const connected = offers.daemons.flatMap((offer) =>
    offer.status === "connected" ? [offer] : [],
  );
  const held = useHarnessOffers(connected.map(({ daemon }) => daemon));
  const daemons = connected.map(({ daemon, name }) => ({
    daemon,
    name,
    offer: held.get(daemon),
  }));
  const harnesses = mergeHarnesses(
    daemons.flatMap(({ offer }) =>
      offer?.status === "listed" ? [offer.harnesses] : [],
    ),
  );
  const listing =
    offers.listing || daemons.some(({ offer }) => offer?.status === "listing");
  const listAgain = async () => {
    await refreshOffers();
    await Promise.all(
      connected.map(({ daemon }) => listHarnesses(daemon, true)),
    );
  };

  return (
    <section
      className="settings models-settings"
      aria-labelledby="models-title"
    >
      <div className="toolbar">
        <h2 id="models-title">
          <Icon name="bot" />
          Models and agents
        </h2>
        <button
          type="button"
          className="icon-button"
          disabled={listing}
          onClick={() => void listAgain()}
        >
          <Icon name="reload" />
          {listing ? "Listing" : "List again"}
        </button>
      </div>
      <div className="settings-body">
        <NewTasks harnesses={harnesses} />
        <Harnesses daemons={daemons} />
        <ComposerMenu harnesses={harnesses} />
      </div>
    </section>
  );
}
