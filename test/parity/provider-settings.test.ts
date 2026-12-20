import { afterEach, expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import { parse } from "yaml";
import { type RunningZayla, reader, writer } from "./backend.ts";
import { newLibrary, writeUser } from "./library.ts";

let zayla: RunningZayla | null = null;
let provider: ModelServer | null = null;
let library = "";

afterEach(async () => {
  await zayla?.stop();
  zayla = null;
  await provider?.stop();
  provider = null;
  await rm(library, { recursive: true, force: true });
});

/** An OpenAI-compatible server that lists these models and records who asked. */
type ModelServer = {
  baseUrl: string;
  requests: { path: string; authorization: string | null }[];
  stop: () => Promise<void>;
};

function startModelServer(models: string[]): ModelServer {
  const requests: ModelServer["requests"] = [];
  const server = Bun.serve({
    port: 0,
    fetch(req) {
      const path = new URL(req.url).pathname;
      requests.push({ path, authorization: req.headers.get("Authorization") });
      return path === "/v1/models"
        ? Response.json({ data: models.map((id) => ({ id, object: "model" })) })
        : new Response("not found", { status: 404 });
    },
  });
  return {
    baseUrl: `http://127.0.0.1:${server.port}/v1`,
    requests,
    stop: () => server.stop(true),
  };
}

/** The Provider as Settings reads it back. */
type ApiProvider = {
  kind: "openrouter" | "custom";
  baseUrl: string;
  model: string;
  hasKey: boolean;
  zeroRetention: boolean;
  chosenAt: string;
};

/** A Library with one user, and the writer's server over it. */
async function start() {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  zayla = await writer.start(library);
  return { zayla, cookie, userId: id };
}

/** Stop the server and start the reader over the same Library. */
async function restartAsReader() {
  await zayla?.stop();
  zayla = await reader.start(library);
  return zayla;
}

/** Ask for the session user's Provider, as Settings does. */
async function providerOf(
  zayla: RunningZayla,
  cookie: string,
): Promise<ApiProvider | null> {
  const res = await fetch(`${zayla.url}/api/provider`, {
    headers: { Cookie: cookie },
  });
  expect(res.status).toBe(200);
  return ((await res.json()) as { provider: ApiProvider | null }).provider;
}

/** Choose the session user's Provider, as Settings does. */
const chooseProvider = (zayla: RunningZayla, cookie: string, body: unknown) =>
  fetch(`${zayla.url}/api/provider`, {
    method: "PUT",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

/** List the models an address offers, as Settings does. */
const listModels = (zayla: RunningZayla, cookie: string, body: unknown) =>
  fetch(`${zayla.url}/api/provider/models`, {
    method: "POST",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

test("the Provider requires authentication, to read it as much as to choose it", async () => {
  const { zayla, cookie } = await start();
  await chooseProvider(zayla, cookie, {
    baseUrl: "http://127.0.0.1:8001/v1",
    model: "gemma",
  });

  expect((await fetch(`${zayla.url}/api/provider`)).status).toBe(401);
  expect(
    (
      await fetch(`${zayla.url}/api/provider`, {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ baseUrl: "http://evil.test/v1", model: "x" }),
      })
    ).status,
  ).toBe(401);
  expect(
    (await fetch(`${zayla.url}/api/provider`, { method: "DELETE" })).status,
  ).toBe(401);
  expect(
    (await fetch(`${zayla.url}/api/provider/models`, { method: "POST" }))
      .status,
  ).toBe(401);
  expect(await providerOf(zayla, cookie)).toMatchObject({
    baseUrl: "http://127.0.0.1:8001/v1",
  });
});

test("a Library starts with no Provider, and one chosen is read back without its key", async () => {
  const { zayla, cookie, userId } = await start();
  expect(await providerOf(zayla, cookie)).toBe(null);

  const res = await chooseProvider(zayla, cookie, {
    baseUrl: "https://example.test/api/v1",
    model: "qwen/x",
    apiKey: "sk-secret",
  });
  expect(res.status).toBe(200);
  expect(await res.text()).not.toContain("sk-secret");

  const after = await restartAsReader();
  const got = await fetch(`${after.url}/api/provider`, {
    headers: { Cookie: cookie },
  });
  const text = await got.text();
  expect(text).not.toContain("sk-secret");
  const read = (JSON.parse(text) as { provider: ApiProvider }).provider;
  expect(read).toMatchObject({
    kind: "custom",
    baseUrl: "https://example.test/api/v1",
    model: "qwen/x",
    hasKey: true,
    zeroRetention: false,
  });
  expect(Date.parse(read.chosenAt)).not.toBeNaN();

  const file = parse(
    await Bun.file(join(library, "users", `${userId}.yaml`)).text(),
  ) as { provider: Record<string, unknown> };
  expect(file.provider).toMatchObject({
    kind: "custom",
    base_url: "https://example.test/api/v1",
    model: "qwen/x",
    api_key: "sk-secret",
  });
});

test("a Provider written in the user file is the one read back", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    provider: {
      baseUrl: "http://127.0.0.1:8001/v1",
      model: "gemma",
      apiKey: "sk-x",
    },
  });
  zayla = await reader.start(library);

  expect(await providerOf(zayla, cookie)).toMatchObject({
    kind: "custom",
    baseUrl: "http://127.0.0.1:8001/v1",
    model: "gemma",
    hasKey: true,
    zeroRetention: false,
  });
});

test("choosing again keeps the key for the same address, and drops it for another", async () => {
  const { zayla, cookie } = await start();
  await chooseProvider(zayla, cookie, {
    baseUrl: "https://example.test/api/v1",
    model: "qwen/x",
    apiKey: "sk-secret",
  });

  await chooseProvider(zayla, cookie, {
    baseUrl: "https://example.test/api/v1",
    model: "qwen/y",
  });
  expect(await providerOf(zayla, cookie)).toMatchObject({
    model: "qwen/y",
    hasKey: true,
  });

  await chooseProvider(zayla, cookie, {
    baseUrl: "http://127.0.0.1:8001/v1",
    model: "gemma",
  });
  expect(await providerOf(zayla, cookie)).toMatchObject({
    baseUrl: "http://127.0.0.1:8001/v1",
    hasKey: false,
  });
});

test("a key can be removed without choosing a different Provider", async () => {
  const { zayla, cookie } = await start();
  const chosen = { baseUrl: "https://example.test/api/v1", model: "qwen/x" };
  await chooseProvider(zayla, cookie, { ...chosen, apiKey: "sk-secret" });

  await chooseProvider(zayla, cookie, { ...chosen, apiKey: null });

  expect(await providerOf(await restartAsReader(), cookie)).toMatchObject({
    hasKey: false,
  });
});

test("a Provider needs an address and a model", async () => {
  const { zayla, cookie } = await start();
  for (const body of [
    { model: "gemma" },
    { baseUrl: "http://127.0.0.1:8001/v1" },
    { baseUrl: "  ", model: "gemma" },
    { baseUrl: "not a url", model: "gemma" },
  ]) {
    const res = await chooseProvider(zayla, cookie, body);
    expect(res.status).toBe(400);
  }
  expect(await providerOf(zayla, cookie)).toBe(null);
});

test("OpenRouter is chosen by name, at its own address, with Zero retention unless turned off", async () => {
  const { zayla, cookie } = await start();

  const res = await chooseProvider(zayla, cookie, {
    kind: "openrouter",
    model: "qwen/x",
    apiKey: "sk-or",
  });
  expect(res.status).toBe(200);
  expect(await providerOf(zayla, cookie)).toMatchObject({
    kind: "openrouter",
    baseUrl: "https://openrouter.ai/api/v1",
    model: "qwen/x",
    hasKey: true,
    zeroRetention: true,
  });

  await chooseProvider(zayla, cookie, {
    kind: "openrouter",
    model: "qwen/x",
    zeroRetention: false,
  });
  expect(await providerOf(await restartAsReader(), cookie)).toMatchObject({
    kind: "openrouter",
    hasKey: true,
    zeroRetention: false,
  });
});

test("a Custom Provider has no Zero retention, and can't be pointed at OpenRouter", async () => {
  const { zayla, cookie } = await start();

  await chooseProvider(zayla, cookie, {
    kind: "custom",
    baseUrl: "http://127.0.0.1:8001/v1",
    model: "gemma",
  });
  expect(await providerOf(zayla, cookie)).toMatchObject({
    kind: "custom",
    zeroRetention: false,
  });

  for (const baseUrl of [
    "https://openrouter.ai/api/v1",
    "https://OpenRouter.ai/api/v1/",
  ]) {
    const res = await chooseProvider(zayla, cookie, {
      kind: "custom",
      baseUrl,
      model: "qwen/x",
    });
    expect(res.status).toBe(400);
    expect(((await res.json()) as { error: string }).error).toContain(
      "OpenRouter",
    );
  }
  expect(await providerOf(zayla, cookie)).toMatchObject({
    baseUrl: "http://127.0.0.1:8001/v1",
  });
});

test("switching between OpenRouter and Custom never carries a key across", async () => {
  const { zayla, cookie } = await start();
  await chooseProvider(zayla, cookie, {
    kind: "custom",
    baseUrl: "https://example.test/api/v1",
    model: "qwen/x",
    apiKey: "sk-custom",
  });

  await chooseProvider(zayla, cookie, { kind: "openrouter", model: "qwen/x" });

  expect(await providerOf(zayla, cookie)).toMatchObject({
    kind: "openrouter",
    hasKey: false,
  });
});

test("clearing the Provider leaves the Library with none", async () => {
  const { zayla, cookie } = await start();
  await chooseProvider(zayla, cookie, {
    baseUrl: "https://example.test/api/v1",
    model: "qwen/x",
    apiKey: "sk-secret",
  });

  const res = await fetch(`${zayla.url}/api/provider`, {
    method: "DELETE",
    headers: { Cookie: cookie },
  });

  expect(res.status).toBe(200);
  expect(await providerOf(await restartAsReader(), cookie)).toBe(null);
});

test("each user chooses their own Provider, and never sees another's", async () => {
  library = await newLibrary();
  const ada = (await writeUser(library, { username: "ada" })).cookie;
  const ben = (await writeUser(library, { username: "ben" })).cookie;
  zayla = await writer.start(library);
  await chooseProvider(zayla, ada, {
    baseUrl: "https://example.test/api/v1",
    model: "qwen/x",
    apiKey: "sk-ada",
  });

  expect(await providerOf(zayla, ben)).toBe(null);

  await chooseProvider(zayla, ben, {
    baseUrl: "http://127.0.0.1:8001/v1",
    model: "gemma",
  });
  await fetch(`${zayla.url}/api/provider`, {
    method: "DELETE",
    headers: { Cookie: ben },
  });

  const after = await restartAsReader();
  expect(await providerOf(after, ada)).toMatchObject({
    baseUrl: "https://example.test/api/v1",
    model: "qwen/x",
    hasKey: true,
  });
  expect(await providerOf(after, ben)).toBe(null);
});

test("the models an address offers are listed for choosing, in order", async () => {
  provider = startModelServer(["qwen/y", "gemma", "qwen/x"]);
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await reader.start(library);

  const res = await listModels(zayla, cookie, {
    baseUrl: provider.baseUrl,
    apiKey: "sk-secret",
  });

  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({ models: ["gemma", "qwen/x", "qwen/y"] });
  expect(provider.requests).toEqual([
    { path: "/v1/models", authorization: "Bearer sk-secret" },
  ]);
});

test("listing models at the Provider's own address uses the key it already holds", async () => {
  provider = startModelServer(["gemma"]);
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    provider: {
      baseUrl: provider.baseUrl,
      model: "gemma",
      apiKey: "sk-secret",
    },
  });
  zayla = await reader.start(library);

  await listModels(zayla, cookie, { baseUrl: provider.baseUrl });

  expect(provider.requests[0]?.authorization).toBe("Bearer sk-secret");
});

test("listing models never uses another user's key, even at the same address", async () => {
  provider = startModelServer(["gemma"]);
  library = await newLibrary();
  await writeUser(library, {
    username: "ada",
    provider: { baseUrl: provider.baseUrl, model: "gemma", apiKey: "sk-ada" },
  });
  const ben = (await writeUser(library, { username: "ben" })).cookie;
  zayla = await reader.start(library);

  await listModels(zayla, ben, { baseUrl: provider.baseUrl });

  expect(provider.requests[0]?.authorization).toBeNull();
});

test("models aren't listed for a Custom Provider at OpenRouter's address", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await reader.start(library);

  const res = await listModels(zayla, cookie, {
    kind: "custom",
    baseUrl: "https://openrouter.ai/api/v1",
  });

  expect(res.status).toBe(400);
  expect(((await res.json()) as { error: string }).error).toContain(
    "choose OpenRouter instead",
  );
});

test("an address that cannot list its models says so, rather than offering none", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await reader.start(library);

  const res = await listModels(zayla, cookie, {
    baseUrl: "http://127.0.0.1:1/v1",
  });

  expect(res.status).toBe(502);
  expect(((await res.json()) as { error: string }).error).toBeTruthy();
});

/**
 * A stand-in for OpenRouter, served at `/api/v1` as OpenRouter is: it offers
 * these models, of which only some have a host that keeps nothing, listed once
 * per host as OpenRouter lists them. A model reads images and PDFs and answers
 * in text unless `architectures` says otherwise. Its Zero retention list can
 * be made to fail.
 */
function startFakeOpenRouter(
  models: string[],
  zeroRetention: string[] | "down",
  architectures: Record<string, unknown> = {},
) {
  const readsDocuments = {
    input_modalities: ["text", "image", "file"],
    output_modalities: ["text"],
  };
  const server = Bun.serve({
    port: 0,
    fetch(req) {
      const path = new URL(req.url).pathname;
      if (path === "/api/v1/models")
        return Response.json({
          data: models.map((id) => ({
            id,
            architecture: architectures[id] ?? readsDocuments,
          })),
        });
      if (path === "/api/v1/endpoints/zdr")
        return zeroRetention === "down"
          ? new Response("down", { status: 503 })
          : Response.json({
              data: zeroRetention.flatMap((id) => [
                { model_id: id, provider_name: "HostA" },
                { model_id: id, provider_name: "HostB" },
              ]),
            });
      return new Response("not found", { status: 404 });
    },
  });
  return {
    url: `http://127.0.0.1:${server.port}/api/v1`,
    stop: () => server.stop(true),
  };
}

let openRouter: { url: string; stop: () => Promise<void> } | null = null;

afterEach(async () => {
  await openRouter?.stop();
  openRouter = null;
});

/**
 * A Library with one user, and the reader's server over it, reaching
 * OpenRouter at `openRouter`. Returns how to list OpenRouter's models.
 */
async function startAtOpenRouter(openRouterUrl: string) {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const started = await reader.start(library, { openRouterUrl });
  zayla = started;
  return async (body: Record<string, unknown> = {}) =>
    listModels(started, cookie, { kind: "openrouter", ...body });
}

test("OpenRouter's models are those with a Zero retention host, unless it is turned off", async () => {
  openRouter = startFakeOpenRouter(
    ["qwen/x", "gemma", "kept/logs"],
    ["qwen/x", "gemma"],
  );
  const list = await startAtOpenRouter(openRouter.url);

  expect(await (await list()).json()).toEqual({ models: ["gemma", "qwen/x"] });
  expect(await (await list({ zeroRetention: false })).json()).toEqual({
    models: ["gemma", "kept/logs", "qwen/x"],
  });
});

test("OpenRouter's models are only those that read images and PDFs themselves and answer in text", async () => {
  const offered = [
    "reads/all",
    "reads/all:batch",
    "needs/ocr",
    "text/only",
    "no/images",
    "draws/too",
    "says/nothing",
  ];
  openRouter = startFakeOpenRouter(offered, offered, {
    "needs/ocr": {
      input_modalities: ["text", "image"],
      output_modalities: ["text"],
    },
    "text/only": { input_modalities: ["text"], output_modalities: ["text"] },
    "no/images": {
      input_modalities: ["text", "file"],
      output_modalities: ["text"],
    },
    "draws/too": {
      input_modalities: ["text", "image", "file"],
      output_modalities: ["text", "image"],
    },
    "says/nothing": {},
  });
  const list = await startAtOpenRouter(openRouter.url);

  expect(await (await list()).json()).toEqual({ models: ["reads/all"] });
  expect(await (await list({ zeroRetention: false })).json()).toEqual({
    models: ["reads/all"],
  });
});

test("a model OpenRouter hosts with Zero retention but does not otherwise list is not offered", async () => {
  openRouter = startFakeOpenRouter(["reads/all"], ["reads/all", "embeds/only"]);
  const list = await startAtOpenRouter(openRouter.url);

  expect(await (await list()).json()).toEqual({ models: ["reads/all"] });
});

test("OpenRouter's models aren't listed at all when its Zero retention list can't be read", async () => {
  openRouter = startFakeOpenRouter([], "down");
  const list = await startAtOpenRouter(openRouter.url);

  expect((await list()).status).toBe(502);
});
