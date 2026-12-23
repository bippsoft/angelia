import assert from "node:assert/strict";
import { describe, test } from "node:test";

import {
  type CreationOptionsJSON,
  authenticationJSON,
  base64urlToBytes,
  bytesToBase64url,
  creationOptions,
  registrationJSON,
  requestOptions,
} from "./passkey.ts";

describe("base64url", () => {
  test("round-trips every length without padding", () => {
    for (let length = 0; length < 40; length++) {
      const bytes = Uint8Array.from({ length }, (_, i) => (i * 37 + 250) % 256);
      const text = bytesToBase64url(bytes);
      assert.doesNotMatch(text, /[+/=]/);
      assert.deepEqual(base64urlToBytes(text), bytes);
    }
  });

  test("uses the URL alphabet", () => {
    assert.equal(bytesToBase64url(new Uint8Array([0xfb, 0xff])), "-_8");
    assert.deepEqual(base64urlToBytes("-_8"), new Uint8Array([0xfb, 0xff]));
  });
});

describe("options", () => {
  test("creation options decode the challenge, user id and excluded ids", () => {
    const json: CreationOptionsJSON = {
      rp: { id: "localhost", name: "Angelia" },
      user: { id: "AQID", name: "owner", displayName: "Owner" },
      challenge: "BAUG",
      pubKeyCredParams: [{ type: "public-key", alg: -7 }],
      timeout: 300_000,
      excludeCredentials: [{ type: "public-key", id: "Bwg" }],
      authenticatorSelection: {
        residentKey: "required",
        requireResidentKey: true,
        userVerification: "required",
      },
      attestation: "none",
    };
    const options = creationOptions(json);
    assert.deepEqual(options.user.id, new Uint8Array([1, 2, 3]));
    assert.deepEqual(options.challenge, new Uint8Array([4, 5, 6]));
    assert.deepEqual(
      options.excludeCredentials?.[0]?.id,
      new Uint8Array([7, 8]),
    );
    assert.equal(options.authenticatorSelection?.userVerification, "required");
    assert.equal(options.rp.id, "localhost");
  });

  test("request options decode the challenge", () => {
    const options = requestOptions({
      challenge: "BAUG",
      timeout: 300_000,
      rpId: "localhost",
      allowCredentials: [],
      userVerification: "required",
    });
    assert.deepEqual(options.challenge, new Uint8Array([4, 5, 6]));
    assert.deepEqual(options.allowCredentials, []);
  });
});

describe("credentials", () => {
  const buffer = (...bytes: number[]) => new Uint8Array(bytes).buffer;

  test("a registration encodes its binary members", () => {
    const credential = {
      id: "AQ",
      rawId: buffer(1),
      type: "public-key",
      response: {
        clientDataJSON: buffer(2),
        attestationObject: buffer(3),
      },
    } as unknown as PublicKeyCredential;
    assert.deepEqual(registrationJSON(credential), {
      id: "AQ",
      rawId: "AQ",
      type: "public-key",
      response: { clientDataJSON: "Ag", attestationObject: "Aw" },
    });
  });

  test("an assertion encodes its binary members and a missing user handle", () => {
    const credential = {
      id: "AQ",
      rawId: buffer(1),
      type: "public-key",
      response: {
        clientDataJSON: buffer(2),
        authenticatorData: buffer(3),
        signature: buffer(4),
        userHandle: null,
      },
    } as unknown as PublicKeyCredential;
    assert.deepEqual(authenticationJSON(credential).response, {
      clientDataJSON: "Ag",
      authenticatorData: "Aw",
      signature: "BA",
      userHandle: null,
    });
  });
});
