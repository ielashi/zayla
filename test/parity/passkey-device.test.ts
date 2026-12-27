import { expect, test } from "bun:test";
import { type RunningZayla, reader } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, writeUser } from "./library.ts";
import {
  PasskeyDevice,
  type RegistrationOptions,
  signInWithPasskey,
} from "./passkey.ts";

/** The address the server is told it is opened at; passkeys are bound to it. */
const ZAYLA_URL = "https://zayla.example.com";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

/** Who the server says the `cookie` signs in, if anyone. */
async function whoIs(zayla: RunningZayla, cookie: string) {
  const res = await fetch(`${zayla.url}/api/auth/me`, {
    headers: { Cookie: cookie },
  });
  return (await res.json()) as {
    authenticated: boolean;
    user: { username: string } | null;
  };
}

test("a passkey written to the user file, in the format @simplewebauthn stores, signs its user in", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  await writeUser(library, { username: "owner", passkeys: [device.stored] });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  const cookie = await signInWithPasskey(zayla, device);

  expect(await whoIs(zayla, cookie)).toMatchObject({
    authenticated: true,
    user: { username: "owner" },
  });
});

test("a synced passkey, stored as backed up, signs its user in", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL, { backedUp: true });
  await writeUser(library, { username: "owner", passkeys: [device.stored] });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  expect(
    await whoIs(zayla, await signInWithPasskey(zayla, device)),
  ).toMatchObject({ authenticated: true, user: { username: "owner" } });
});

test("a passkey registered by someone signed in then signs them in", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    password: "correct horse",
  });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });
  const device = new PasskeyDevice(ZAYLA_URL);

  const options = await fetch(`${zayla.url}/api/auth/register/options`, {
    method: "POST",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify({ currentPassword: "correct horse" }),
  });
  expect(options.status).toBe(200);
  const challengeCookie = options.headers.getSetCookie()[0]?.split(";")[0];
  const registered = await fetch(`${zayla.url}/api/auth/register/verify`, {
    method: "POST",
    headers: {
      Cookie: `${cookie}; ${challengeCookie}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify(
      device.register((await options.json()) as RegistrationOptions),
    ),
  });
  expect(registered.status).toBe(200);
  expect(await registered.json()).toEqual({ passkeys: 1 });

  expect(
    await whoIs(zayla, await signInWithPasskey(zayla, device)),
  ).toMatchObject({ authenticated: true, user: { username: "owner" } });
});

test("an assertion from a passkey the Library doesn't know is refused", async () => {
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    passkeys: [new PasskeyDevice(ZAYLA_URL).stored],
  });
  zayla = await reader.start(library, { zaylaUrl: ZAYLA_URL });

  await expect(
    signInWithPasskey(zayla, new PasskeyDevice(ZAYLA_URL)),
  ).rejects.toThrow("400");
});
