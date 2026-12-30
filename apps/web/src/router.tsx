// The route tree, built in code under ADR 0025 and ADR 0046.
//
// | Path | Screen |
// | --- | --- |
// | `/setup` | First-run setup, only while no owner exists |
// | `/login` | Login, only once the owner exists |
// | `/` | The shell, which needs a session |
// | `/new` | The new task form |
// | `/tasks/$taskId` | One task, opened from the session sidebar |
// | `/tasks/$taskId/environment` | The task environment of ADR 0073 |
// | `/tasks/$taskId/review` | The review of the task's diff under ADR 0088 |
// | `/signing/$nonce` | A signing request of ADR 0079, filled on the desktop app alone |
// | `/settings` | Settings, Appearance |
// | `/settings/models` | Settings, Models and agents |
// | `/settings/daemons` | Settings, Daemons, for the owner under ADR 0093 |
import { PROTOCOL_VERSION } from "@angelia/client";
import type { QueryClient } from "@tanstack/react-query";
import {
  createRootRouteWithContext,
  createRoute,
  createRouter,
  redirect,
} from "@tanstack/react-router";

import {
  loginReason,
  queryClient,
  sessionQuery,
  statusQuery,
  type LoginReason,
} from "./connection.ts";
import { EnvironmentPage } from "./routes/environment.tsx";
import { Home } from "./routes/home.tsx";
import { LoginPage } from "./routes/login.tsx";
import { NewTaskPage } from "./routes/new-task.tsx";
import { VersionMismatch } from "./messages.ts";
import { NotFound, Root, RootError } from "./routes/root.tsx";
import { ReviewPage } from "./routes/review.tsx";
import { DaemonsPage } from "./routes/settings-daemons.tsx";
import { ModelsPage } from "./routes/settings-models.tsx";
import { AppearancePage } from "./routes/settings.tsx";
import { SetupPage } from "./routes/setup.tsx";
import { SigningPage } from "./routes/signing.tsx";
import { Shell, ShellError } from "./routes/shell.tsx";
import { TaskPage } from "./routes/task.tsx";

export interface RouterContext {
  queryClient: QueryClient;
}

const rootRoute = createRootRouteWithContext<RouterContext>()({
  beforeLoad: async ({ context }) => {
    const status = await context.queryClient.query(statusQuery);
    if (status.protocol_version !== PROTOCOL_VERSION) {
      throw new VersionMismatch(status.protocol_version);
    }
    return { status };
  },
  component: Root,
  errorComponent: RootError,
  notFoundComponent: NotFound,
});

const setupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "setup",
  beforeLoad: ({ context }) => {
    if (context.status.owner_exists) throw redirect({ to: "/login" });
  },
  component: SetupPage,
});

export interface LoginSearch {
  /** The path to return to after logging in. */
  redirect?: string;
  /** Why the shell sent the user here. */
  reason?: LoginReason;
}

const reasons: readonly string[] = [
  "session_expired",
  "logged_out",
  "unauthenticated",
];

const loginRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "login",
  validateSearch: (search: Record<string, unknown>): LoginSearch => ({
    // Only a path on this origin, so the parameter cannot send the user away.
    redirect:
      typeof search.redirect === "string" &&
      /^\/(?![/\\])/.test(search.redirect)
        ? search.redirect
        : undefined,
    reason:
      typeof search.reason === "string" && reasons.includes(search.reason)
        ? (search.reason as LoginReason)
        : undefined,
  }),
  beforeLoad: ({ context }) => {
    if (!context.status.owner_exists) throw redirect({ to: "/setup" });
  },
  component: LoginPage,
});

/** The layout of every screen that needs a session. */
const shellRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: "shell",
  beforeLoad: async ({ context, location }) => {
    if (!context.status.owner_exists) throw redirect({ to: "/setup" });
    try {
      const session = await context.queryClient.query(
        sessionQuery(context.status.tenant),
      );
      return { session };
    } catch (error) {
      const reason = loginReason(error);
      if (reason === undefined) throw error;
      context.queryClient.removeQueries({
        queryKey: sessionQuery(context.status.tenant).queryKey,
      });
      throw redirect({
        to: "/login",
        search: {
          redirect: location.href,
          reason: reason === "unauthenticated" ? undefined : reason,
        },
      });
    }
  },
  component: Shell,
  errorComponent: ShellError,
});

const homeRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "/",
  component: Home,
});

const newTaskRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "new",
  component: NewTaskPage,
});

const taskRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "tasks/$taskId",
  component: TaskPage,
});

const environmentRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "tasks/$taskId/environment",
  component: EnvironmentPage,
});

const reviewRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "tasks/$taskId/review",
  component: ReviewPage,
});

const signingRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "signing/$nonce",
  component: SigningPage,
});

const settingsRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "settings",
  component: AppearancePage,
});

const modelsRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "settings/models",
  component: ModelsPage,
});

const daemonsRoute = createRoute({
  getParentRoute: () => shellRoute,
  path: "settings/daemons",
  component: DaemonsPage,
});

const routeTree = rootRoute.addChildren([
  setupRoute,
  loginRoute,
  shellRoute.addChildren([
    homeRoute,
    newTaskRoute,
    taskRoute,
    environmentRoute,
    reviewRoute,
    signingRoute,
    settingsRoute,
    modelsRoute,
    daemonsRoute,
  ]),
]);

export const router = createRouter({
  routeTree,
  context: { queryClient },
  defaultPendingMs: 300,
});

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
