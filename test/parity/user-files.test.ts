/**
 * The credentials in a user file: who may read the file, and that the
 * sessions in it are no use to whoever does, including ones that versions up
 * to 0.5 wrote with their tokens in clear.
 */

import { expect, test } from "bun:test";
import { chmod, mkdir, readdir, stat, symlink } from "node:fs/promises";
import { join } from "node:path";
import { readYaml } from "./archive.ts";
import { type RunningZayla, reader, signIn, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import {
  newLibrary,
  SESSION_COOKIE,
  writeNaming,
  writeUser,
} from "./library.ts";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

type UserFile = {
  sessions: { token_sha256: string; created_at: string; expires_at: string }[];
};

const userFile = (id: string) => `users/${id}.yaml`;

const mode = async (path: string) =>
  ((await stat(join(library, path))).mode & 0o777).toString(8);

/** Whether `cookie` signs a browser in to the running server. */
async function isSignedIn(cookie: string): Promise<boolean> {
  const res = await fetch(`${zayla?.url}/api/auth/me`, {
    headers: { Cookie: cookie },
  });
  return ((await res.json()) as { authenticated: boolean }).authenticated;
}

test("a session kept in clear still signs in after the upgrade, and its file no longer holds a usable token", async () => {
  library = await newLibrary();
  const { id, cookie, token } = await writeUser(library, {
    username: "owner",
    password: "correct horse",
    readingLanguages: ["DE", "EN"],
    provider: { baseUrl: "http://mock.test/v1", model: "m", apiKey: "sk-1" },
    sessionInClear: true,
  });
  const before = await readYaml<UserFile>(library, userFile(id));
  const { created_at = "", expires_at = "" } = before?.sessions[0] ?? {};

  zayla = await writer.start(library);

  expect(await isSignedIn(cookie)).toBe(true);
  expect(await Bun.file(join(library, userFile(id))).text()).not.toContain(
    token,
  );
  const cli = await reader.run(library, ["auth-list"]);
  expect(cli.stdout).toContain("owner");
  const after = await readYaml<UserFile>(library, userFile(id));
  const [session] = after?.sessions ?? [];
  expect(session).toEqual({
    token_sha256: new Bun.CryptoHasher("sha256").update(token).digest("hex"),
    created_at,
    expires_at,
  });
  expect(await isSignedIn(`${SESSION_COOKIE}=${session?.token_sha256}`)).toBe(
    false,
  );
  // Everything else is as it was.
  expect(after).toMatchObject({ ...before, sessions: [{}] });
});

test("signing in keeps only the hash of the new session, and signing out ends it", async () => {
  library = await newLibrary();
  const { id } = await writeUser(library, {
    username: "owner",
    password: "correct horse",
  });
  zayla = await writer.start(library);

  const cookie = await signIn(zayla, "correct horse");

  const token = cookie.split("=")[1] ?? "";
  expect(token.length).toBeGreaterThan(40);
  expect(await Bun.file(join(library, userFile(id))).text()).not.toContain(
    token,
  );
  const file = await readYaml<UserFile>(library, userFile(id));
  expect(file?.sessions).toHaveLength(2);
  for (const s of file?.sessions ?? [])
    expect(await isSignedIn(`${SESSION_COOKIE}=${s.token_sha256}`)).toBe(false);

  expect(await isSignedIn(cookie)).toBe(true);
  await fetch(`${zayla.url}/api/auth/logout`, {
    method: "POST",
    headers: { Cookie: cookie },
  });
  expect(await isSignedIn(cookie)).toBe(false);
});

test("the server closes user files to other accounts, keeps them closed, and leaves other files as they were", async () => {
  library = await newLibrary();
  const { id } = await writeUser(library, {
    username: "owner",
    password: "correct horse",
  });
  await writeNaming(library, { people: [{ id: 1, name: "Jane Doe" }] });
  await chmod(join(library, "users"), 0o755);
  await chmod(join(library, userFile(id)), 0o644);
  await chmod(join(library, "naming.yaml"), 0o644);

  zayla = await writer.start(library);

  expect(await mode("users")).toBe("700");
  expect(await mode(userFile(id))).toBe("600");
  expect(await mode("naming.yaml")).toBe("644");
  await signIn(zayla, "correct horse");
  expect(await mode(userFile(id))).toBe("600");
});

test("Setup writes the owner's file closed to other accounts", async () => {
  library = await newLibrary();
  zayla = await writer.start(library);
  const code = zayla.output().match(/[A-Z0-9]{4}(-[A-Z0-9]{4}){2}/)?.[0];

  const setUp = await fetch(`${zayla.url}/api/setup`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      code,
      password: "correct horse",
      languages: ["EN"],
    }),
  });

  expect(setUp.status).toBe(200);
  expect(await mode("users")).toBe("700");
  const [file] = await readdir(join(library, "users"));
  expect(await mode(`users/${file}`)).toBe("600");
});

test("a command that only reads leaves an older user file as it is", async () => {
  library = await newLibrary();
  await mkdir(join(library, "users"));
  const { id } = await writeUser(library, {
    username: "owner",
    sessionInClear: true,
  });
  await chmod(join(library, "users"), 0o755);
  await chmod(join(library, userFile(id)), 0o644);
  const before = await Bun.file(join(library, userFile(id))).text();

  const listed = await reader.run(library, ["auth-list"]);

  expect(listed.exitCode).toBe(0);
  expect(listed.stderr).toBe("");
  expect(await mode("users")).toBe("755");
  expect(await mode(userFile(id))).toBe("644");
  expect(await Bun.file(join(library, userFile(id))).text()).toBe(before);
});

test("user files that can't be protected are warned about once, and their sessions still sign in", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    sessionInClear: true,
  });
  await writeUser(library, { username: "second", sessionInClear: true });
  const users = join(library, "users");
  // Links aren't followed, so these two can't be closed.
  for (const name of ["a.yaml.bak", "b.yaml.bak"])
    await symlink(join(library, "naming.yaml"), join(users, name));
  // Nor, in a folder that can't be written to, can the files be replaced.
  await chmod(users, 0o500);
  try {
    const done = await writer.run(library, ["auth-password", "nobody"]);
    expect(done.stderr.match(/not fully protected/g)).toHaveLength(1);
    zayla = await writer.start(library);
    expect(await isSignedIn(cookie)).toBe(true);
  } finally {
    await chmod(users, 0o700);
  }
});
