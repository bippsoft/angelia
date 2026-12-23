/** How long the client waits between connection attempts. */
export interface Backoff {
  /** The wait before the first retry, in milliseconds. */
  initialMs: number;
  /** The longest wait, in milliseconds. */
  maxMs: number;
  /** The factor each failed attempt multiplies the wait by. */
  factor: number;
  /**
   * The share of each wait drawn at random, from 0 to 1, so clients that
   * lost the same coordinator do not return at the same instant.
   */
  jitter: number;
}

export const DEFAULT_BACKOFF: Backoff = {
  initialMs: 500,
  maxMs: 30_000,
  factor: 2,
  jitter: 0.5,
};

/**
 * The wait before retry number `attempt`, counted from 1. `random` returns a
 * number in [0, 1).
 */
export function backoffDelay(
  backoff: Backoff,
  attempt: number,
  random: () => number,
): number {
  const exponent = Math.max(0, attempt - 1);
  const ceiling = Math.min(
    backoff.maxMs,
    backoff.initialMs * backoff.factor ** exponent,
  );
  return Math.round(ceiling * (1 - backoff.jitter * random()));
}
