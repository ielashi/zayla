import { expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import {
  type ApiDocument,
  browser,
  PIXEL,
  pdfOf,
  pngNumbered,
  readYaml,
} from "./archive.ts";
import { type Backend, type RunningZayla, reader, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, writeDocument, writeUser } from "./library.ts";
import {
  completion,
  type ProviderRequest,
  reading,
  stepOf,
} from "./provider.ts";

let zayla: RunningZayla | null = null;
let library = "";
let cookie = "";

putAwayAfterEach(() => [zayla, library]);

/** A Library with one signed-in user, written by `seed`. */
async function libraryWith(
  seed: (library: string) => Promise<void> = async () => {},
) {
  library = await newLibrary();
  cookie = (await writeUser(library, { username: "owner" })).cookie;
  await seed(library);
}

/** Start `backend`'s server over the Library, stopping any other first, and sign in. */
async function open(backend: Backend) {
  await zayla?.stop();
  zayla = await backend.start(library);
  return browser(zayla, cookie);
}

const sha256 = (bytes: Uint8Array) =>
  new Bun.CryptoHasher("sha256").update(bytes).digest("hex");

// ---- adding --------------------------------------------------------------------

test("an added file is filed under the hash of its content, its Original kept byte for byte", async () => {
  await libraryWith();
  const owner = await open(writer);

  const res = await owner.upload([{ name: "shot.png", content: PIXEL }]);
  expect(res.status).toBe(200);
  const [added] = (await res.json()) as (ApiDocument & { deduped: boolean })[];
  const hash = sha256(PIXEL);
  expect(added).toMatchObject({
    hash,
    filename: "shot.png",
    mime: "image/png",
    ext: "png",
    bytes: PIXEL.length,
    status: "imported",
    title: null,
    pages: 1,
    deduped: false,
  });

  const checker = await open(reader);
  expect((await checker.documents()).map((d) => d.hash)).toEqual([hash]);
  const original = await checker.get(`/api/documents/${hash}/original`);
  expect(new Uint8Array(await original.arrayBuffer())).toEqual(PIXEL);
  expect(
    new Uint8Array(
      await Bun.file(join(library, "objects", `${hash}.png`)).arrayBuffer(),
    ),
  ).toEqual(PIXEL);
  expect(await readYaml(library, `about/${hash}/document.yaml`)).toMatchObject({
    filename: "shot.png",
    ext: "png",
    mime: "image/png",
    bytes: PIXEL.length,
    status: "imported",
  });
});

test("the same content added twice is one Document, under the name it was first added as", async () => {
  await libraryWith();
  const owner = await open(writer);

  await owner.upload([{ name: "shot.png", content: PIXEL }]);
  const again = await owner.upload([
    { name: "copy of shot.PNG", content: PIXEL },
  ]);
  expect(again.status).toBe(200);
  expect(await again.json()).toEqual([
    expect.objectContaining({
      hash: sha256(PIXEL),
      filename: "shot.png",
      deduped: true,
    }),
  ]);

  const docs = await (await open(reader)).documents();
  expect(docs.map((d) => [d.hash, d.filename])).toEqual([
    [sha256(PIXEL), "shot.png"],
  ]);
});

test("several files are added in one go, each answered in order", async () => {
  await libraryWith();
  const owner = await open(writer);

  const res = await owner.upload([
    { name: "a.png", content: pngNumbered(1) },
    { name: "b.pdf", content: pdfOf(3) },
  ]);
  const added = (await res.json()) as ApiDocument[];
  expect(added.map((d) => [d.filename, d.mime, d.pages])).toEqual([
    ["a.png", "image/png", 1],
    ["b.pdf", "application/pdf", 3],
  ]);
  expect((await (await open(reader)).documents()).length).toBe(2);
});

test("a file's type is read from what it holds, not its name", async () => {
  await libraryWith();
  const owner = await open(writer);

  const res = await owner.upload([
    { name: "scan.txt", content: PIXEL },
    { name: "letter.html", content: pdfOf(1) },
    { name: "notes", content: "just words" },
  ]);
  const added = (await res.json()) as ApiDocument[];
  expect(added.map((d) => [d.filename, d.ext, d.mime])).toEqual([
    ["scan.txt", "txt", "image/png"],
    ["letter.html", "html", "application/pdf"],
    ["notes", "", "application/octet-stream"],
  ]);
});

test("adding a page, XML or SVG is refused for that file alone", async () => {
  await libraryWith();
  const owner = await open(writer);

  const res = await owner.upload([
    { name: "page.html", content: "<html><body>hi</body></html>" },
    { name: "shot.png", content: PIXEL },
    { name: "logo.svg", content: "<svg xmlns='http://www.w3.org/2000/svg'/>" },
  ]);
  expect(res.status).toBe(200);
  const [page, png, svg] = (await res.json()) as {
    filename: string;
    error?: string;
    mime?: string;
  }[];
  expect(page).toEqual({
    filename: "page.html",
    error: "page.html: web pages, SVG and XML can't be added",
  });
  expect(png?.mime).toBe("image/png");
  expect(svg?.error).toContain("logo.svg");

  expect(
    (await (await open(reader)).documents()).map((d) => d.filename),
  ).toEqual(["shot.png"]);
});

test("an upload with no files is refused", async () => {
  await libraryWith();
  const owner = await open(writer);

  const res = await owner.upload([]);
  expect(res.status).toBe(400);
  expect(await res.json()).toEqual({
    error: "no files in upload (field 'files')",
  });
});

test("adding requires a session", async () => {
  await libraryWith();
  zayla = await writer.start(library);
  const form = new FormData();
  form.append("files", new File([PIXEL], "shot.png"));

  const res = await fetch(`${zayla.url}/api/documents`, {
    method: "POST",
    body: form,
  });
  expect(res.status).toBe(401);
  expect(await (await open(reader)).documents()).toEqual([]);
});

test("an Original with no document.yaml is not in the Library, and adding it again completes it", async () => {
  await libraryWith(async (library) => {
    await Bun.write(join(library, "objects", `${sha256(PIXEL)}.png`), PIXEL);
  });
  expect(await (await open(reader)).documents()).toEqual([]);

  const owner = await open(writer);
  const [added] = (await (
    await owner.upload([{ name: "shot.png", content: PIXEL }])
  ).json()) as (ApiDocument & { deduped: boolean })[];
  expect(added?.deduped).toBe(false);

  expect((await (await open(reader)).documents()).map((d) => d.hash)).toEqual([
    sha256(PIXEL),
  ]);
});

test("adding a Document again restores an Original lost out of band", async () => {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, {
      filename: "shot.png",
      content: PIXEL,
    });
  });
  await rm(join(library, "objects", `${hash}.png`));

  const owner = await open(writer);
  const [again] = (await (
    await owner.upload([{ name: "other.png", content: PIXEL }])
  ).json()) as (ApiDocument & { deduped: boolean })[];
  expect(again?.deduped).toBe(true);

  const original = await (await open(reader)).get(
    `/api/documents/${hash}/original`,
  );
  expect(original.status).toBe(200);
  expect(new Uint8Array(await original.arrayBuffer())).toEqual(PIXEL);
});

test("a Document with a Transcription left over from before it was Deleted is filed without it", async () => {
  const hash = sha256(PIXEL);
  await libraryWith(async (library) => {
    await Bun.write(join(library, "about", hash, "transcription.txt"), "stale");
  });

  await (await open(writer)).upload([{ name: "shot.png", content: PIXEL }]);

  const checker = await open(reader);
  expect(
    (await checker.get(`/api/documents/${hash}/transcription`)).status,
  ).toBe(404);
  expect(await checker.search("stale")).toEqual([]);
});

// ---- the Owner's date ------------------------------------------------------------

/** One read Document whose Enrichment found 15 February 2026. */
async function datedLibrary(): Promise<string> {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, {
      filename: "letter.pdf",
      content: "a letter",
      title: "Letter",
      date: "2026-02-15",
    });
  });
  return hash;
}

const dateOf = async (owner: ReturnType<typeof browser>, hash: string) => {
  const doc = (await owner.documents()).find((d) => d.hash === hash);
  return {
    date: doc?.date,
    readDate: doc?.readDate,
    dateSetByOwner: doc?.dateSetByOwner,
  };
};

test("an Owner's date replaces the date the Enrichment read, and is kept in the Document's file", async () => {
  const hash = await datedLibrary();
  const owner = await open(writer);

  const res = await owner.send("PATCH", `/api/documents/${hash}`, {
    owner: { date: "2026-03-04" },
  });
  expect(res.status).toBe(200);
  expect(await res.json()).toMatchObject({
    hash,
    date: "2026-03-04",
    readDate: "2026-02-15",
    dateSetByOwner: true,
  });

  expect(await dateOf(await open(reader), hash)).toEqual({
    date: "2026-03-04",
    readDate: "2026-02-15",
    dateSetByOwner: true,
  });
  expect(await readYaml(library, `about/${hash}/document.yaml`)).toMatchObject({
    date: "2026-02-15",
    owner: { date: "2026-03-04" },
  });
});

test("deadlines a Document's file holds survive setting an Owner's date", async () => {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, {
      filename: "invoice.pdf",
      content: "an invoice",
      title: "Invoice",
      deadlines: [{ label: "Pay", date: "2026-03-01" }],
    });
  });
  const owner = await open(writer);

  const res = await owner.send("PATCH", `/api/documents/${hash}`, {
    owner: { date: "2026-03-04" },
  });
  expect(res.status).toBe(200);
  expect(await res.json()).not.toHaveProperty("deadlines");

  expect(await readYaml(library, `about/${hash}/document.yaml`)).toMatchObject({
    owner: { date: "2026-03-04" },
    deadlines: [{ label: "Pay", date: "2026-03-01" }],
  });
});

test("an Owner's date can be changed", async () => {
  const hash = await datedLibrary();
  const owner = await open(writer);

  await owner.send("PATCH", `/api/documents/${hash}`, {
    owner: { date: "2026-03-04" },
  });
  await owner.send("PATCH", `/api/documents/${hash}`, {
    owner: { date: "2025-12-31" },
  });

  expect((await dateOf(await open(reader), hash)).date).toBe("2025-12-31");
});

test("an owner can say a Document has no date, though its Enrichment read one", async () => {
  const hash = await datedLibrary();
  const owner = await open(writer);

  const res = await owner.send("PATCH", `/api/documents/${hash}`, {
    owner: { date: null },
  });
  expect(res.status).toBe(200);

  expect(await dateOf(await open(reader), hash)).toEqual({
    date: null,
    readDate: "2026-02-15",
    dateSetByOwner: true,
  });
  const file = await readYaml<{ owner: unknown }>(
    library,
    `about/${hash}/document.yaml`,
  );
  expect(file?.owner).toEqual({ date: null });
});

test("clearing the Owner's date goes back to the date the Enrichment read", async () => {
  const hash = await datedLibrary();
  const owner = await open(writer);

  await owner.send("PATCH", `/api/documents/${hash}`, {
    owner: { date: "2026-03-04" },
  });
  const res = await owner.send("PATCH", `/api/documents/${hash}`, {
    owner: null,
  });
  expect(res.status).toBe(200);

  expect(await dateOf(await open(reader), hash)).toEqual({
    date: "2026-02-15",
    readDate: "2026-02-15",
    dateSetByOwner: false,
  });
  const file = await readYaml(library, `about/${hash}/document.yaml`);
  expect(file?.owner ?? null).toBe(null);
});

test("a Document not yet read can be given an Owner's date", async () => {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, {
      filename: "scan.png",
      content: PIXEL,
    });
  });

  await (await open(writer)).send("PATCH", `/api/documents/${hash}`, {
    owner: { date: "2020-01-01" },
  });

  expect(await dateOf(await open(reader), hash)).toEqual({
    date: "2020-01-01",
    readDate: null,
    dateSetByOwner: true,
  });
});

test.each([
  ["a day that doesn't exist", { owner: { date: "2026-02-30" } }],
  ["a month alone", { owner: { date: "2026-03" } }],
  ["words", { owner: { date: "last Tuesday" } }],
  ["no owner field", { date: "2026-03-04" }],
  ["an owner with no date", { owner: {} }],
  ["a body that isn't an object", "2026-03-04"],
])("an Owner's date is refused for %s, changing nothing", async (_, body) => {
  const hash = await datedLibrary();
  const owner = await open(writer);

  const res = await owner.send("PATCH", `/api/documents/${hash}`, body);
  expect(res.status).toBe(400);
  expect(await res.json()).toEqual({
    error:
      "expected { owner: { date } } with a yyyy-mm-dd date or null, or { owner: null }",
  });

  expect(await dateOf(await open(reader), hash)).toMatchObject({
    date: "2026-02-15",
    dateSetByOwner: false,
  });
});

test("an Owner's date needs the whole hash of a Document in the Library", async () => {
  const hash = await datedLibrary();
  const owner = await open(writer);

  for (const ref of [hash.slice(0, 12), "e".repeat(64)]) {
    const res = await owner.send("PATCH", `/api/documents/${ref}`, {
      owner: { date: "2026-03-04" },
    });
    expect(res.status).toBe(404);
  }
  expect((await dateOf(await open(reader), hash)).dateSetByOwner).toBe(false);
});

test("setting an Owner's date requires a session", async () => {
  const hash = await datedLibrary();
  zayla = await writer.start(library);

  const res = await fetch(`${zayla.url}/api/documents/${hash}`, {
    method: "PATCH",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ owner: { date: "2026-03-04" } }),
  });
  expect(res.status).toBe(401);
});

// ---- deleting -------------------------------------------------------------------

test("a Deleted Document leaves the Library: nothing lists, opens, draws or finds it", async () => {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, {
      filename: "letter.pdf",
      content: pdfOf(1),
      title: "Invoice",
      transcription: "Nordhaus AG",
    });
  });
  const owner = await open(writer);
  expect((await owner.get(`/api/documents/${hash}/pages/1`)).status).toBe(200);

  const res = await owner.send("DELETE", `/api/documents/${hash}`);
  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({ hash, filename: "letter.pdf" });

  const checker = await open(reader);
  expect(await checker.documents()).toEqual([]);
  for (const path of ["original", "thumb", "pages/1", "transcription"])
    expect((await checker.get(`/api/documents/${hash}/${path}`)).status).toBe(
      404,
    );
  for (const q of ["invoice", "nordhaus", "ag"])
    expect(await checker.search(q)).toEqual([]);

  // And nothing of it is left on disk.
  for (const path of [
    `objects/${hash}.pdf`,
    `about/${hash}`,
    `derived/${hash}`,
  ])
    expect(await Bun.file(join(library, path)).exists()).toBe(false);
});

test("Delete needs the whole hash of a Document in the Library", async () => {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, { filename: "a.png", content: PIXEL });
  });
  const owner = await open(writer);

  for (const ref of [hash.slice(0, 12), "0".repeat(64)]) {
    const res = await owner.send("DELETE", `/api/documents/${ref}`);
    expect(res.status).toBe(404);
  }
  expect((await (await open(reader)).documents()).map((d) => d.hash)).toEqual([
    hash,
  ]);
});

test("deleting requires a session", async () => {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, { filename: "a.png", content: PIXEL });
  });
  zayla = await writer.start(library);

  const res = await fetch(`${zayla.url}/api/documents/${hash}`, {
    method: "DELETE",
  });
  expect(res.status).toBe(401);
  expect((await (await open(reader)).documents()).length).toBe(1);
});

test("a file added again after its Delete is a new Document, not a copy of the old one", async () => {
  let hash = "";
  await libraryWith(async (library) => {
    hash = await writeDocument(library, {
      filename: "shot.png",
      content: PIXEL,
      title: "Old reading",
    });
  });
  const owner = await open(writer);
  await owner.send("DELETE", `/api/documents/${hash}`);

  const [again] = (await (
    await owner.upload([{ name: "new name.png", content: PIXEL }])
  ).json()) as (ApiDocument & { deduped: boolean })[];
  expect(again).toMatchObject({
    hash,
    filename: "new name.png",
    deduped: false,
    title: null,
  });

  const [doc] = await (await open(reader)).documents();
  expect(doc).toMatchObject({ filename: "new name.png", status: "imported" });
});

// ---- Library files ---------------------------------------------------------------

test("a field missing from an older document.yaml reads as its default", async () => {
  const hash = "a".repeat(64);
  await libraryWith(async (library) => {
    await Bun.write(join(library, "objects", `${hash}.pdf`), "%PDF-1.4 old");
    await Bun.write(
      join(library, "about", hash, "document.yaml"),
      "filename: old.pdf\next: pdf\nmime: application/pdf\nbytes: 12\nstatus: imported\nadded_at: 2020-01-01T00:00:00.000Z\n",
    );
  });

  expect(await (await open(reader)).documents()).toEqual([
    expect.objectContaining({
      hash,
      filename: "old.pdf",
      addedAt: "2020-01-01T00:00:00.000Z",
      title: null,
      date: null,
      dateSetByOwner: false,
      people: [],
      keywords: [],
      sender: null,
      readBy: null,
    }),
  ]);
});

test("an Enrichment that named a backend rather than a model is still said to be read by it", async () => {
  const hash = "b".repeat(64);
  await libraryWith(async (library) => {
    await Bun.write(join(library, "objects", `${hash}.pdf`), "%PDF-1.4 old");
    await Bun.write(
      join(library, "about", hash, "document.yaml"),
      [
        "filename: old.pdf",
        "ext: pdf",
        "mime: application/pdf",
        "bytes: 12",
        "status: enriched",
        "added_at: 2020-01-01T00:00:00.000Z",
        "texts:",
        "  EN:",
        "    title: Old letter",
        '    summary: ""',
        "enrichment:",
        "  provider: ollama",
        "",
      ].join("\n"),
    );
  });

  const [doc] = await (await open(reader)).documents();
  expect(doc).toMatchObject({ title: "Old letter", readBy: "ollama" });
});

test("a document.yaml that can't be read leaves that Document out, and the rest open", async () => {
  let kept = "";
  const broken = "c".repeat(64);
  await libraryWith(async (library) => {
    kept = await writeDocument(library, { filename: "a.png", content: PIXEL });
    await Bun.write(
      join(library, "about", broken, "document.yaml"),
      "bytes: [",
    );
  });

  expect((await (await open(reader)).documents()).map((d) => d.hash)).toEqual([
    kept,
  ]);
});

test("a change to one Document leaves every other Document's file as it was", async () => {
  let changed = "";
  let other = "";
  await libraryWith(async (library) => {
    changed = await writeDocument(library, {
      filename: "a.pdf",
      content: "a",
      title: "A",
      date: "2024-01-01",
    });
    other = await writeDocument(library, {
      filename: "b.pdf",
      content: "b",
      title: "B",
      date: "2024-01-02",
    });
  });
  const otherFile = join(library, "about", other, "document.yaml");
  const before = await Bun.file(otherFile).text();

  const owner = await open(writer);
  await owner.send("PATCH", `/api/documents/${changed}`, {
    owner: { date: "2025-01-01" },
  });
  await owner.upload([{ name: "c.png", content: PIXEL }]);
  await zayla?.stop();
  zayla = null;

  expect(await Bun.file(otherFile).text()).toBe(before);
});

test("a Document Deleted while it was being read answers not found, and stays Deleted", async () => {
  // A Provider that, asked to read the Document, first has it Deleted.
  let deleteIt = async () => {};
  const provider = Bun.serve({
    port: 0,
    async fetch(req) {
      const step = stepOf((await req.json()) as ProviderRequest["body"]);
      await deleteIt();
      return completion(reading({ title: { EN: "Invoice" } })[step]);
    },
  });
  try {
    library = await newLibrary();
    cookie = (
      await writeUser(library, {
        username: "owner",
        provider: {
          baseUrl: `http://127.0.0.1:${provider.port}/v1`,
          model: "fake-model",
        },
      })
    ).cookie;
    const hash = await writeDocument(library, {
      filename: "shot.png",
      content: PIXEL,
    });
    const owner = await open(writer);
    deleteIt = async () => {
      await owner.send("DELETE", `/api/documents/${hash}`);
    };

    const res = await owner.send("POST", `/api/documents/${hash}/enrich`);
    expect(res.status).toBe(404);

    expect(await (await open(reader)).documents()).toEqual([]);
    expect(await Bun.file(join(library, "about", hash)).exists()).toBe(false);
  } finally {
    await provider.stop(true);
  }
});
