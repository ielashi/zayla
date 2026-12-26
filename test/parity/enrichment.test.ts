import { expect, test } from "bun:test";
import { join } from "node:path";
import { parse } from "yaml";
import { type RunningZayla, reader, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, writeDocument, writeUser } from "./library.ts";
import {
  completion,
  type FakeProvider,
  type Reply,
  reading,
  startFakeProvider,
} from "./provider.ts";

let zayla: RunningZayla | null = null;
let providers: FakeProvider[] = [];
let library = "";

putAwayAfterEach(() => {
  const left = [zayla, ...providers, library];
  providers = [];
  return left;
});

/** A fake Provider, stopped after the test. */
function fakeProvider(reply?: Reply | (() => Reply)): FakeProvider {
  const provider = startFakeProvider({ reply });
  providers.push(provider);
  return provider;
}

/** Ask the server to read a Document, as its card does. */
const enrich = (zayla: RunningZayla, cookie: string, hash: string) =>
  fetch(`${zayla.url}/api/documents/${hash}/enrich`, {
    method: "POST",
    headers: { Cookie: cookie },
  });

/** A Document's `document.yaml`, parsed. */
async function documentFile(hash: string): Promise<Record<string, unknown>> {
  return parse(
    await Bun.file(join(library, "about", hash, "document.yaml")).text(),
  );
}

/** The Documents as the reader's server lists them, once the writer has stopped. */
async function listedByReader(cookie: string) {
  await zayla?.stop();
  zayla = await reader.start(library);
  const res = await fetch(`${zayla.url}/api/documents`, {
    headers: { Cookie: cookie },
  });
  return (await res.json()) as {
    hash: string;
    status: string;
    title: string | null;
    readBy: string | null;
  }[];
}

const base64 = (s: string) => Buffer.from(s).toString("base64");

test("a Document filed with no Provider waits to be read, rather than failing", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const hash = await writeDocument(library, {
    filename: "shot.png",
    content: "a screenshot",
  });
  zayla = await writer.start(library);

  const res = await enrich(zayla, cookie, hash);

  expect(res.status).toBe(409);
  expect(await res.json()).toMatchObject({ noProvider: true });
  expect((await listedByReader(cookie))[0]?.status).toBe("imported");
});

test("a Document is read by the Provider its user chose, and records which model read it, where and when", async () => {
  const provider = fakeProvider(
    reading({
      title: { EN: "Invoice" },
      transcription: "Invoice no. 4711",
    }),
  );
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    provider: {
      baseUrl: provider.baseUrl,
      model: "gemma",
      apiKey: "sk-secret",
    },
  });
  const hash = await writeDocument(library, {
    filename: "shot.png",
    content: "a screenshot",
  });
  zayla = await writer.start(library);
  const before = Date.now();

  const res = await enrich(zayla, cookie, hash);

  expect(res.status).toBe(200);
  expect(await res.json()).toMatchObject({
    hash,
    status: "enriched",
    title: "Invoice",
    readBy: "gemma",
  });
  expect(provider.requests).toHaveLength(1);
  expect(provider.requests[0]).toMatchObject({
    path: "/v1/chat/completions",
    authorization: "Bearer sk-secret",
  });

  const file = await documentFile(hash);
  expect(file.status).toBe("enriched");
  const enrichment = file.enrichment as Record<string, string>;
  expect(enrichment).toMatchObject({
    model: "gemma",
    base_url: provider.baseUrl,
  });
  expect(Date.parse(enrichment.enriched_at ?? "")).toBeGreaterThanOrEqual(
    before - 1000,
  );
  expect(file.transcription).toMatchObject({
    model: "gemma",
    base_url: provider.baseUrl,
    truncated: false,
    finish_reason: "stop",
  });
  expect(
    await Bun.file(join(library, "about", hash, "transcription.txt")).text(),
  ).toBe("Invoice no. 4711");

  expect(await listedByReader(cookie)).toMatchObject([
    { hash, status: "enriched", title: "Invoice", readBy: "gemma" },
  ]);
});

test("a Document says which model made the reading it has, and a new reading replaces it", async () => {
  const provider = fakeProvider(reading({ title: { EN: "Invoice" } }));
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "shot.png",
    content: "a screenshot",
  });
  zayla = await writer.start(library);
  const listed = await fetch(`${zayla.url}/api/documents`, {
    headers: { Cookie: cookie },
  });
  expect(
    ((await listed.json()) as { readBy: string | null }[])[0]?.readBy,
  ).toBeNull();

  expect(
    ((await (await enrich(zayla, cookie, hash)).json()) as { readBy: string })
      .readBy,
  ).toBe("gemma");
  await fetch(`${zayla.url}/api/provider`, {
    method: "PUT",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify({ baseUrl: provider.baseUrl, model: "qwen" }),
  });
  expect(
    ((await (await enrich(zayla, cookie, hash)).json()) as { readBy: string })
      .readBy,
  ).toBe("qwen");

  expect((await listedByReader(cookie))[0]?.readBy).toBe("qwen");
  expect(await documentFile(hash)).toMatchObject({
    enrichment: { model: "qwen" },
  });
});

test("a Document is read by the Provider of the user who asked, with that user's key", async () => {
  const adas = fakeProvider();
  const bens = fakeProvider();
  library = await newLibrary();
  await writeUser(library, {
    username: "ada",
    provider: { baseUrl: adas.baseUrl, model: "gemma", apiKey: "sk-ada" },
  });
  const ben = (
    await writeUser(library, {
      username: "ben",
      provider: { baseUrl: bens.baseUrl, model: "qwen/x", apiKey: "sk-ben" },
    })
  ).cookie;
  const carol = (await writeUser(library, { username: "carol" })).cookie;
  const hash = await writeDocument(library, {
    filename: "shot.png",
    content: "a screenshot",
  });
  zayla = await writer.start(library);

  expect((await enrich(zayla, ben, hash)).status).toBe(200);
  expect(adas.requests).toEqual([]);
  expect(bens.requests[0]).toMatchObject({
    path: "/v1/chat/completions",
    authorization: "Bearer sk-ben",
    body: { model: "qwen/x" },
  });
  // A user with no Provider is not lent anyone else's.
  const waiting = await enrich(zayla, carol, hash);
  expect(waiting.status).toBe(409);
  expect(await waiting.json()).toMatchObject({ noProvider: true });
});

test("an image goes to the Provider as an image, with the instructions as the system message and no key when there is none", async () => {
  const provider = fakeProvider();
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });

  expect((await writer.run(library, ["enrich", hash])).exitCode).toBe(0);

  const [request] = provider.requests;
  expect(request?.authorization).toBeNull();
  const body = request?.body ?? {};
  expect(Object.keys(body).sort()).toEqual(["messages", "model"]);
  expect(body.model).toBe("gemma");
  expect(body.messages?.map((m) => m.role)).toEqual(["system", "user"]);
  expect(typeof body.messages?.[0]?.content).toBe("string");
  expect(body.messages?.[1]?.content).toContainEqual({
    type: "image_url",
    image_url: { url: `data:image/png;base64,${base64("PNGDATA")}` },
  });
  expect(body.messages?.[1]?.content).toContainEqual({
    type: "text",
    text: "Original filename: scan.png",
  });
});

test("the instructions sent to a Provider don't ask for deadlines", async () => {
  const provider = fakeProvider();
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });

  expect((await writer.run(library, ["enrich", hash])).exitCode).toBe(0);

  const system = String(provider.requests[0]?.body.messages?.[0]?.content);
  expect(system).toContain("summary");
  expect(system).not.toMatch(/deadline/i);
});

test("deadlines a Document's file holds survive a re-reading, even by a model that gives others", async () => {
  // A model may answer with deadlines nobody asked it for.
  const provider = fakeProvider(
    JSON.stringify({
      ...JSON.parse(reading({ title: { EN: "New reading" } })),
      deadlines: [{ label: "Appeal", date: "2027-01-01" }],
    }),
  );
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const held = await writeDocument(library, {
    filename: "invoice.png",
    content: "an invoice",
    title: "Old reading",
    deadlines: [{ label: "Pay", date: "2026-03-01" }],
  });
  const without = await writeDocument(library, {
    filename: "letter.png",
    content: "a letter",
  });

  for (const hash of [held, without])
    expect((await writer.run(library, ["enrich", hash])).exitCode).toBe(0);

  const file = await documentFile(held);
  expect(file.texts).toMatchObject({ EN: { title: "New reading" } });
  expect(file.deadlines).toEqual([{ label: "Pay", date: "2026-03-01" }]);
  expect(await documentFile(without)).not.toHaveProperty("deadlines");
});

test("a PDF goes to the Provider as a file, not as images", async () => {
  const provider = fakeProvider();
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "lease.pdf",
    content: "%PDF-1.4",
  });

  expect((await writer.run(library, ["enrich", hash])).exitCode).toBe(0);

  expect(provider.requests[0]?.body.messages?.[1]?.content).toContainEqual({
    type: "file",
    file: {
      filename: "lease.pdf",
      file_data: `data:application/pdf;base64,${base64("%PDF-1.4")}`,
    },
  });
});

test("the CLI says which model it reads with, what each Document was read as, and what it cost", async () => {
  // A Provider that reports a cost, as OpenRouter does.
  const costing = fakeProvider(() =>
    Response.json({
      choices: [
        {
          message: { content: reading({ title: { EN: "Invoice" } }) },
          finish_reason: "stop",
        },
      ],
      usage: { cost: 0.0042 },
    }),
  );
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    provider: { baseUrl: costing.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });

  const run = await writer.run(library, ["enrich", hash]);

  expect(run.exitCode).toBe(0);
  expect(run.stdout).toContain(`using gemma at ${costing.baseUrl}`);
  expect(run.stdout).toContain(`enriched   ${hash.slice(0, 12)}  Invoice`);
  expect(run.stdout).toContain("($0.0042)");
  expect(run.stdout).toContain("total cost: $0.0042");
});

test("the CLI can read with an endpoint and model named for one run, saving neither", async () => {
  const provider = fakeProvider(reading({ title: { EN: "Invoice" } }));
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });

  const run = await writer.run(library, [
    "enrich",
    hash,
    "--base-url",
    provider.baseUrl,
    "--model",
    "one-off",
    "--api-key",
    "sk-once",
  ]);

  expect(run.exitCode).toBe(0);
  expect(provider.requests[0]).toMatchObject({
    authorization: "Bearer sk-once",
    body: { model: "one-off" },
  });
  const user = parse(
    await Bun.file(join(library, "users", `${id}.yaml`)).text(),
  ) as { provider: unknown };
  expect(user.provider).toBeNull();
  expect(await listedByReader(cookie)).toMatchObject([
    { hash, title: "Invoice", readBy: "one-off" },
  ]);
});

test("the CLI with no Provider says how to name one, and reads nothing", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });

  const run = await writer.run(library, ["enrich", hash]);

  expect(run.exitCode).toBe(1);
  expect(run.stderr).toContain("--base-url and --model");
  expect(await documentFile(hash)).toMatchObject({ status: "imported" });
});

test("a Provider's error is reported with its status and what it said, and the Document stays unread", async () => {
  const provider = fakeProvider(
    () => new Response("the model is overloaded", { status: 503 }),
  );
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });

  const cli = await writer.run(library, ["enrich", hash]);
  expect(cli.stderr).toContain(`failed     ${hash.slice(0, 12)}`);
  expect(cli.stderr).toContain("503");
  expect(cli.stderr).toContain("the model is overloaded");

  zayla = await writer.start(library);
  const res = await enrich(zayla, cookie, hash);
  expect(res.status).toBe(500);
  const { error } = (await res.json()) as { error: string };
  expect(error).toContain(provider.baseUrl);
  expect(error).toContain("503");
  expect(error).toContain("the model is overloaded");

  expect((await listedByReader(cookie))[0]?.status).toBe("imported");
});

test("a reading cut off by the model's output ceiling is recorded as truncated", async () => {
  const provider = fakeProvider(() =>
    completion(
      reading({ title: { EN: "Invoice" }, transcription: "Invoice no. 47" }),
      "length",
    ),
  );
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });

  expect((await writer.run(library, ["enrich", hash])).exitCode).toBe(0);

  expect(await documentFile(hash)).toMatchObject({
    transcription: { truncated: true, finish_reason: "length" },
  });
});

test("a re-reading that gives no text fails and leaves the Document's reading whole", async () => {
  let answer = reading({
    title: { EN: "Invoice" },
    transcription: "Invoice no. 4711",
  });
  const provider = fakeProvider(() => answer);
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "first" },
  });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });
  zayla = await writer.start(library);
  expect((await enrich(zayla, cookie, hash)).status).toBe(200);

  answer = reading({ title: { EN: "Something else" } });
  await fetch(`${zayla.url}/api/provider`, {
    method: "PUT",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify({ baseUrl: provider.baseUrl, model: "second" }),
  });
  const again = await enrich(zayla, cookie, hash);

  expect(again.status).toBe(500);
  expect(((await again.json()) as { error: string }).error).toContain(
    "no text",
  );
  expect(
    await Bun.file(join(library, "about", hash, "transcription.txt")).text(),
  ).toBe("Invoice no. 4711");
  expect(await listedByReader(cookie)).toMatchObject([
    { title: "Invoice", readBy: "first" },
  ]);
});

/** Choose OpenRouter as the session user's Provider, as Settings does. */
const chooseOpenRouter = (
  zayla: RunningZayla,
  cookie: string,
  body: Record<string, unknown>,
) =>
  fetch(`${zayla.url}/api/provider`, {
    method: "PUT",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify({ kind: "openrouter", ...body }),
  });

test("an OpenRouter Provider asks for Zero retention unless its user turned it off", async () => {
  const openRouter = fakeProvider();
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });
  zayla = await writer.start(library, { openRouterUrl: openRouter.baseUrl });

  await chooseOpenRouter(zayla, cookie, { model: "qwen/x" });
  expect((await enrich(zayla, cookie, hash)).status).toBe(200);
  await chooseOpenRouter(zayla, cookie, {
    model: "qwen/x",
    zeroRetention: false,
  });
  expect((await enrich(zayla, cookie, hash)).status).toBe(200);

  expect(openRouter.requests[0]?.body.provider).toEqual({ zdr: true });
  expect(openRouter.requests[1]?.body).not.toHaveProperty("provider");
});

test("a model no Zero retention host will read says so, and isn't sent anywhere else", async () => {
  const openRouter = fakeProvider(() =>
    Response.json(
      { error: { message: "No endpoints found matching your data policy" } },
      { status: 404 },
    ),
  );
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: "PNGDATA",
  });
  zayla = await writer.start(library, { openRouterUrl: openRouter.baseUrl });
  await chooseOpenRouter(zayla, cookie, { model: "kept/logs" });

  const res = await enrich(zayla, cookie, hash);

  expect(res.status).toBe(500);
  expect(((await res.json()) as { error: string }).error).toContain(
    "no host keeps Zero retention for kept/logs",
  );
  expect(openRouter.requests).toHaveLength(1);
});
