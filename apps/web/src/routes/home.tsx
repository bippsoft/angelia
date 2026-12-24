import { useQuery } from "@tanstack/react-query";

import { statusQuery, useSession } from "../connection.ts";
import { platform } from "../platform.ts";
import { PasskeySection } from "./passkeys.tsx";

export function Home() {
  const session = useSession();
  const status = useQuery(statusQuery);
  if (session === undefined) return null;
  const expires = new Date(session.expires_at * 1000);
  return (
    <section className="home">
      <h2>No sessions yet</h2>
      <p>Agent sessions will be listed here once a daemon is enrolled.</p>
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
