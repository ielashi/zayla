import { expect, test } from "bun:test";
import { join } from "node:path";
import { parse } from "yaml";
import { type RunningZayla, reader, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, SESSION_COOKIE, writeUser } from "./library.ts";
import {
  PasskeyDevice,
  type RegistrationOptions,
  type SignInOptions,
  signInWithPasskey,
} from "./passkey.ts";

/** The address the server is told it is opened at; passkeys are bound to it. */
const ZAYLA_URL = "https://zayla.example.com";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

/** What `/api/auth/me` says about `cookie`. */
async function me(zayla: RunningZayla, cookie: string) {
  const res = await fetch(`${zayla.url}/api/auth/me`, {
    headers: { Cookie: cookie },
  });
  return (await res.json()) as {
    authenticated: boolean;
    user: { username: string } | null;
    passkeysOffered: boolean;
  };
}

/** The passkeys in a user's file, as its YAML says them. */
async function passkeysInFile(id: string) {
  const file = parse(
    await Bun.file(join(library, "users", `${id}.yaml`)).text(),
  ) as { passkeys: Record<string, unknown>[] };
  return file.passkeys;
}

/** The `name=value` of the cookie a response set first. */
const firstCookie = (res: Response) =>
  res.headers.getSetCookie()[0]?.split(";")[0] ?? "";

/** Register `device` for whoever `cookie` signs in, as Settings does. */
async function register(
  zayla: RunningZayla,
  cookie: string,
  device: PasskeyDevice,
) {
  const options = await fetch(`${zayla.url}/api/auth/register/options`, {
    method: "POST",
    headers: { Cookie: cookie },
  });
  expect(options.status).toBe(200);
  return fetch(`${zayla.url}/api/auth/register/verify`, {
    method: "POST",
    headers: {
      Cookie: `${cookie}; ${firstCookie(options)}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify(
      device.register((await options.json()) as RegistrationOptions),
    ),
  });
}

/** Start a passkey sign-in: its options, and the cookie that carries its challenge. */
async function signInOptions(zayla: RunningZayla) {
  const res = await fetch(`${zayla.url}/api/auth/login/options`, {
    method: "POST",
  });
  expect(res.status).toBe(200);
  return {
    options: (await res.json()) as SignInOptions,
    challengeCookie: firstCookie(res),
  };
}

const verifySignIn = (zayla: RunningZayla, cookie: string, answer: unknown) =>
  fetch(`${zayla.url}/api/auth/login/verify`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      ...(cookie ? { Cookie: cookie } : {}),
    },
    body: JSON.stringify(answer),
  });

test("a passkey is added by someone signed in, never by a stranger", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  for (const path of ["register/options", "register/verify"]) {
    const refused = await fetch(`${zayla.url}/api/auth/${path}`, {
      method: "POST",
      body: "{}",
    });
    expect(refused.status).toBe(401);
  }
  const allowed = await fetch(`${zayla.url}/api/auth/register/options`, {
    method: "POST",
    headers: { Cookie: cookie },
  });
  expect(allowed.status).toBe(200);
});

test("without ZAYLA_URL, passkeys are not offered and their ceremonies refuse", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await reader.start(library);

  expect(await me(zayla, cookie)).toMatchObject({
    authenticated: true,
    passkeysOffered: false,
  });
  for (const path of ["register/options", "login/options"]) {
    const res = await fetch(`${zayla.url}/api/auth/${path}`, {
      method: "POST",
      headers: { Cookie: cookie },
    });
    expect(res.status).toBe(409);
    expect(await res.json()).toEqual({
      error: "passkeys need ZAYLA_URL, the address Zayla is opened at",
    });
  }
});

test("with ZAYLA_URL, passkeys are offered", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  expect((await me(zayla, cookie)).passkeysOffered).toBe(true);
});

test("an address Zayla can't be served at keeps the server from starting, naming ZAYLA_URL", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });

  for (const zaylaUrl of [
    "zayla.example.com",
    "https://zayla.example.com/zayla",
    "https://me:secret@zayla.example.com",
  ])
    await expect(reader.start(library, { zaylaUrl })).rejects.toThrow(
      "ZAYLA_URL",
    );
});

test("ZAYLA_URL with a port and a trailing slash binds passkeys to its host and origin", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice("https://zayla.example.com:8443");
  await writeUser(library, { username: "owner", passkeys: [device.stored] });
  zayla = await reader.start(library, {
    zaylaUrl: "https://zayla.example.com:8443/",
  });

  expect(await me(zayla, await signInWithPasskey(zayla, device))).toMatchObject(
    { authenticated: true, user: { username: "owner" } },
  );
});

test("registering asks for a discoverable passkey for this address, excluding the ones the user has", async () => {
  library = await newLibrary();
  const existing = new PasskeyDevice(ZAYLA_URL);
  const { cookie } = await writeUser(library, {
    username: "owner",
    passkeys: [existing.stored],
  });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  const res = await fetch(`${zayla.url}/api/auth/register/options`, {
    method: "POST",
    headers: { Cookie: cookie },
  });
  const options = (await res.json()) as {
    challenge: string;
    rp: { id: string; name: string };
    user: { id: string; name: string };
    excludeCredentials: { id: string }[];
    authenticatorSelection: { residentKey: string };
  };
  expect(options.rp).toEqual({ id: "zayla.example.com", name: "Zayla" });
  expect(options.user.name).toBe("owner");
  expect(options.challenge).toEqual(expect.any(String));
  expect(options.excludeCredentials.map((c) => c.id)).toEqual([existing.id]);
  expect(options.authenticatorSelection.residentKey).toBe("required");
  expect(firstCookie(res)).toStartWith("zayla_challenge=");
});

test("a registered passkey is written to the user file as @simplewebauthn stores it, with the host it is for, and signs in on another backend", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  const before = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  const single = new PasskeyDevice(ZAYLA_URL);
  const synced = new PasskeyDevice(ZAYLA_URL, { backedUp: true });

  const first = await register(before, cookie, single);
  expect(first.status).toBe(200);
  expect(await first.json()).toEqual({ passkeys: 1 });
  const second = await register(before, cookie, synced);
  expect(await second.json()).toEqual({ passkeys: 2 });
  await before.stop();

  const stored = await passkeysInFile(id);
  expect(stored).toEqual([
    {
      id: single.id,
      public_key: single.stored.publicKey,
      counter: 0,
      transports: ["internal"],
      device_type: "singleDevice",
      backed_up: false,
      rp_id: "zayla.example.com",
      created_at: expect.any(String),
      last_used_at: null,
    },
    {
      id: synced.id,
      public_key: synced.stored.publicKey,
      counter: 0,
      transports: ["internal"],
      device_type: "multiDevice",
      backed_up: true,
      rp_id: "zayla.example.com",
      created_at: expect.any(String),
      last_used_at: null,
    },
  ]);

  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });
  for (const device of [single, synced])
    expect(
      await me(zayla, await signInWithPasskey(zayla, device)),
    ).toMatchObject({ authenticated: true, user: { username: "owner" } });
});

test("a passkey sign-in answers who signed in, sets the session and clears the challenge", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { id } = await writeUser(library, {
    username: "owner",
    passkeys: [device.stored],
  });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  const { options, challengeCookie } = await signInOptions(zayla);
  expect(challengeCookie).toStartWith("zayla_challenge=");
  const verified = await verifySignIn(
    zayla,
    challengeCookie,
    device.assert(options),
  );
  expect(verified.status).toBe(200);
  expect(await verified.json()).toEqual({
    authenticated: true,
    user: { id, username: "owner" },
  });
  const cookies = verified.headers.getSetCookie();
  expect(
    cookies.some(
      (c) =>
        c.startsWith(`${SESSION_COOKIE}=`) &&
        !c.startsWith(`${SESSION_COOKIE}=;`),
    ),
  ).toBe(true);
  expect(
    cookies.some(
      (c) => c.startsWith("zayla_challenge=;") && c.includes("Max-Age=0"),
    ),
  ).toBe(true);
});

test("a passkey-only user signs in with their passkey, and no password signs anyone in", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  await writeUser(library, { username: "owner", passkeys: [device.stored] });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  expect(await me(zayla, await signInWithPasskey(zayla, device))).toMatchObject(
    { authenticated: true, user: { hasPassword: false } },
  );
  const password = await fetch(`${zayla.url}/api/auth/password/login`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ password: "correct horse battery" }),
  });
  expect(password.status).toBe(401);
});

test("signing in records the passkey's counter and last use, which the next backend checks", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { id } = await writeUser(library, {
    username: "owner",
    passkeys: [device.stored],
  });
  const before = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  await signInWithPasskey(before, device);
  await before.stop();

  const [stored] = await passkeysInFile(id);
  expect(stored?.counter).toBe(1);
  expect(Date.parse(String(stored?.last_used_at))).not.toBeNaN();

  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });
  expect(await me(zayla, await signInWithPasskey(zayla, device))).toMatchObject(
    { authenticated: true },
  );
});

test("an assertion whose counter is behind the stored one, as a cloned key's would be, is refused", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  await writeUser(library, {
    username: "owner",
    passkeys: [{ ...device.stored, counter: 5 }],
  });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  await expect(signInWithPasskey(zayla, device)).rejects.toThrow("400");
});

// User verification became required, not preferred, with the Rust backend
// (#39, user story 40): the sign-in asks for it, and an answer without it is
// refused, as it always was.
test("a passkey sign-in requires user verification, and a passkey that doesn't verify its user is refused", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL, { verifiesUser: false });
  await writeUser(library, { username: "owner", passkeys: [device.stored] });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  const { options } = await signInOptions(zayla);
  expect(
    (options as SignInOptions & { userVerification?: string }).userVerification,
  ).toBe("required");
  await expect(signInWithPasskey(zayla, device)).rejects.toThrow("400");
});

test("a sign-in challenge is used once, and an answer without one is refused", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  await writeUser(library, { username: "owner", passkeys: [device.stored] });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  const { options, challengeCookie } = await signInOptions(zayla);
  const without = await verifySignIn(zayla, "", device.assert(options));
  expect(without.status).toBe(400);
  expect(await without.json()).toEqual({ error: "challenge expired" });

  expect(
    (await verifySignIn(zayla, challengeCookie, device.assert(options))).status,
  ).toBe(200);
  const replayed = await verifySignIn(
    zayla,
    challengeCookie,
    device.assert(options),
  );
  expect(replayed.status).toBe(400);
});
