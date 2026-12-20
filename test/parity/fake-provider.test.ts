import { afterEach, expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { type RunningZayla, reader, writer } from "./backend.ts";
import { newLibrary, writeDocument, writeUser } from "./library.ts";
import { type FakeProvider, reading, startFakeProvider } from "./provider.ts";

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

test("a Document enriched by the Provider a user file points at is served with what it read", async () => {
  provider = startFakeProvider({
    reply: reading({
      title: { EN: "Apartment lease" },
      summary: { EN: "A lease for the flat." },
      transcription: "The tenant agrees to pay rent monthly.",
    }),
  });
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    readingLanguages: ["EN"],
    provider: {
      baseUrl: provider.baseUrl,
      model: "fake-vision-1",
      apiKey: "sk-test",
    },
  });
  const lease = await writeDocument(library, {
    filename: "lease.png",
    content: "an image of a lease",
  });

  const enriched = await writer.run(library, ["enrich", lease]);
  expect(enriched.exitCode).toBe(0);

  expect(provider.requests).toHaveLength(1);
  expect(provider.requests[0]).toMatchObject({
    path: "/v1/chat/completions",
    authorization: "Bearer sk-test",
    body: { model: "fake-vision-1" },
  });

  zayla = await reader.start(library);
  const listed = await fetch(`${zayla.url}/api/documents`, {
    headers: { Cookie: cookie },
  });
  expect(await listed.json()).toMatchObject([
    {
      hash: lease,
      title: "Apartment lease",
      summary: "A lease for the flat.",
    },
  ]);
  const transcription = await fetch(
    `${zayla.url}/api/documents/${lease}/transcription`,
    { headers: { Cookie: cookie } },
  );
  expect(await transcription.text()).toBe(
    "The tenant agrees to pay rent monthly.",
  );
});

test("the fake Provider lists the models it was given", async () => {
  provider = startFakeProvider({ models: ["model-a", "model-b"] });

  const listed = await fetch(`${provider.baseUrl}/models`);
  expect(await listed.json()).toEqual({
    object: "list",
    data: [
      { id: "model-a", object: "model" },
      { id: "model-b", object: "model" },
    ],
  });
});
