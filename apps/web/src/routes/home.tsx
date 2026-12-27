import { useQuery } from "@tanstack/react-query";

import { registry } from "../commands.ts";
import { statusQuery, useSession } from "../connection.ts";
import { useTasks } from "../tasks.ts";
import { platform } from "../platform.ts";
import { PasskeySection } from "./passkeys.tsx";

export function Home() {
  const session = useSession();
  const status = useQuery(statusQuery);
  const { tasks } = useTasks();
  if (session === undefined) return null;
  const expires = new Date(session.expires_at * 1000);
  return (
    <section className="home">
      {tasks.size === 0 ? (
        <>
          <h2>No sessions yet</h2>
          <p>
            Start one with New task in the session column, or press{" "}
            <kbd>{registry.keys("task.new")}</kbd>.
          </p>
        </>
      ) : (
        <>
          <h2>Pick a session</h2>
          <p>
            Open one from the sidebar, or press{" "}
            <kbd>{registry.keys("sidebar.next")}</kbd> for the first.
          </p>
        </>
      )}
      <dl>
        <dt>User</dt>
        <dd>{session.username}</dd>
        <dt>Tenant</dt>
        <dd>{session.tenant}</dd>
        <dt>Session ends</dt>
        <dd>
          <time dateTime={expires.toISOString()}>
            {expires.toLocaleString()}
          </time>
        </dd>
      </dl>
      {platform.passkeys && status.data?.passkeys === true && (
        <PasskeySection />
      )}
    </section>
  );
}
