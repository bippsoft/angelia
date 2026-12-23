import { ApiError, PasskeyCancelled } from "@angelia/client";

/** A sentence for the user from a failed login, setup or logout. */
export function describeApiError(error: unknown): string {
  if (error instanceof PasskeyCancelled) return error.message;
  if (error instanceof DOMException)
    return `The browser refused the passkey: ${error.message}`;
  if (!(error instanceof ApiError)) {
    return error instanceof Error ? error.message : String(error);
  }
  switch (error.code) {
    case "unreachable":
      return "The coordinator cannot be reached. Check that it is running.";
    case "invalid_credentials":
      return "The username or password is wrong.";
    case "invalid_passkey":
      return "The passkey was not accepted.";
    case "passkey_exists":
      return "This passkey is registered already.";
    case "unknown_challenge":
      return "The passkey prompt took too long. Try again.";
    case "unknown_passkey":
      return "This passkey is not registered any more.";
    case "passkeys_disabled":
      return "Passkeys are off on this coordinator.";
    case "invalid_bootstrap_token":
      return "The bootstrap token is wrong. Copy it from the coordinator's log or from its `bootstrapTokenFile`.";
    case "bootstrap_token_expired":
      return "The bootstrap token expired. Restart the coordinator to issue a new one.";
    case "no_bootstrap_token":
      return "The coordinator holds no bootstrap token. Restart it to issue one.";
    case "owner_exists":
      return "The owner account exists already. Log in instead.";
    case "rate_limited":
      return `Too many attempts failed. Try again in ${error.retryAfter ?? 60} seconds.`;
    case "busy":
      return "The coordinator is checking other passwords. Try again in a moment.";
    default:
      return `${error.message} (\`${error.code}\`, HTTP ${error.status})`;
  }
}

/** The coordinator speaks a protocol version this build does not. */
export class VersionMismatch extends Error {
  override readonly name = "VersionMismatch";
  readonly found: number;

  constructor(found: number) {
    super(
      `The coordinator speaks protocol version ${found}, and this web client speaks version 1. Load the web client this coordinator serves.`,
    );
    this.found = found;
  }
}
