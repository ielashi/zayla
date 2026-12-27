import { expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import { parse, stringify } from "yaml";
import { type RunningZayla, reader, signIn, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, SESSION_COOKIE, writeUser } from "./library.ts";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

const PASSWORD = "correct horse battery";

const passwordLogin = (
  zayla: RunningZayla,
  password: unknown,
  headers: Record<string, string> = {},
) =>
  fetch(`${zayla.url}/api/auth/password/login`, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...headers },
    body: JSON.stringify({ password }),
  });

/** The session cookie a response set, with its attributes, or "". */
const setSessionCookie = (res: Response): string =>
  res.headers.getSetCookie().find((c) => c.startsWith(`${SESSION_COOKIE}=`)) ??
  "";

const choosePassword = (
  zayla: RunningZayla,
  cookie: string,
  body: { password?: unknown; currentPassword?: unknown },
) =>
  fetch(`${zayla.url}/api/auth/password`, {
    method: "PUT",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

/** What `/api/auth/me` says about `cookie`. */
async function me(zayla: RunningZayla, cookie: string) {
  const res = await fetch(`${zayla.url}/api/auth/me`, {
    headers: { Cookie: cookie },
  });
  return (await res.json()) as {
    authenticated: boolean;
    user: {
      id: string;
      username: string;
      displayName: string | null;
      hasPassword: boolean;
    } | null;
    needsSetup: boolean;
    passkeysOffered: boolean;
  };
}

/** The user file `writeUser` wrote for `id`, as its YAML says. */
async function userFile(id: string): Promise<Record<string, unknown>> {
  return parse(await Bun.file(join(library, "users", `${id}.yaml`)).text());
}

test("the right password signs the owner in, with no username asked, and the session outlives a restart", async () => {
  library = await newLibrary();
  const { id } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
  });
  const before = await writer.start(library);

  const res = await passwordLogin(before, PASSWORD);
  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({
    authenticated: true,
    user: { id, username: "owner" },
  });
  const cookie = setSessionCookie(res).split(";")[0] ?? "";
  expect(cookie).toStartWith(`${SESSION_COOKIE}=`);
  await before.stop();

  zayla = await reader.start(library);
  expect(await me(zayla, cookie)).toEqual({
    authenticated: true,
    user: { id, username: "owner", displayName: null, hasPassword: true },
    needsSetup: false,
    passkeysOffered: false,
  });
  expect(
    (await fetch(`${zayla.url}/api/documents`, { headers: { Cookie: cookie } }))
      .status,
  ).toBe(200);
});

test("without a session, /api/auth/me says nobody is signed in", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner", password: PASSWORD });
  zayla = await reader.start(library);

  for (const cookie of ["", `${SESSION_COOKIE}=not-a-session-it-made`])
    expect(await me(zayla, cookie)).toMatchObject({
      authenticated: false,
      user: null,
      needsSetup: false,
    });
});

test("a wrong password is refused, saying no more than when nobody has a password", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });
  zayla = await reader.start(library);
  const noPassword = await passwordLogin(zayla, PASSWORD);
  await zayla.stop();

  await rm(library, { recursive: true, force: true });
  library = await newLibrary();
  await writeUser(library, { username: "owner", password: PASSWORD });
  zayla = await reader.start(library);
  const wrong = await passwordLogin(zayla, "correct horse batteries");

  for (const res of [noPassword, wrong]) {
    expect(res.status).toBe(401);
    expect(setSessionCookie(res)).toBe("");
  }
  expect(await wrong.json()).toEqual({ error: "Wrong password" });
  expect(await noPassword.json()).toEqual({ error: "Wrong password" });
  expect((await passwordLogin(zayla, 12345678)).status).toBe(401);
});

test("the session cookie is HttpOnly for 30 days, and Secure only when the browser came over HTTPS", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner", password: PASSWORD });
  zayla = await reader.start(library);
  const setCookie = async (headers: Record<string, string>) =>
    setSessionCookie(
      await passwordLogin(zayla as RunningZayla, PASSWORD, headers),
    );

  // A LAN address over plain HTTP: a Secure cookie would never come back.
  const plain = await setCookie({ Origin: "http://192.168.1.20:3000" });
  const attributes = plain.split(";").map((a) => a.trim());
  expect(attributes).toContain("HttpOnly");
  expect(attributes).toContain("Path=/");
  expect(attributes).toContain("SameSite=Lax");
  expect(attributes).toContain("Max-Age=2592000");
  expect(attributes).not.toContain("Secure");

  // Behind a TLS-terminating proxy, the browser's own scheme is what counts.
  expect(await setCookie({ Origin: "https://zayla.example.com" })).toContain(
    "Secure",
  );
  expect(await setCookie({ "X-Forwarded-Proto": "https" })).toContain("Secure");
});

test("signing out ends the session, for this server and the next", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  const before = await writer.start(library);

  const out = await fetch(`${before.url}/api/auth/logout`, {
    method: "POST",
    headers: { Cookie: cookie },
  });
  expect(out.status).toBe(200);
  expect(await out.json()).toEqual({ authenticated: false });
  const cleared = setSessionCookie(out);
  expect(cleared).toStartWith(`${SESSION_COOKIE}=;`);
  expect(cleared).toContain("Max-Age=0");
  expect((await me(before, cookie)).authenticated).toBe(false);
  await before.stop();

  expect((await userFile(id)).sessions).toEqual([]);
  zayla = await reader.start(library);
  expect((await me(zayla, cookie)).authenticated).toBe(false);
  // Signing out with no session is no error.
  expect(
    (await fetch(`${zayla.url}/api/auth/logout`, { method: "POST" })).status,
  ).toBe(200);
});

test("a session past its expiry in the user file signs nobody in", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  const file = await userFile(id);
  const [session] = file.sessions as { expires_at: string }[];
  if (session) session.expires_at = new Date(Date.now() - 1000).toISOString();
  await Bun.write(join(library, "users", `${id}.yaml`), stringify(file));
  zayla = await reader.start(library);

  expect((await me(zayla, cookie)).authenticated).toBe(false);
  expect(
    (await fetch(`${zayla.url}/api/documents`, { headers: { Cookie: cookie } }))
      .status,
  ).toBe(401);
});

test("a passkey-only user can add a password, and then sign in with it", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  const before = await writer.start(library);
  expect((await me(before, cookie)).user?.hasPassword).toBe(false);
  // With no password set, none signs anyone in.
  expect((await passwordLogin(before, PASSWORD)).status).toBe(401);

  const res = await choosePassword(before, cookie, { password: PASSWORD });
  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({ hasPassword: true });
  const fresh = setSessionCookie(res).split(";")[0] ?? "";
  expect((await me(before, fresh)).user?.hasPassword).toBe(true);
  await before.stop();

  const stored = await userFile(id);
  expect(String(stored.password_hash)).toStartWith("$argon2id$");
  expect(JSON.stringify(stored)).not.toContain(PASSWORD);
  zayla = await reader.start(library);
  expect((await passwordLogin(zayla, PASSWORD)).status).toBe(200);
});

test("changing a password takes the current one, and only then replaces it", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner", password: PASSWORD });
  const before = await writer.start(library);
  const cookie = await signIn(before, PASSWORD);
  const next = "tr0ub4dor & three";

  for (const currentPassword of [undefined, "not the password"]) {
    const refused = await choosePassword(before, cookie, {
      password: next,
      currentPassword,
    });
    expect(refused.status).toBe(403);
    expect(await refused.json()).toEqual({
      error: "the current password is wrong",
    });
  }
  expect((await passwordLogin(before, next)).status).toBe(401);

  const changed = await choosePassword(before, cookie, {
    password: next,
    currentPassword: PASSWORD,
  });
  expect(changed.status).toBe(200);
  await before.stop();

  zayla = await reader.start(library);
  expect((await passwordLogin(zayla, next)).status).toBe(200);
  expect((await passwordLogin(zayla, PASSWORD)).status).toBe(401);
  // The browser it was changed from carries on, with a new session.
  const fresh = setSessionCookie(changed).split(";")[0] ?? "";
  expect((await me(zayla, fresh)).authenticated).toBe(true);
  expect((await me(zayla, cookie)).authenticated).toBe(false);
});

test("a password under 8 characters is refused, saying why, and nothing else is", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await writer.start(library);

  // Four keys are four characters, though they take eight UTF-16 units.
  for (const password of ["seven77", "", undefined, 12345678, "🔑🔑🔑🔑"]) {
    const res = await choosePassword(zayla, cookie, { password });
    expect(res.status).toBe(400);
    expect(await res.json()).toEqual({
      error: "a password needs at least 8 characters",
    });
  }
  expect((await me(zayla, cookie)).user?.hasPassword).toBe(false);

  // No rules beyond the length: eight of anything will do.
  expect(
    (await choosePassword(zayla, cookie, { password: "🔑🔑🔑🔑🔑🔑🔑🔑" }))
      .status,
  ).toBe(200);
});

test("choosing a password requires a session", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner", password: PASSWORD });
  zayla = await writer.start(library);

  const res = await choosePassword(zayla, "", { password: "mine now!" });
  expect(res.status).toBe(401);
  expect((await passwordLogin(zayla, "mine now!")).status).toBe(401);
});
