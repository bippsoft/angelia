import type { LandingStopCode, Task } from "@angelia/protocol";
import { Icon } from "@angelia/ui";

/** A heading for each stable code of ADR 0085. */
const LANDING_STOPS: Record<LandingStopCode, string> = {
  target_moved: "The target branch moved",
  checks_failed: "A required check failed",
  checks_timed_out: "The required checks did not pass in time",
  push_refused: "The remote refused the push",
  signature_rejected: "The signature was rejected",
  signing_declined: "The signer declined",
  no_forge: "The daemon has no GitHub token",
  forge_failed: "The forge could not be reached",
  failed: "The landing failed",
};

/**
 * Why the last landing of `task` stopped, with the daemon's message. The
 * coordinator keeps the reason on the task until the next landing starts,
 * so the panel shows for as long as the task carries one.
 */
export function LandingStopped({ task }: { task: Task }) {
  const stopped = task.landing_stopped;
  if (stopped === undefined || stopped === null) return null;
  return (
    <section
      className="panel landing-stopped"
      role="status"
      aria-labelledby="landing-stopped-title"
      data-code={stopped.code}
    >
      <h3 id="landing-stopped-title">
        <Icon name="alert" /> {LANDING_STOPS[stopped.code]}
      </h3>
      <p>{stopped.message}</p>
    </section>
  );
}
