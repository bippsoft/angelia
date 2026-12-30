// The HTTP endpoints of the coordinator's client server, per ADR 0043. Only
// `AccountSession` is generated from `angelia-protocol`, so the other bodies
// are declared here until they move into the schema.
import type {
  AccountSession,
  DaemonId,
  ProtocolVersion,
  TenantId,
} from "@angelia/protocol";

import type {
  AuthenticationJSON,
  CreationOptionsJSON,
  RegistrationJSON,
  RequestOptionsJSON,
} from "./passkey.ts";

export const STATUS_PATH = "/api/v1/status";
export const BOOTSTRAP_PATH = "/api/v1/bootstrap";
export const LOGIN_PATH = "/api/v1/login";
export const LOGOUT_PATH = "/api/v1/logout";
export const WEBSOCKET_PATH = "/api/v1/ws";
export const PASSKEYS_PATH = "/api/v1/passkeys";
export const PASSKEY_REGISTER_OPTIONS_PATH =
  "/api/v1/passkeys/register/options";
export const PASSKEY_REGISTER_PATH = "/api/v1/passkeys/register";
export const PASSKEY_REMOVE_PATH = "/api/v1/passkeys/remove";
export const PASSKEY_LOGIN_OPTIONS_PATH = "/api/v1/passkeys/login/options";
export const PASSKEY_LOGIN_PATH = "/api/v1/passkeys/login";
export const DAEMONS_PATH = "/api/v1/daemons";
export const JOIN_TOKENS_PATH = "/api/v1/daemons/join-tokens";

/** The answer of `GET /api/v1/status`. */
export interface CoordinatorStatus {
  protocol_version: number;
  tenant: TenantId;
  owner_exists: boolean;
  /** Whether the coordinator has a WebAuthn relying party, under ADR 0050. */
  passkeys: boolean;
}

/** A registered passkey, with times in Unix seconds. */
export interface PasskeyInfo {
  /** The credential id in unpadded base64url. */
  id: string;
  created_at: number;
  last_used_at: number | null;
}

/** An enrolled daemon as `GET /api/v1/daemons` lists it, with times in Unix seconds. */
export interface DaemonInfo {
  id: DaemonId;
  tenant: TenantId;
  /** The name the daemon enrolled with, when it gave one. */
  name: string | null;
  enrolled_by: string;
  enrolled_at: number;
  revoked_at: number | null;
  /** Whether the daemon holds a connection to the coordinator that answered. */
  connected: boolean;
}

/**
 * The answer of `POST /api/v1/daemons/join-tokens`. The coordinator keeps
 * only the token's digest, so this answer is the one place it appears.
 */
export interface JoinToken {
  /** `agj_` and 43 characters, which a daemon presents once. */
  token: string;
  id: string;
  /** Unix seconds, one hour after the token was minted. */
  expires_at: number;
}

/** The body of `POST /api/v1/login`. */
export interface LoginBody {
  username: string;
  password: string;
}

/** The body of `POST /api/v1/bootstrap`. */
export interface BootstrapBody {
  token: string;
  password: string;
  username?: string;
  display_name?: string;
}

/**
 * The answer of a login or bootstrap. A browser authenticates with the
 * `angelia_session` cookie the same answer sets, so the web client never
 * keeps `token`.
 */
export interface LoggedIn {
  token: string;
  session: AccountSession;
}

/** The stable codes of the coordinator's error answers. */
export type ApiErrorCode =
  | "owner_exists"
  | "no_bootstrap_token"
  | "invalid_bootstrap_token"
  | "bootstrap_token_expired"
  | "invalid_password"
  | "invalid_credentials"
  | "invalid_passkey"
  | "passkey_exists"
  | "passkeys_disabled"
  | "unknown_passkey"
  | "unknown_challenge"
  | "rate_limited"
  | "busy"
  | "unauthenticated"
  | "cross_origin"
  | "invalid_request"
  | "unsupported_media_type"
  | "payload_too_large"
  | "internal_error"
  | "not_found"
  | "forbidden"
  | "unknown_daemon"
  | (string & {});

/** An error answer, or a coordinator that could not be reached. */
export class ApiError extends Error {
  override readonly name = "ApiError";
  /** The HTTP status, or 0 when no answer arrived. */
  readonly status: number;
  readonly code: ApiErrorCode;
  /** Seconds from `Retry-After`, on 429 and 503. */
  readonly retryAfter: number | undefined;

  constructor(
    status: number,
    code: ApiErrorCode,
    message: string,
    retryAfter?: number,
  ) {
    super(message);
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

/** The protocol version this client speaks. */
export const PROTOCOL_VERSION: ProtocolVersion = 1;

/** Calls the coordinator's HTTP API at one origin. */
export class CoordinatorApi {
  readonly #origin: string;
  readonly #fetch: typeof fetch;

  /**
   * `origin` is such as `https://c.example:8470`, and the empty default
   * means the page's own origin.
   */
  constructor(
    origin = "",
    fetcher: typeof fetch = (...args) => fetch(...args),
  ) {
    this.#origin = origin;
    this.#fetch = fetcher;
  }

  status(): Promise<CoordinatorStatus> {
    return this.call<CoordinatorStatus>("GET", STATUS_PATH);
  }

  login(body: LoginBody): Promise<LoggedIn> {
    return this.call<LoggedIn>("POST", LOGIN_PATH, body);
  }

  bootstrap(body: BootstrapBody): Promise<LoggedIn> {
    return this.call<LoggedIn>("POST", BOOTSTRAP_PATH, body);
  }

  /** Every daemon of the tenant, revoked ones included, under ADR 0045. */
  daemons(): Promise<{ daemons: DaemonInfo[] }> {
    return this.call("GET", DAEMONS_PATH);
  }

  /** Mints a join token that enrolls one daemon within the hour. */
  mintJoinToken(): Promise<JoinToken> {
    return this.call("POST", JOIN_TOKENS_PATH, {});
  }

  /** Revokes a daemon, which closes its connections and ends its tokens. */
  async revokeDaemon(id: DaemonId): Promise<void> {
    await this.call<undefined>(
      "POST",
      `${DAEMONS_PATH}/${encodeURIComponent(id)}/revoke`,
    );
  }

  passkeys(): Promise<{ passkeys: PasskeyInfo[] }> {
    return this.call("GET", PASSKEYS_PATH);
  }

  /** Creation options for a new passkey, after checking the password again. */
  passkeyRegistrationOptions(password: string): Promise<CreationOptionsJSON> {
    return this.call("POST", PASSKEY_REGISTER_OPTIONS_PATH, { password });
  }

  registerPasskey(credential: RegistrationJSON): Promise<PasskeyInfo> {
    return this.call("POST", PASSKEY_REGISTER_PATH, credential);
  }

  /** Removes one of the user's passkeys, after checking the password again. */
  removePasskey(id: string, password: string): Promise<void> {
    return this.call("POST", PASSKEY_REMOVE_PATH, { id, password });
  }

  passkeyLoginOptions(): Promise<RequestOptionsJSON> {
    return this.call("POST", PASSKEY_LOGIN_OPTIONS_PATH, {});
  }

  passkeyLogin(credential: AuthenticationJSON): Promise<LoggedIn> {
    return this.call("POST", PASSKEY_LOGIN_PATH, credential);
  }

  async logout(): Promise<void> {
    await this.call<undefined>("POST", LOGOUT_PATH);
  }

  /**
   * Asks why a WebSocket upgrade failed, which a browser does not reveal.
   * The coordinator checks the session before the upgrade headers, so a
   * plain `GET` of the upgrade path answers 401 without a valid session, 403
   * from another origin, and 426 when the session is valid.
   */
  async probeUpgrade(): Promise<ApiError | undefined> {
    try {
      await this.call<unknown>("GET", WEBSOCKET_PATH);
      return undefined;
    } catch (error) {
      if (!(error instanceof ApiError)) throw error;
      if (error.status === 401 || error.status === 403) return error;
      return undefined;
    }
  }

  /** The WebSocket URL for this origin. */
  websocketUrl(base: { protocol: string; host: string }): string {
    const origin =
      this.#origin === "" ? `${base.protocol}//${base.host}` : this.#origin;
    return origin.replace(/^http/, "ws") + WEBSOCKET_PATH;
  }

  private async call<T>(
    method: "GET" | "POST",
    path: string,
    body?: unknown,
  ): Promise<T> {
    let response: Response;
    try {
      response = await this.#fetch(this.#origin + path, {
        method,
        credentials: "same-origin",
        headers:
          body === undefined ? {} : { "content-type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
    } catch (error) {
      throw new ApiError(
        0,
        "unreachable",
        `the coordinator cannot be reached: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
    if (response.status === 204) return undefined as T;
    const text = await response.text();
    let parsed: unknown;
    try {
      parsed = text === "" ? undefined : JSON.parse(text);
    } catch {
      parsed = undefined;
    }
    if (response.ok) return parsed as T;
    const failure = isErrorBody(parsed)
      ? parsed
      : {
          error: "http_error",
          message: `the coordinator answered ${response.status}`,
        };
    const retryAfter = Number(response.headers.get("retry-after") ?? NaN);
    throw new ApiError(
      response.status,
      failure.error,
      failure.message,
      Number.isFinite(retryAfter) ? retryAfter : undefined,
    );
  }
}

function isErrorBody(
  value: unknown,
): value is { error: string; message: string } {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as { error?: unknown }).error === "string" &&
    typeof (value as { message?: unknown }).message === "string"
  );
}
