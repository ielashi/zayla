import { afterEach, expect, test } from "bun:test";
import { readdir, rm } from "node:fs/promises";
import { join } from "node:path";
import { parse } from "yaml";
import { type RunningZayla, reader, signIn, writer } from "./backend.ts";
import {
  newLibrary,
  writeDocument,
  writeNaming,
  writeUser,
} from "./library.ts";
import { PasskeyDevice } from "./passkey.ts";

let zayla: RunningZayla | null = null;
let library = "";

afterEach(async () => {
  await zayla?.stop();
  zayla = null;
  await rm(library, { recursive: true, force: true });
});

const PASSWORD = "correct horse battery";

/** A user's file, as its YAML says it. */
async function userFile(id: string): Promise<Record<string, unknown>> {
  return parse(await Bun.file(join(library, "users", `${id}.yaml`)).text());
}

test("auth-list says when the Library has nobody", async () => {
  library = await newLibrary();

  const listed = await reader.run(library, ["auth-list"]);

  expect(listed.exitCode).toBe(0);
  expect(listed.stdout).toBe(
    "(no users registered — the server prints a Setup code when it starts)\n",
  );
});

test("auth-list lists each user with their passkeys and whether they have a password, while the server runs", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner", password: PASSWORD });
  await writeUser(library, {
    username: "second",
    passkeys: [
      new PasskeyDevice("https://zayla.example.com").stored,
      new PasskeyDevice("https://zayla.example.com").stored,
    ],
  });
  zayla = await writer.start(library);

  const listed = await reader.run(library, ["auth-list"]);

  expect(listed.exitCode).toBe(0);
  const lines = listed.stdout.trimEnd().split("\n").sort();
  expect(lines).toHaveLength(2);
  expect(lines[0]).toMatch(
    /^owner\s+0 passkeys\s+password\s+\(registered \d{4}-\d\d-\d\dT[\d:.]+Z\)$/,
  );
  expect(lines[1]).toMatch(
    /^second\s+2 passkeys\s+no password\s+\(registered \d{4}-\d\d-\d\dT[\d:.]+Z\)$/,
  );
});

test("auth-password gives the one user a new password, leaving passkeys, sessions and Me as they were", async () => {
  library = await newLibrary();
  await writeNaming(library, { people: [{ id: 1, name: "Jordan Okafor" }] });
  const device = new PasskeyDevice("https://zayla.example.com");
  const { id, cookie } = await writeUser(library, {
    username: "owner",
    password: "forgotten password",
    passkeys: [device.stored],
    me: 1,
  });
  const before = await userFile(id);

  const set = await writer.run(library, ["auth-password"], {
    input: "remembered this time\nremembered this time\n",
  });
  expect(set.exitCode).toBe(0);
  expect(set.stdout).toContain("password set for owner");

  const after = await userFile(id);
  expect(after.password_hash).not.toEqual(before.password_hash);
  expect(String(after.password_hash)).toStartWith("$argon2id$");
  expect(after.passkeys).toEqual(before.passkeys);
  expect(after.sessions).toEqual(before.sessions);
  expect(after.me).toEqual(before.me);

  zayla = await reader.start(library);
  expect(await signIn(zayla, "remembered this time")).toStartWith(
    "zayla_session=",
  );
  await expect(signIn(zayla, "forgotten password")).rejects.toThrow("401");
  const signedIn = await fetch(`${zayla.url}/api/auth/me`, {
    headers: { Cookie: cookie },
  });
  expect(await signedIn.json()).toMatchObject({ authenticated: true });
});

test("auth-password names the user when the Library has more than one", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });
  const { id } = await writeUser(library, { username: "second" });

  const unnamed = await writer.run(library, ["auth-password"], {
    input: `${PASSWORD}\n${PASSWORD}\n`,
  });
  expect(unnamed.exitCode).toBe(1);
  expect(unnamed.stderr).toMatch(
    /name the user: (owner, second|second, owner)/,
  );

  const nobody = await writer.run(library, ["auth-password", "third"], {
    input: `${PASSWORD}\n${PASSWORD}\n`,
  });
  expect(nobody.exitCode).toBe(1);
  expect(nobody.stderr).toContain("no user named third");

  const named = await writer.run(library, ["auth-password", "second"], {
    input: `${PASSWORD}\n${PASSWORD}\n`,
  });
  expect(named.exitCode).toBe(0);
  expect(named.stdout).toContain("password set for second");
  expect(String((await userFile(id)).password_hash)).toStartWith("$argon2id$");
});

test("auth-password refuses a short password, or a confirmation that doesn't match, and changes nothing", async () => {
  library = await newLibrary();
  const { id } = await writeUser(library, { username: "owner" });

  const short = await writer.run(library, ["auth-password"], {
    input: "seven77\nseven77\n",
  });
  expect(short.exitCode).toBe(1);
  expect(short.stderr).toContain("a password needs at least 8 characters");

  const mismatch = await writer.run(library, ["auth-password"], {
    input: `${PASSWORD}\nsomething else\n`,
  });
  expect(mismatch.exitCode).toBe(1);
  expect(mismatch.stderr).toContain("the passwords don't match");

  expect((await userFile(id)).password_hash).toBeNull();
});

test("auth-password with nobody to give a password to fails", async () => {
  library = await newLibrary();

  const failed = await writer.run(library, ["auth-password"], {
    input: `${PASSWORD}\n${PASSWORD}\n`,
  });

  expect(failed.exitCode).toBe(1);
  expect(failed.stderr).toContain(
    "no users registered — there is nobody to give a password to",
  );
});

test("auth-reset removes every user, leaving the Documents, and the next start prints a Setup code", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner", password: PASSWORD });
  const lease = await writeDocument(library, {
    filename: "lease.pdf",
    content: "a lease",
    title: "Apartment lease",
  });

  const reset = await writer.run(library, ["auth-reset"], { input: "yes\n" });
  expect(reset.exitCode).toBe(0);
  expect(reset.stdout).toContain("auth reset");

  expect(await readdir(join(library, "users")).catch(() => [])).toEqual([]);
  expect(
    await Bun.file(join(library, "about", lease, "document.yaml")).exists(),
  ).toBe(true);
  expect((await reader.run(library, ["auth-list"])).stdout).toContain(
    "(no users registered",
  );
  zayla = await reader.start(library);
  for (
    let tries = 0;
    tries < 20 && !/Setup code/i.test(zayla.output());
    tries++
  )
    await Bun.sleep(25);
  expect(zayla.output()).toMatch(/[A-Z0-9]{4}-[A-Z0-9]{4}-[A-Z0-9]{4}/);
});

test("auth-reset without a yes removes nobody", async () => {
  library = await newLibrary();
  const { id } = await writeUser(library, { username: "owner" });

  for (const input of ["no\n", "", "YES please\n"]) {
    const aborted = await writer.run(library, ["auth-reset"], { input });
    expect(aborted.exitCode).toBe(0);
    expect(aborted.stdout).toContain("aborted");
  }
  expect(await Bun.file(join(library, "users", `${id}.yaml`)).exists()).toBe(
    true,
  );
});
