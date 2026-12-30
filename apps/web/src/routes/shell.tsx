import {
  ConnectionClosedError,
  describeClose,
  describeUnsupportedVersion,
  needsUser,
  UnsupportedVersionError,
} from "@angelia/client";
import { Icon, type IconName, useCommands } from "@angelia/ui";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  type ErrorComponentProps,
  Link,
  Outlet,
  useLocation,
  useNavigate,
  useParams,
  useRouter,
} from "@tanstack/react-router";
import { useEffect } from "react";

import { registry } from "../commands.ts";
import {
  api,
  client,
  dismissProblem,
  sessionKey,
  useConnectionState,
  useProblems,
  useSession,
} from "../connection.ts";
import { resetEnvironments } from "../environments.ts";
import { resetHarnesses } from "../harnesses.ts";
import { toggleDetails, toggleInspector } from "../layout.ts";
import { describeApiError } from "../messages.ts";
import {
  refreshOffers,
  repositoryName,
  resetNewTasks,
  useOffers,
} from "../new-task.ts";
import { forgetSent } from "../prompt-history.ts";
import { resetReviews, usePendingCount } from "../reviews.ts";
import { useSidebarCommands } from "../sidebar-commands.ts";
import { resetTasks, TASK_STATES, useTasks } from "../tasks.ts";
import { SessionFooter } from "./footer.tsx";
import { Inspector } from "./inspector.tsx";
import { SettingsNav } from "./settings.tsx";
import { SigningRequests } from "./signing.tsx";
import { Sidebar } from "./sidebar.tsx";
import { StatusLine } from "./status-line.tsx";

/**
 * The three columns of ADR 0059 around every screen that needs a session.
 * The session column, or the settings sections in Settings, sits on the
 * left, the open view with its header and status line in the center, and
 * the inspector or its rail on the right.
 */
export function Shell() {
  const session = useSession();
  const state = useConnectionState();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const inSettings = useLocation({
    select: (location) => location.pathname.startsWith("/settings"),
  });

  const logout = useMutation({
    mutationFn: async () => {
      // Stopping first means the 4002 close that follows is not read as a
      // logout from elsewhere.
      client.stop();
      await api.logout();
    },
    onSuccess: async () => {
      queryClient.removeQueries({ queryKey: sessionKey });
      resetTasks();
      resetNewTasks();
      resetHarnesses();
      resetEnvironments();
      forgetSent();
      resetReviews();
      await navigate({ to: "/login" });
    },
    onError: () => {
      if (session !== undefined) client.start(session.tenant);
    },
  });

  // The offers name the rows by repository path, so they are listed once
  // the shell has a session, and again each time the form opens.
  useEffect(() => void refreshOffers(), []);

  // Re-render once a command registers, for the shortcuts shown.
  useCommands(registry);
  useSidebarCommands();
  useEffect(
    () =>
      registry.register([
        {
          id: "details.toggle",
          title: "Turn details on or off",
          group: "Layout",
          shortcut: "Alt+D",
          run: toggleDetails,
        },
        {
          id: "inspector.toggle",
          title: "Show or hide the inspector",
          group: "Layout",
          shortcut: "Alt+I",
          run: toggleInspector,
        },
      ]),
    [],
  );
  useEffect(
    () =>
      registry.register([
        {
          id: "task.new",
          title: "New task",
          group: "Tasks",
          shortcut: "Alt+N",
          run: () => void navigate({ to: "/new" }),
        },
      ]),
    [navigate],
  );
  const { mutate: logOut, isPending: loggingOut } = logout;
  useEffect(
    () =>
      registry.register([
        {
          id: "session.logout",
          title: "Log out",
          group: "Session",
          shortcut: "Alt+Shift+Q",
          enabled: () => !loggingOut,
          run: () => logOut(),
        },
        {
          id: "connection.retry",
          title: "Reconnect now",
          group: "Session",
          shortcut: "Alt+R",
          enabled: () => client.state.status === "waiting",
          run: () => client.retryNow(),
        },
      ]),
    [logOut, loggingOut],
  );

  // A final close that logging in again does not fix replaces the view.
  const blocked =
    state.status === "closed" &&
    ["unsupported_version", "refused", "transport"].includes(state.reason.kind)
      ? describeClose(state.reason)
      : undefined;

  const footer = (
    <SessionFooter
      state={state}
      user={session?.display_name ?? session?.username}
      loggingOut={logout.isPending}
      onLogOut={() => logout.mutate()}
      hint={
        inSettings
          ? "Settings are kept in this browser"
          : `${registry.keys("sidebar.next")} and ${registry.keys("sidebar.previous")} move · ${registry.keys("sidebar.attention")} opens the next that needs you`
      }
    />
  );

  return (
    <div className="shell">
      {inSettings ? (
        <SettingsNav footer={footer} />
      ) : (
        <Sidebar footer={footer} />
      )}
      <main className="column center">
        <CenterHeader inSettings={inSettings} />
        {logout.isError && (
          <p role="alert" className="error banner">
            Logging out failed. {describeApiError(logout.error)}
          </p>
        )}
        <Problems />
        <SigningRequests />
        <div className="view">
          {blocked === undefined ? (
            <Outlet />
          ) : (
            <p role="alert" className="error">
              {blocked}
            </p>
          )}
        </div>
        <StatusLine />
      </main>
      <Inspector />
    </div>
  );
}

/** The views of ADR 0059 that have no data yet, shown and disabled. */
const LATER_VIEWS: readonly { name: string; icon: IconName }[] = [
  { name: "Terminal", icon: "term" },
  { name: "Preview", icon: "globe" },
  { name: "Repo", icon: "repo" },
  { name: "Agents", icon: "bot" },
];

/** The title of the open task with its state, and the view tabs. */
function CenterHeader({ inSettings }: { inSettings: boolean }) {
  const { taskId } = useParams({ strict: false });
  const offers = useOffers();
  const view = useTasks();
  const task = taskId === undefined ? undefined : view.tasks.get(taskId);
  const onNew = useLocation({
    select: (location) => location.pathname === "/new",
  });
  // The environment view of ADR 0073 is no tab, so Chat is not current there.
  const onEnvironment = useLocation({
    select: (location) => location.pathname.endsWith("/environment"),
  });
  const onReview = useLocation({
    select: (location) => location.pathname.endsWith("/review"),
  });
  const pending = usePendingCount(taskId);
  const state = task === undefined ? undefined : TASK_STATES[task.state];

  let title = "angelia";
  if (inSettings) title = "Settings";
  else if (onNew) title = "New task";
  else if (task !== undefined)
    title = repositoryName(offers, task.daemon, task.repository);
  else if (taskId !== undefined)
    title = view.listed ? "No such session" : "Listing sessions";

  return (
    <header className="column-header center-header">
      <h1>
        {title}{" "}
        {!inSettings && task !== undefined && state !== undefined && (
          <span
            className="title-state"
            data-state={task.state}
            data-attention={needsUser(task.state) ? "" : undefined}
          >
            {state.label}
          </span>
        )}
      </h1>
      <nav className="tabs" aria-label="Views">
        {taskId === undefined ? (
          <Link
            to="/"
            className="tab"
            aria-current={!inSettings ? "page" : undefined}
          >
            <Icon name="chat" />
            Chat
          </Link>
        ) : (
          <Link
            to="/tasks/$taskId"
            params={{ taskId }}
            className="tab"
            activeOptions={{ exact: true }}
            aria-current={
              !inSettings && !onEnvironment && !onReview ? "page" : undefined
            }
          >
            <Icon name="chat" />
            Chat
          </Link>
        )}
        {taskId === undefined ? (
          <button type="button" className="tab" disabled title="Open a task">
            <Icon name="eye" />
            Review
          </button>
        ) : (
          <Link
            to="/tasks/$taskId/review"
            params={{ taskId }}
            className="tab"
            aria-current={onReview ? "page" : undefined}
          >
            <Icon name="eye" />
            Review
            {pending !== undefined && pending > 0 && (
              <span className="review-badge" aria-label={`${pending} pending`}>
                {pending}
              </span>
            )}
          </Link>
        )}
        {LATER_VIEWS.map(({ name, icon }) => (
          <button
            key={name}
            type="button"
            className="tab"
            disabled
            title="Not built yet"
          >
            <Icon name={icon} />
            {name}
          </button>
        ))}
        <Link
          to="/settings"
          className="tab"
          aria-current={inSettings ? "page" : undefined}
        >
          <Icon name="sliders" />
          Settings
        </Link>
      </nav>
    </header>
  );
}

function Problems() {
  const problems = useProblems();
  if (problems.length === 0) return null;
  return (
    <ul className="problems" aria-label="Protocol errors">
      {problems.map((problem) => (
        <li key={problem.id} role="alert" className="error banner">
          {problem.message}
          {problem.error !== undefined && ` (code ${problem.error.code})`}
          <button
            type="button"
            className="link"
            onClick={() => dismissProblem(problem.id)}
          >
            Dismiss
          </button>
        </li>
      ))}
    </ul>
  );
}

/** Shown when the shell cannot get a session for a reason other than login. */
export function ShellError({ error }: ErrorComponentProps) {
  const router = useRouter();
  const queryClient = useQueryClient();
  let message = error instanceof Error ? error.message : String(error);
  if (error instanceof UnsupportedVersionError)
    message = describeUnsupportedVersion(error.versions);
  else if (error instanceof ConnectionClosedError)
    message = describeClose(error.reason);

  return (
    <main className="card">
      <h1 className="brand">angelia</h1>
      <p role="alert" className="error">
        {message}
      </p>
      <button
        type="button"
        onClick={() => {
          queryClient.removeQueries({ queryKey: sessionKey });
          void router.invalidate();
        }}
      >
        Try again
      </button>
    </main>
  );
}
