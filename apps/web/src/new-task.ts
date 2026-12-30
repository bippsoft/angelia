// The page's side of the task creation flow of ADR 0068. The offers are the
// repositories of each daemon that answered the last listing, with each
// repository registered on this page since. Each task created on this page
// is prepared here, and `environment/status` adds the build's last lines to
// the environment step while it runs. The state lives in the page's memory,
// so a reload leaves a task where its preparation stopped.
import {
  approveEnvrc,
  type DaemonOffer,
  describeError,
  harnessFor,
  listOffers,
  newTaskChoice,
  newPreparation,
  type Preparation,
  prepare,
  type RegistrationInput,
  registerRepository,
} from "@angelia/client";
import type {
  DaemonId,
  EnvironmentStatus,
  Repository,
  RepositoryId,
  Task,
  TaskId,
} from "@angelia/protocol";
import { useSyncExternalStore } from "react";

import { api, client } from "./connection.ts";
import { recordEnvironment } from "./environments.ts";
import { listHarnesses } from "./harnesses.ts";
import { modelSettings } from "./model-settings.ts";

export interface Offers {
  daemons: readonly DaemonOffer[];
  /** Whether a listing is running. */
  listing: boolean;
  /** Why the last listing failed as a whole. */
  error: string | undefined;
}

export interface PreparationView extends Preparation {
  /** Whether a step is running, so the page offers no retry meanwhile. */
  busy: boolean;
  /** The last `environment/status` of the task. */
  build: EnvironmentStatus | undefined;
  /** Why the last `.envrc` approval failed. */
  approvalError: string | undefined;
}

interface State {
  offers: Offers;
  preparations: ReadonlyMap<TaskId, PreparationView>;
}

const EMPTY: State = {
  offers: { daemons: [], listing: false, error: undefined },
  preparations: new Map(),
};

let state = EMPTY;
const listeners = new Set<() => void>();

function publish(next: State): void {
  state = next;
  listeners.forEach((listener) => listener());
}

function useStore<T>(select: (state: State) => T): T {
  return useSyncExternalStore(
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    () => select(state),
  );
}

export const useOffers = () => useStore((state) => state.offers);

export function usePreparation(
  id: TaskId | undefined,
): PreparationView | undefined {
  return useStore((state) =>
    id === undefined ? undefined : state.preparations.get(id),
  );
}

/** Lists the daemons again and asks each one for its repositories. */
export async function refreshOffers(): Promise<void> {
  if (state.offers.listing) return;
  publish({ ...state, offers: { ...state.offers, listing: true } });
  try {
    const { daemons } = await api.daemons();
    const offered = await listOffers(client, daemons);
    publish({
      ...state,
      offers: { daemons: offered, listing: false, error: undefined },
    });
  } catch (error) {
    publish({
      ...state,
      offers: { ...state.offers, listing: false, error: describeError(error) },
    });
  }
}

/**
 * Registers a repository on `daemon` under ADR 0094 and puts the answer in
 * that daemon's offer at once, so the new task form offers it without
 * listing again. Registering a path again keeps its id under ADR 0055, so
 * the answer replaces the repository it updates.
 */
export async function registerOnDaemon(
  daemon: DaemonId,
  input: RegistrationInput,
): Promise<Repository> {
  const repository = await registerRepository(client, daemon, input);
  const daemons = state.offers.daemons.map((offer): DaemonOffer => {
    if (offer.daemon !== daemon || offer.status !== "connected") return offer;
    const known = offer.repositories.some((held) => held.id === repository.id);
    return {
      ...offer,
      repositories: known
        ? offer.repositories.map((held) =>
            held.id === repository.id ? repository : held,
          )
        : [...offer.repositories, repository],
    };
  });
  publish({ ...state, offers: { ...state.offers, daemons } });
  return repository;
}

/**
 * The path of a repository from the last listing, which names a task better
 * than the repository id the task carries.
 */
export function repositoryName(
  offers: Offers,
  daemon: DaemonId,
  repository: RepositoryId,
): string {
  for (const offer of offers.daemons)
    if (offer.daemon === daemon && offer.status === "connected")
      for (const known of offer.repositories)
        if (known.id === repository)
          return known.path.split("/").filter(Boolean).at(-1) ?? known.path;
  return repository;
}

function update(id: TaskId, change: Partial<PreparationView>): void {
  const held = state.preparations.get(id);
  if (held === undefined) return;
  publish({
    ...state,
    preparations: new Map(state.preparations).set(id, { ...held, ...change }),
  });
}

async function run(id: TaskId): Promise<void> {
  const held = state.preparations.get(id);
  if (held === undefined || held.busy) return;
  update(id, { busy: true });
  // Only the task and the steps come from the flow, so `busy` and the
  // build lines that arrive meanwhile stay as the page holds them. The lines
  // of an earlier attempt go when the environment step starts again. The
  // first turn takes its model, level and mode from the defaults of
  // ADR 0060, against what the task's daemon reports for its harness.
  const firstTurn = async ({ daemon, agent }: Task) =>
    newTaskChoice(
      harnessFor(await listHarnesses(daemon), agent),
      modelSettings(),
    );
  await prepare(
    client,
    held,
    ({ task, steps, environment }) => {
      const before = state.preparations.get(id);
      const starts =
        steps.environment.status === "running" &&
        before?.steps.environment.status !== "running";
      // Each answer of the environment step also feeds the environment
      // record that the sidebar, the status line and the view show.
      if (environment !== undefined && environment !== before?.environment)
        recordEnvironment(id, environment);
      update(id, {
        task,
        steps,
        environment,
        ...(starts ? { build: undefined } : {}),
      });
    },
    firstTurn,
  );
  update(id, { busy: false });
}

/**
 * Records the task with `task/create` and starts preparing it. It resolves
 * with the task once the coordinator stored it, while the preparation goes
 * on.
 */
export async function createTask(input: {
  daemon: DaemonId;
  repository: RepositoryId;
  agent: string;
  prompt: string;
}): Promise<TaskId> {
  const task = await client.request("task/create", {
    daemon: input.daemon,
    repository: input.repository,
    agent: input.agent,
  });
  publish({
    ...state,
    preparations: new Map(state.preparations).set(task.id, {
      ...newPreparation(task, input.prompt),
      busy: false,
      build: undefined,
      approvalError: undefined,
    }),
  });
  // The daemon answers `harness/list` while the task is prepared, so the
  // first turn need not wait for it.
  void listHarnesses(task.daemon);
  void run(task.id);
  return task.id;
}

/** Runs the preparation again from the step that stopped it. */
export function retryPreparation(id: TaskId): void {
  void run(id);
}

/** Approves the `.envrc` the task waits on, then resumes the preparation. */
export async function approveAndContinue(id: TaskId): Promise<void> {
  const held = state.preparations.get(id);
  if (held === undefined || held.busy) return;
  update(id, { busy: true, approvalError: undefined });
  try {
    await approveEnvrc(client, held);
  } catch (error) {
    update(id, { busy: false, approvalError: describeError(error) });
    return;
  }
  update(id, { busy: false });
  await run(id);
}

client.on("environment/status", (status) =>
  update(status.task, { build: status }),
);

/** Forgets the offers and every preparation, for the next user to log in. */
export function resetNewTasks(): void {
  publish(EMPTY);
}
