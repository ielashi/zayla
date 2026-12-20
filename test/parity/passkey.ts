/**
 * A passkey device the harness controls: a software authenticator holding one
 * P-256 key, made and used with `node:crypto` alone. It answers registration
 * and sign-in ceremonies the way a browser hands an authenticator's answer to
 * a page, with user presence and user verification, and attests with "none".
 */

import {
  createHash,
  generateKeyPairSync,
  type KeyObject,
  sign,
} from "node:crypto";
import type { RunningZayla } from "./backend.ts";
import { type PasskeySeed, SESSION_COOKIE } from "./library.ts";

const b64url = (bytes: Uint8Array) => Buffer.from(bytes).toString("base64url");
const sha256 = (data: string | Uint8Array) =>
  createHash("sha256").update(data).digest();

/** Authenticator data flags. */
const USER_PRESENT = 0x01;
const USER_VERIFIED = 0x04;
const BACKUP_ELIGIBLE = 0x08;
const BACKED_UP = 0x10;
const ATTESTED_CREDENTIAL = 0x40;

/** The options a server sends to start registering a passkey, as far as a device reads them. */
export type RegistrationOptions = { challenge: string; user?: { id?: string } };

/** The options a server sends to start a sign-in, as far as a device reads them. */
export type SignInOptions = { challenge: string };

export class PasskeyDevice {
  /** The credential id, base64url. */
  readonly id = b64url(crypto.getRandomValues(new Uint8Array(16)));
  readonly #privateKey: KeyObject;
  readonly #cose: Buffer;
  readonly #origin: string;
  readonly #rpId: string;
  readonly #backedUp: boolean;
  readonly #verifiesUser: boolean;
  #counter = 0;
  #userHandle: string | null = null;

  /**
   * A new passkey for the Zayla opened at `origin`. One that is `backedUp`
   * (synced, like an iCloud Keychain passkey) says so in every answer;
   * otherwise it is a single-device key. One that doesn't `verifiesUser`
   * answers with user presence alone, as a security key without a PIN does.
   */
  constructor(
    origin: string,
    options: { backedUp?: boolean; verifiesUser?: boolean } = {},
  ) {
    this.#origin = new URL(origin).origin;
    this.#rpId = new URL(origin).hostname;
    this.#backedUp = options.backedUp ?? false;
    this.#verifiesUser = options.verifiesUser ?? true;
    const { privateKey, publicKey } = generateKeyPairSync("ec", {
      namedCurve: "P-256",
    });
    this.#privateKey = privateKey;
    const jwk = publicKey.export({ format: "jwk" });
    const coord = (v?: string) => Buffer.from(v ?? "", "base64url");
    // COSE_Key {1: 2 (EC2), 3: -7 (ES256), -1: 1 (P-256), -2: x, -3: y}
    this.#cose = Buffer.concat([
      Buffer.from([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]),
      coord(jwk.x),
      Buffer.from([0x22, 0x58, 0x20]),
      coord(jwk.y),
    ]);
  }

  /**
   * The passkey as a user file stores it once `@simplewebauthn` has
   * registered it, for writing the Library directly.
   */
  get stored(): PasskeySeed {
    return {
      id: this.id,
      publicKey: b64url(this.#cose),
      counter: 0,
      transports: ["internal"],
      deviceType: this.#backedUp ? "multiDevice" : "singleDevice",
      backedUp: this.#backedUp,
    };
  }

  #flags(extra = 0) {
    const backup = this.#backedUp ? BACKUP_ELIGIBLE | BACKED_UP : 0;
    const verified = this.#verifiesUser ? USER_VERIFIED : 0;
    return USER_PRESENT | verified | backup | extra;
  }

  #clientData(type: "webauthn.create" | "webauthn.get", challenge: string) {
    return Buffer.from(
      JSON.stringify({
        type,
        challenge,
        origin: this.#origin,
        crossOrigin: false,
      }),
    );
  }

  /** The answer to registration `options`, as a browser posts it. */
  register(options: RegistrationOptions) {
    this.#userHandle = options.user?.id ?? null;
    const credentialId = Buffer.from(this.id, "base64url");
    const authData = Buffer.concat([
      sha256(this.#rpId),
      Buffer.from([this.#flags(ATTESTED_CREDENTIAL)]),
      uint32(this.#counter),
      Buffer.alloc(16), // AAGUID: none
      Buffer.from([credentialId.length >> 8, credentialId.length & 0xff]),
      credentialId,
      this.#cose,
    ]);
    // CBOR {"fmt": "none", "attStmt": {}, "authData": authData}
    const attestationObject = Buffer.concat([
      Buffer.from([0xa3]),
      cborText("fmt"),
      cborText("none"),
      cborText("attStmt"),
      Buffer.from([0xa0]),
      cborText("authData"),
      cborBytes(authData),
    ]);
    return {
      id: this.id,
      rawId: this.id,
      type: "public-key",
      authenticatorAttachment: "platform",
      clientExtensionResults: {},
      response: {
        clientDataJSON: b64url(
          this.#clientData("webauthn.create", options.challenge),
        ),
        attestationObject: b64url(attestationObject),
        transports: ["internal"],
      },
    };
  }

  /** The signed answer to sign-in `options`, as a browser posts it. */
  assert(options: SignInOptions) {
    this.#counter += 1;
    const clientDataJSON = this.#clientData("webauthn.get", options.challenge);
    const authenticatorData = Buffer.concat([
      sha256(this.#rpId),
      Buffer.from([this.#flags()]),
      uint32(this.#counter),
    ]);
    const signature = sign(
      "sha256",
      Buffer.concat([authenticatorData, sha256(clientDataJSON)]),
      this.#privateKey,
    );
    return {
      id: this.id,
      rawId: this.id,
      type: "public-key",
      authenticatorAttachment: "platform",
      clientExtensionResults: {},
      response: {
        clientDataJSON: b64url(clientDataJSON),
        authenticatorData: b64url(authenticatorData),
        signature: b64url(signature),
        ...(this.#userHandle ? { userHandle: this.#userHandle } : {}),
      },
    };
  }
}

function uint32(n: number) {
  const b = Buffer.alloc(4);
  b.writeUInt32BE(n);
  return b;
}

/** A CBOR text string of fewer than 24 bytes. */
function cborText(s: string) {
  return Buffer.concat([Buffer.from([0x60 | s.length]), Buffer.from(s)]);
}

/** A CBOR byte string of fewer than 65536 bytes. */
function cborBytes(bytes: Buffer) {
  const head =
    bytes.length < 256
      ? Buffer.from([0x58, bytes.length])
      : Buffer.from([0x59, bytes.length >> 8, bytes.length & 0xff]);
  return Buffer.concat([head, bytes]);
}

/**
 * Sign in to `zayla` with `device`, over HTTP as a browser would. Returns the
 * `Cookie` header that carries the session; throws, naming the status, when
 * the server refuses.
 */
export async function signInWithPasskey(
  zayla: RunningZayla,
  device: PasskeyDevice,
): Promise<string> {
  const options = await fetch(`${zayla.url}/api/auth/login/options`, {
    method: "POST",
  });
  if (!options.ok)
    throw new Error(
      `starting a passkey sign-in was refused: ${options.status}`,
    );
  const challengeCookie = options.headers.getSetCookie()[0]?.split(";")[0];
  const verified = await fetch(`${zayla.url}/api/auth/login/verify`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      ...(challengeCookie ? { Cookie: challengeCookie } : {}),
    },
    body: JSON.stringify(
      device.assert((await options.json()) as SignInOptions),
    ),
  });
  const session = verified.headers
    .getSetCookie()
    .map((c) => c.split(";")[0] ?? "")
    .find(
      (c) => c.startsWith(`${SESSION_COOKIE}=`) && c !== `${SESSION_COOKIE}=`,
    );
  if (!verified.ok || !session)
    throw new Error(`the passkey sign-in was refused: ${verified.status}`);
  return session;
}
