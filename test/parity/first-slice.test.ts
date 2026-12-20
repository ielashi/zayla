import { afterEach, expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { type RunningZayla, reader } from "./backend.ts";
import { newLibrary, writeDocument, writeUser } from "./library.ts";

let zayla: RunningZayla | null = null;
let library = "";

afterEach(async () => {
  await zayla?.stop();
  zayla = null;
  await rm(library, { recursive: true, force: true });
});

test("a user signed in from their file lists their Documents and opens an Original", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const original = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x00, 0xff]);
  const lease = await writeDocument(library, {
    filename: "lease.pdf",
    content: original,
    title: "Apartment lease",
  });
  zayla = await reader.start(library);

  const listed = await fetch(`${zayla.url}/api/documents`, {
    headers: { Cookie: cookie },
  });
  expect(listed.status).toBe(200);
  const documents = (await listed.json()) as { hash: string; title: string }[];
  expect(documents.map(({ hash, title }) => ({ hash, title }))).toEqual([
    { hash: lease, title: "Apartment lease" },
  ]);

  const opened = await fetch(`${zayla.url}/api/documents/${lease}/original`, {
    headers: { Cookie: cookie },
  });
  expect(opened.status).toBe(200);
  expect(opened.headers.get("Content-Type")).toStartWith("application/pdf");
  expect(new Uint8Array(await opened.arrayBuffer())).toEqual(original);
});

test("without a session, Documents are refused", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });
  const lease = await writeDocument(library, {
    filename: "lease.pdf",
    content: "a lease",
  });
  zayla = await reader.start(library);

  expect((await fetch(`${zayla.url}/api/documents`)).status).toBe(401);
  expect(
    (await fetch(`${zayla.url}/api/documents/${lease}/original`)).status,
  ).toBe(401);
});
