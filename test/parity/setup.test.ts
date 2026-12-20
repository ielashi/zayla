import { afterEach, expect, test } from "bun:test";
import { readdir, rm } from "node:fs/promises";
import { join } from "node:path";
import { parse } from "yaml";
import {
  type RunningZayla,
  reader,
  type ServerOptions,
  signIn,
  writer,
} from "./backend.ts";
import { newLibrary, SESSION_COOKIE, writeUser } from "./library.ts";
import { PasskeyDevice } from "./passkey.ts";
import { type FakeProvider, startFakeProvider } from "./provider.ts";

let zayla: RunningZayla | null = null;
let provider: FakeProvider | null = null;
let library = "";

afterEach(async () => {
  await zayla?.stop();
  zayla = null;
  await provider?.stop();
  provider = null;
  await rm(library, { recursive: true, force: true });
});

/** How a Setup code is written: groups of four letters and digits. */
const SETUP_CODE = /\b([A-Z0-9]{4}(?:-[A-Z0-9]{4})+)\b/;

/**
 * The Setup code `zayla` printed when it started, or null once it has said
 * where it listens and settled without printing one.
 */
async function setupCode(zayla: RunningZayla): Promise<string | null> {
  for (let tries = 0; tries < 20; tries++) {
    const code = zayla.output().match(SETUP_CODE)?.[1];
    if (code) return code;
    await Bun.sleep(25);
  }
  return null;
}

/** Start a server over a new, empty Library, as a fresh install does. */
async function boot(
  backend = writer,
  options: ServerOptions = {},
): Promise<{ zayla: RunningZayla; code: string }> {
  library = await newLibrary();
  zayla = await backend.start(library, options);
  const code = await setupCode(zayla);
  if (!code) throw new Error(`no Setup code printed:\n${zayla.output()}`);
  return { zayla, code };
}

const setUp = (zayla: RunningZayla, body: unknown, path = "/api/setup") =>
  fetch(`${zayla.url}${path}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

/** The session cookie a response set, as `name=value`, or "". */
const sessionFrom = (res: Response): string =>
  res.headers
    .getSetCookie()
    .map((c) => c.split(";")[0] ?? "")
    .find(
      (c) => c.startsWith(`${SESSION_COOKIE}=`) && c !== `${SESSION_COOKIE}=`,
    ) ?? "";

/** What `/api/auth/me` says about `cookie`, or about no session at all. */
async function me(zayla: RunningZayla, cookie?: string) {
  const res = await fetch(`${zayla.url}/api/auth/me`, {
    headers: cookie ? { Cookie: cookie } : {},
  });
  return (await res.json()) as {
    authenticated: boolean;
    user: { username: string; hasPassword: boolean } | null;
    needsSetup: boolean;
  };
}

const CHOICES = { password: "correct horse battery", languages: ["DE", "EN"] };

test("a fresh install prints a Setup code, and its page asks for it", async () => {
  const { zayla, code } = await boot(reader);

  expect(code).toMatch(/^[A-Z0-9]{4}-[A-Z0-9]{4}-[A-Z0-9]{4}$/);
  expect(await me(zayla)).toMatchObject({
    authenticated: false,
    needsSetup: true,
  });
  const page = await fetch(`${zayla.url}/`);
  expect(page.status).toBe(200);
  expect(page.headers.get("Content-Type")).toStartWith("text/html");
  const html = await page.text();
  expect(html).toContain('id="setup"');
  expect(html).toContain('id="setup-code-form"');
  expect(html).toContain('id="setup-code"');
});

test("Setup refuses a missing or wrong code before anything else", async () => {
  const { zayla, code } = await boot();
  const finish = { password: "correct horse battery", languages: ["EN"] };

  for (const wrong of [undefined, "", "AAAA-AAAA-AAAA"]) {
    for (const path of ["/api/setup/code", "/api/setup/models", "/api/setup"]) {
      const res = await setUp(zayla, { ...finish, code: wrong }, path);
      expect(res.status).toBe(403);
      expect(sessionFrom(res)).toBe("");
      expect(await res.json()).toEqual({
        error: "that isn't the Setup code in the server's logs",
      });
    }
  }
  expect((await me(zayla)).needsSetup).toBe(true);
  expect(await readdir(join(library, "users")).catch(() => [])).toEqual([]);

  const right = await setUp(zayla, { code }, "/api/setup/code");
  expect(right.status).toBe(200);
  expect(await right.json()).toEqual({ ok: true });
});

test("the current code is recognised however loosely it is typed", async () => {
  const { zayla, code } = await boot();

  const loose = code.toLowerCase().replaceAll("-", " ");
  expect((await setUp(zayla, { code: loose }, "/api/setup/code")).status).toBe(
    200,
  );
});

test("Setup requires an acceptable password, and creates nobody without one", async () => {
  const { zayla, code } = await boot();

  for (const password of [undefined, "", "seven77"]) {
    const res = await setUp(zayla, { ...CHOICES, code, password });
    expect(res.status).toBe(400);
    expect(await res.json()).toEqual({
      error: "a password needs at least 8 characters",
    });
  }
  expect((await me(zayla)).needsSetup).toBe(true);
  expect(await readdir(join(library, "users")).catch(() => [])).toEqual([]);
});

test("Setup refuses Reading languages that aren't 1 to 4 codes, and creates nobody", async () => {
  const { zayla, code } = await boot();

  for (const languages of [[], ["EN", "EN"], ["XX"], "EN"]) {
    const res = await setUp(zayla, { ...CHOICES, code, languages });
    expect(res.status).toBe(400);
  }
  expect((await me(zayla)).needsSetup).toBe(true);
});

test("finishing Setup signs the owner in, with their password and Reading languages", async () => {
  const { zayla: setup, code } = await boot();

  const res = await setUp(setup, { ...CHOICES, code });
  expect(res.status).toBe(200);
  expect(await res.json()).toMatchObject({
    authenticated: true,
    user: { username: "owner" },
  });
  const cookie = sessionFrom(res);
  expect(await me(setup, cookie)).toMatchObject({
    authenticated: true,
    user: { username: "owner", hasPassword: true },
    needsSetup: false,
  });

  // What Setup wrote is the owner another backend finds.
  await setup.stop();
  zayla = await reader.start(library);
  expect((await me(zayla, cookie)).authenticated).toBe(true);
  const session = await signIn(zayla, "correct horse battery");
  const languages = await fetch(`${zayla.url}/api/reading-languages`, {
    headers: { Cookie: session },
  });
  expect(await languages.json()).toEqual({ languages: ["DE", "EN"] });

  const [file] = await readdir(join(library, "users"));
  const user = parse(
    await Bun.file(join(library, "users", file ?? "")).text(),
  ) as Record<string, unknown>;
  expect(user).toMatchObject({
    username: "owner",
    reading_languages: ["DE", "EN"],
  });
  expect(String(user.password_hash)).toStartWith("$argon2id$");
  expect(JSON.stringify(user)).not.toContain("correct horse battery");
});

test("the Provider can be skipped, and then Documents are filed and wait to be read", async () => {
  const { zayla, code } = await boot();
  const cookie = sessionFrom(await setUp(zayla, { ...CHOICES, code }));

  const chosen = await fetch(`${zayla.url}/api/provider`, {
    headers: { Cookie: cookie },
  });
  expect(await chosen.json()).toEqual({ provider: null });

  const hash = await upload(zayla, cookie);
  const enriched = await fetch(`${zayla.url}/api/documents/${hash}/enrich`, {
    method: "POST",
    headers: { Cookie: cookie },
  });
  expect(enriched.status).toBe(409);
  expect(await enriched.json()).toMatchObject({ noProvider: true });
});

test("a Provider chosen in Setup reads the owner's Documents, its models listed first", async () => {
  provider = startFakeProvider({ models: ["gemma", "qwen"] });
  const { zayla: setup, code } = await boot();

  const listed = await setUp(
    setup,
    { code, baseUrl: provider.baseUrl, apiKey: "sk-secret" },
    "/api/setup/models",
  );
  expect(listed.status).toBe(200);
  expect(await listed.json()).toEqual({ models: ["gemma", "qwen"] });

  const cookie = sessionFrom(
    await setUp(setup, {
      ...CHOICES,
      code,
      provider: {
        baseUrl: provider.baseUrl,
        model: "gemma",
        apiKey: "sk-secret",
      },
    }),
  );
  const hash = await upload(setup, cookie);
  await setup.stop();

  zayla = await reader.start(library);
  const chosen = await fetch(`${zayla.url}/api/provider`, {
    headers: { Cookie: cookie },
  });
  expect(await chosen.json()).toMatchObject({
    provider: { baseUrl: provider.baseUrl, model: "gemma", hasKey: true },
  });
  const enriched = await fetch(`${zayla.url}/api/documents/${hash}/enrich`, {
    method: "POST",
    headers: { Cookie: cookie },
  });
  expect(enriched.status).toBe(200);
  const sent = provider.requests.at(-1);
  expect(sent?.authorization).toBe("Bearer sk-secret");
  expect(sent?.body.model).toBe("gemma");
});

test("OpenRouter chosen in Setup has Zero retention, and its models are listed with it", async () => {
  const readsDocuments = {
    input_modalities: ["text", "image", "file"],
    output_modalities: ["text"],
  };
  const openRouter = Bun.serve({
    port: 0,
    fetch(req) {
      const path = new URL(req.url).pathname;
      if (path === "/api/v1/models")
        return Response.json({
          data: ["qwen/x", "kept/logs"].map((id) => ({
            id,
            architecture: readsDocuments,
          })),
        });
      if (path === "/api/v1/endpoints/zdr")
        return Response.json({
          data: [{ model_id: "qwen/x", provider_name: "HostA" }],
        });
      return new Response("not found", { status: 404 });
    },
  });
  try {
    const openRouterUrl = `http://127.0.0.1:${openRouter.port}/api/v1`;
    const { zayla: setup, code } = await boot(writer, { openRouterUrl });

    const listed = await setUp(
      setup,
      { code, kind: "openrouter" },
      "/api/setup/models",
    );
    expect(await listed.json()).toEqual({ models: ["qwen/x"] });

    const cookie = sessionFrom(
      await setUp(setup, {
        ...CHOICES,
        code,
        provider: { kind: "openrouter", model: "qwen/x", apiKey: "sk-or" },
      }),
    );
    await setup.stop();
    zayla = await reader.start(library, { openRouterUrl });
    const chosen = await fetch(`${zayla.url}/api/provider`, {
      headers: { Cookie: cookie },
    });
    expect(await chosen.json()).toMatchObject({
      provider: {
        kind: "openrouter",
        model: "qwen/x",
        hasKey: true,
        zeroRetention: true,
      },
    });
  } finally {
    await openRouter.stop(true);
  }
});

test("Setup closes once a user exists, and a Library started with one prints no code", async () => {
  const { zayla: first, code } = await boot();
  expect((await setUp(first, { ...CHOICES, code })).status).toBe(200);

  // Not a second time, with the very same code.
  for (const path of ["/api/setup/code", "/api/setup/models", "/api/setup"]) {
    const res = await setUp(
      first,
      { ...CHOICES, code, password: "another password" },
      path,
    );
    expect(res.status).toBe(403);
  }
  expect(
    (
      await fetch(`${first.url}/api/auth/password/login`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ password: "another password" }),
      })
    ).status,
  ).toBe(401);
  expect((await me(first)).needsSetup).toBe(false);
  await first.stop();

  zayla = await reader.start(library);
  expect(await setupCode(zayla)).toBeNull();
  expect(
    (await setUp(zayla, { ...CHOICES, code }, "/api/setup/code")).status,
  ).toBe(403);
});

test("a Library whose owner signs in only with a passkey never asks for Setup", async () => {
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    passkeys: [new PasskeyDevice("https://zayla.example.com").stored],
  });
  zayla = await reader.start(library);

  expect(await setupCode(zayla)).toBeNull();
  expect((await me(zayla)).needsSetup).toBe(false);
});

test("each start with no user prints a fresh Setup code, and only the current one works", async () => {
  const { zayla: before, code: old } = await boot();
  await before.stop();
  zayla = await writer.start(library);
  const code = await setupCode(zayla);

  expect(code).not.toBeNull();
  expect(code).not.toBe(old);
  expect((await setUp(zayla, { code: old }, "/api/setup/code")).status).toBe(
    403,
  );
  expect((await setUp(zayla, { code }, "/api/setup/code")).status).toBe(200);
});

/** Upload a small PNG as the Library's newest Document, returning its hash. */
async function upload(zayla: RunningZayla, cookie: string): Promise<string> {
  const form = new FormData();
  form.append(
    "files",
    new File(
      [new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])],
      "shot.png",
      { type: "image/png" },
    ),
  );
  const res = await fetch(`${zayla.url}/api/documents`, {
    method: "POST",
    headers: { Cookie: cookie },
    body: form,
  });
  expect(res.status).toBe(200);
  const [item] = (await res.json()) as { hash: string }[];
  return item?.hash ?? "";
}
