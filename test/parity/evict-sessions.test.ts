/**
 * Getting someone out of an account: what ends the other sessions, what adding
 * and removing a passkey takes, and what a Connection can't do about any of it.
 */

import { expect, test } from "bun:test";
import { join } from "node:path";
import type { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { parse, stringify } from "yaml";
import { accessToken, connectedAgent } from "./agent.ts";
import { type RunningZayla, reader, signIn, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, SESSION_COOKIE, writeUser } from "./library.ts";
import {
  PasskeyDevice,
  type RegistrationOptions,
  signInWithPasskey,
} from "./passkey.ts";

const ZAYLA_URL = "https://zayla.example.com";
const PASSWORD = "correct horse battery";
const NEXT = "tr0ub4dor & three";
const WRONG = { error: "the current password is wrong" };
const LAST_WAY_IN = {
  error:
    "this is the only way left to sign in; set a password or add another passkey first",
};

let agent: Client | null = null;
let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [agent, zayla, library]);

const send = (
  method: string,
  path: string,
  cookie: string,
  body?: unknown,
  headers: Record<string, string> = {},
) =>
  fetch(`${zayla?.url}${path}`, {
    method,
    headers: { Cookie: cookie, "Content-Type": "application/json", ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });

const changePassword = (cookie: string, currentPassword?: string) =>
  send("PUT", "/api/auth/password", cookie, {
    password: NEXT,
    currentPassword,
  });

const signOutOthers = (cookie: string) =>
  send("POST", "/api/auth/logout/others", cookie);

const removePasskey = (cookie: string, id: string, currentPassword?: string) =>
  send("POST", `/api/auth/passkeys/${id}/remove`, cookie, { currentPassword });

const startAdding = (cookie: string, currentPassword?: unknown) =>
  send("POST", "/api/auth/register/options", cookie, { currentPassword });

const finishAdding = (cookie: string, answer: unknown) =>
  send("POST", "/api/auth/register/verify", cookie, answer);

/** The `name=value` of the cookie called `name` that a response set, or "". */
const cookieSet = (res: Response, name: string) =>
  res.headers
    .getSetCookie()
    .map((c) => c.split(";")[0] ?? "")
    .find((c) => c.startsWith(`${name}=`) && c !== `${name}=`) ?? "";

const newSession = (res: Response) => cookieSet(res, SESSION_COOKIE);

/** A ceremony begun by `cookie`, and `device`'s answer to it. */
async function adding(
  cookie: string,
  device: PasskeyDevice,
  currentPassword?: string,
) {
  const res = await startAdding(cookie, currentPassword);
  expect(res.status).toBe(200);
  return {
    challenge: cookieSet(res, "zayla_challenge"),
    answer: device.register((await res.json()) as RegistrationOptions),
  };
}

async function signedIn(cookie: string) {
  const res = await send("GET", "/api/auth/me", cookie);
  return ((await res.json()) as { authenticated: boolean }).authenticated;
}

type ListedPasskey = {
  id: string;
  name: string | null;
  createdAt: string;
  lastUsedAt: string | null;
};

async function listed(cookie: string) {
  const res = await send("GET", "/api/auth/passkeys", cookie);
  expect(res.status).toBe(200);
  const { passkeys, hasPassword } = (await res.json()) as {
    passkeys: ListedPasskey[];
    hasPassword: boolean;
  };
  const me = await send("GET", "/api/auth/me", cookie);
  expect(await me.json()).toMatchObject({ user: { hasPassword } });
  return passkeys;
}

const userPath = (id: string) => join(library, "users", `${id}.yaml`);

async function userFile(id: string) {
  return parse(await Bun.file(userPath(id)).text()) as {
    password_hash: string | null;
    passkeys: Record<string, unknown>[];
    sessions: unknown[];
    connections: unknown[];
  };
}

/** `res` left only its own browser signed in, with a new token, and not `ended`. */
async function expectOnlyThisBrowser(
  res: Response,
  id: string,
  ended: string[],
) {
  expect(res.ok).toBe(true);
  const fresh = newSession(res);
  expect(fresh).not.toBe("");
  expect(ended).not.toContain(fresh);
  expect(await signedIn(fresh)).toBe(true);
  for (const cookie of ended) expect(await signedIn(cookie)).toBe(false);
  expect((await userFile(id)).sessions).toHaveLength(1);
}

test("changing the password signs out every other browser and gives this one a new session", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
  });
  zayla = await writer.start(library);
  const other = await signIn(zayla, PASSWORD);

  // A refused change ends nothing.
  expect((await changePassword(cookie, "not it at all")).status).toBe(403);
  expect(await signedIn(other)).toBe(true);

  await expectOnlyThisBrowser(await changePassword(cookie, PASSWORD), id, [
    cookie,
    other,
  ]);
  await zayla.stop();
  zayla = await reader.start(library);
  expect(await signedIn(other)).toBe(false);
});

test("setting a first password signs out every other browser too", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    passkeys: [device.stored],
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  const other = await signInWithPasskey(zayla, device);

  await expectOnlyThisBrowser(await changePassword(cookie), id, [
    cookie,
    other,
  ]);
});

test("of password changes made at once from one session, only one is kept", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  zayla = await writer.start(library);

  const all = await Promise.all([1, 2, 3].map(() => changePassword(cookie)));
  expect(all.map((res) => res.status).sort()).toEqual([200, 401, 401]);
  expect((await userFile(id)).sessions).toHaveLength(1);
});

test("a passkey being added when the password changes is not added", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  const begun = await adding(cookie, new PasskeyDevice(ZAYLA_URL), PASSWORD);

  const fresh = newSession(await changePassword(cookie, PASSWORD));
  for (const session of [cookie, fresh]) {
    const res = await finishAdding(
      `${session}; ${begun.challenge}`,
      begun.answer,
    );
    expect(res.status).toBe(session === fresh ? 400 : 401);
  }
  expect((await userFile(id)).passkeys).toEqual([]);
});

test("auth-password signs that user out everywhere, and nobody else", async () => {
  library = await newLibrary();
  const owner = await writeUser(library, { username: "owner" });
  const second = await writeUser(library, { username: "second" });

  const set = await writer.run(library, ["auth-password", "owner"], {
    input: `${NEXT}\n${NEXT}\n`,
  });
  expect(set.exitCode).toBe(0);
  expect(set.stdout).toContain("signed out");

  zayla = await reader.start(library);
  expect(await signedIn(owner.cookie)).toBe(false);
  expect(await signedIn(second.cookie)).toBe(true);
});

test("adding a passkey takes the current password when there is one", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  const device = new PasskeyDevice(ZAYLA_URL);

  for (const typed of [undefined, "not the password", 12345678]) {
    const refused = await startAdding(cookie, typed);
    expect(refused.status).toBe(403);
    expect(await refused.json()).toEqual(WRONG);
    expect(cookieSet(refused, "zayla_challenge")).toBe("");
  }

  const { challenge, answer } = await adding(cookie, device, PASSWORD);
  const added = await finishAdding(`${cookie}; ${challenge}`, answer);
  expect(added.status).toBe(200);
  expect(await added.json()).toEqual({ passkeys: 1 });
  expect((await userFile(id)).passkeys).toHaveLength(1);
  expect(await signedIn(await signInWithPasskey(zayla, device))).toBe(true);
});

test("a passkey is only added by the session that began adding it", async () => {
  library = await newLibrary();
  const owner = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
  });
  const second = await writeUser(library, { username: "second" });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  const other = await signIn(zayla, PASSWORD);

  // Another browser of the same user's, and another user's.
  for (const begunBy of [other, second.cookie]) {
    const { challenge, answer } = await adding(
      begunBy,
      new PasskeyDevice(ZAYLA_URL),
      PASSWORD,
    );
    const res = await finishAdding(`${owner.cookie}; ${challenge}`, answer);
    expect(res.status).toBe(400);
  }
  expect((await userFile(owner.id)).passkeys).toEqual([]);
});

test("passkeys are listed with when they were added and last used, and nothing secret", async () => {
  library = await newLibrary();
  const used = new PasskeyDevice(ZAYLA_URL);
  const unused = new PasskeyDevice(ZAYLA_URL);
  const { cookie } = await writeUser(library, {
    username: "owner",
    passkeys: [used.stored, unused.stored],
  });
  await writeUser(library, {
    username: "second",
    passkeys: [new PasskeyDevice(ZAYLA_URL).stored],
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  await signInWithPasskey(zayla, used);

  expect(await listed(cookie)).toEqual([
    {
      id: used.id,
      name: null,
      createdAt: expect.any(String),
      lastUsedAt: expect.any(String),
    },
    {
      id: unused.id,
      name: null,
      createdAt: expect.any(String),
      lastUsedAt: null,
    },
  ]);
});

test("removing a passkey takes the current password, stops it signing in and signs out the other browsers", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
    passkeys: [device.stored],
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  const other = await signInWithPasskey(zayla, device);

  for (const typed of [undefined, "not the password"]) {
    const refused = await removePasskey(cookie, device.id, typed);
    expect(refused.status).toBe(403);
    expect(await refused.json()).toEqual(WRONG);
  }
  expect((await removePasskey(cookie, "nobodys", PASSWORD)).status).toBe(404);
  expect(await signedIn(other)).toBe(true);

  const removed = await removePasskey(cookie, device.id, PASSWORD);
  await expectOnlyThisBrowser(removed, id, [cookie, other]);
  expect(await listed(newSession(removed))).toEqual([]);
  await expect(signInWithPasskey(zayla, device)).rejects.toThrow("400");
});

test("a user can't remove another's passkey", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { id } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
    passkeys: [device.stored],
  });
  const second = await writeUser(library, { username: "second" });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });

  expect((await removePasskey(second.cookie, device.id)).status).toBe(404);
  expect((await userFile(id)).passkeys).toHaveLength(1);
});

test("of two passkeys and no password, one can be removed and the last can't, even both at once", async () => {
  library = await newLibrary();
  const devices = [new PasskeyDevice(ZAYLA_URL), new PasskeyDevice(ZAYLA_URL)];
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    passkeys: devices.map((d) => d.stored),
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });

  const both = await Promise.all(
    devices.map((d) => removePasskey(cookie, d.id)),
  );
  // The first to be removed ended the session the other was asked from.
  expect(both.map((res) => res.status).sort()).toEqual([200, 401]);
  const fresh = both.map(newSession).find(Boolean) ?? "";
  const [left] = await listed(fresh);

  const last = await removePasskey(fresh, left?.id ?? "");
  expect(last.status).toBe(409);
  expect(await last.json()).toEqual(LAST_WAY_IN);
  expect((await userFile(id)).passkeys).toHaveLength(1);
  expect(await signedIn(fresh)).toBe(true);
});

test("a passkey that can't be used here is not a way in", async () => {
  library = await newLibrary();
  const devices = [new PasskeyDevice(ZAYLA_URL), new PasskeyDevice(ZAYLA_URL)];
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    passkeys: devices.map((d) => d.stored),
  });
  const [first, second] = devices.map((d) => d.id) as [string, string];

  // Without ZAYLA_URL no passkey signs anyone in, so neither can go.
  zayla = await writer.start(library);
  const refused = await removePasskey(cookie, first);
  expect(refused.status).toBe(409);
  expect(await refused.json()).toEqual(LAST_WAY_IN);
  await zayla.stop();

  // One made for the address Zayla was opened at before is no way in either.
  const file = await userFile(id);
  if (file.passkeys[0]) file.passkeys[0].rp_id = "old.example.com";
  await Bun.write(userPath(id), stringify(file));
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  expect((await removePasskey(cookie, second)).status).toBe(409);
  expect((await removePasskey(cookie, first)).status).toBe(200);
});

test("signing out other browsers ends their sessions and changes nothing else", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
    passkeys: [device.stored],
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  const other = await signIn(zayla, PASSWORD);
  const before = await userFile(id);

  await expectOnlyThisBrowser(await signOutOthers(cookie), id, [cookie, other]);
  const { sessions: _, ...after } = await userFile(id);
  const { sessions: __, ...was } = before;
  expect(after).toEqual(was);
});

test("Connections outlast all of it, and their access token changes no credentials", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
    passkeys: [device.stored],
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });
  agent = await connectedAgent(zayla, PASSWORD);
  const { connections } = await userFile(id);
  expect(connections).toHaveLength(1);

  const bearer = {
    Authorization: `Bearer ${await accessToken(zayla, PASSWORD)}`,
  };
  const before = await userFile(id);
  for (const [method, path, body] of [
    ["PUT", "/api/auth/password", { password: NEXT }],
    ["POST", "/api/auth/register/options", {}],
    ["POST", "/api/auth/register/verify", {}],
    ["GET", "/api/auth/passkeys", undefined],
    ["POST", `/api/auth/passkeys/${device.id}/remove`, {}],
    ["POST", "/api/auth/logout/others", {}],
  ] as const) {
    const withPassword = body && { ...body, currentPassword: PASSWORD };
    const res = await send(method, path, "", withPassword, bearer);
    expect(res.status).toBe(401);
  }
  expect(await userFile(id)).toEqual(before);

  let session = newSession(await signOutOthers(cookie));
  session = newSession(await removePasskey(session, device.id, PASSWORD));
  expect((await changePassword(session, PASSWORD)).status).toBe(200);
  expect((await userFile(id)).connections).toEqual(before.connections);
  expect((await agent.listTools()).tools).not.toEqual([]);
});

test("too many removals at once are held back as other password work is", async () => {
  library = await newLibrary();
  const device = new PasskeyDevice(ZAYLA_URL);
  const { cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
    passkeys: [device.stored],
  });
  zayla = await writer.start(library, { zaylaUrl: ZAYLA_URL });

  for (const ask of [
    () => removePasskey(cookie, device.id, "not the password"),
    () => startAdding(cookie, "not the password"),
  ]) {
    const all = await Promise.all(Array.from({ length: 10 }, ask));
    const statuses = all.map((res) => res.status);
    expect(new Set(statuses)).toEqual(new Set([403, 429]));
    const held = all.find((res) => res.status === 429);
    expect(Number(held?.headers.get("Retry-After"))).toBeGreaterThan(0);
  }
});
