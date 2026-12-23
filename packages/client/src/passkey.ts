// Passkey ceremonies in the browser under ADR 0050. The coordinator sends
// WebAuthn options as JSON with every binary member in unpadded base64url,
// and takes the browser's credential back in the same form. The conversions
// are written out here rather than through `PublicKeyCredential.toJSON()`
// and `parseCreationOptionsFromJSON`, since not every webview has them.
import type { CoordinatorApi, LoggedIn, PasskeyInfo } from "./http.ts";

/** `PublicKeyCredentialCreationOptionsJSON` as the coordinator sends it. */
export interface CreationOptionsJSON {
  rp: { id: string; name: string };
  user: { id: string; name: string; displayName: string };
  challenge: string;
  pubKeyCredParams: { type: "public-key"; alg: number }[];
  timeout: number;
  excludeCredentials: { type: "public-key"; id: string }[];
  authenticatorSelection: {
    residentKey: ResidentKeyRequirement;
    requireResidentKey: boolean;
    userVerification: UserVerificationRequirement;
  };
  attestation: AttestationConveyancePreference;
}

/** `PublicKeyCredentialRequestOptionsJSON` as the coordinator sends it. */
export interface RequestOptionsJSON {
  challenge: string;
  timeout: number;
  rpId: string;
  allowCredentials: { type: "public-key"; id: string }[];
  userVerification: UserVerificationRequirement;
}

/** `RegistrationResponseJSON`, the members the coordinator reads. */
export interface RegistrationJSON {
  id: string;
  rawId: string;
  type: string;
  response: { clientDataJSON: string; attestationObject: string };
}

/** `AuthenticationResponseJSON`, the members the coordinator reads. */
export interface AuthenticationJSON {
  id: string;
  rawId: string;
  type: string;
  response: {
    clientDataJSON: string;
    authenticatorData: string;
    signature: string;
    userHandle: string | null;
  };
}

export function bytesToBase64url(bytes: ArrayBuffer | Uint8Array): string {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let binary = "";
  for (const byte of view) binary += String.fromCharCode(byte);
  return btoa(binary)
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

export function base64urlToBytes(text: string): Uint8Array<ArrayBuffer> {
  const base64 = text.replace(/-/g, "+").replace(/_/g, "/");
  const binary = atob(
    base64.padEnd(base64.length + ((4 - (base64.length % 4)) % 4), "="),
  );
  const bytes = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

export function creationOptions(
  json: CreationOptionsJSON,
): PublicKeyCredentialCreationOptions {
  return {
    ...json,
    user: { ...json.user, id: base64urlToBytes(json.user.id) },
    challenge: base64urlToBytes(json.challenge),
    excludeCredentials: json.excludeCredentials.map((credential) => ({
      ...credential,
      id: base64urlToBytes(credential.id),
    })),
  };
}

export function requestOptions(
  json: RequestOptionsJSON,
): PublicKeyCredentialRequestOptions {
  return {
    ...json,
    challenge: base64urlToBytes(json.challenge),
    allowCredentials: json.allowCredentials.map((credential) => ({
      ...credential,
      id: base64urlToBytes(credential.id),
    })),
  };
}

export function registrationJSON(
  credential: PublicKeyCredential,
): RegistrationJSON {
  const response = credential.response as AuthenticatorAttestationResponse;
  return {
    id: credential.id,
    rawId: bytesToBase64url(credential.rawId),
    type: credential.type,
    response: {
      clientDataJSON: bytesToBase64url(response.clientDataJSON),
      attestationObject: bytesToBase64url(response.attestationObject),
    },
  };
}

export function authenticationJSON(
  credential: PublicKeyCredential,
): AuthenticationJSON {
  const response = credential.response as AuthenticatorAssertionResponse;
  return {
    id: credential.id,
    rawId: bytesToBase64url(credential.rawId),
    type: credential.type,
    response: {
      clientDataJSON: bytesToBase64url(response.clientDataJSON),
      authenticatorData: bytesToBase64url(response.authenticatorData),
      signature: bytesToBase64url(response.signature),
      userHandle:
        response.userHandle === null
          ? null
          : bytesToBase64url(response.userHandle),
    },
  };
}

/** The browser declined or the user cancelled, which the UI reports as such. */
export class PasskeyCancelled extends Error {
  override readonly name = "PasskeyCancelled";
}

async function ceremony<T>(run: () => Promise<Credential | null>): Promise<T> {
  let credential: Credential | null;
  try {
    credential = await run();
  } catch (error) {
    if (error instanceof DOMException && error.name === "NotAllowedError")
      throw new PasskeyCancelled(
        "The passkey prompt was cancelled or timed out.",
      );
    throw error;
  }
  if (credential === null)
    throw new PasskeyCancelled("The browser returned no passkey.");
  return credential as T;
}

/**
 * Adds a passkey to the logged-in user, which needs their password again.
 * `credentials` is `navigator.credentials` in a browser.
 */
export async function registerPasskey(
  api: CoordinatorApi,
  password: string,
  credentials: CredentialsContainer,
): Promise<PasskeyInfo> {
  const options = await api.passkeyRegistrationOptions(password);
  const credential = await ceremony<PublicKeyCredential>(() =>
    credentials.create({ publicKey: creationOptions(options) }),
  );
  return api.registerPasskey(registrationJSON(credential));
}

/** Logs in with any passkey the authenticator holds for this coordinator. */
export async function logInWithPasskey(
  api: CoordinatorApi,
  credentials: CredentialsContainer,
): Promise<LoggedIn> {
  const options = await api.passkeyLoginOptions();
  const credential = await ceremony<PublicKeyCredential>(() =>
    credentials.get({ publicKey: requestOptions(options) }),
  );
  return api.passkeyLogin(authenticationJSON(credential));
}
