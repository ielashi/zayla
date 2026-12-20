import { afterEach, expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import { type ApiSearchHit, type Browser, browser } from "./archive.ts";
import { type RunningZayla, reader, writer } from "./backend.ts";
import {
  type DocumentSeed,
  newLibrary,
  writeDocument,
  writeUser,
} from "./library.ts";
import { reading, startFakeProvider } from "./provider.ts";

let zayla: RunningZayla | null = null;
let library = "";

afterEach(async () => {
  await zayla?.stop();
  zayla = null;
  await rm(library, { recursive: true, force: true });
});

/**
 * A Library holding these Documents, filed in order a few milliseconds apart,
 * each a different file; the server reading it, and a browser signed in.
 */
async function libraryOf(
  docs: Omit<DocumentSeed, "content" | "filename">[],
  options: { readingLanguages?: string[]; filenames?: string[] } = {},
): Promise<{ owner: Browser; hashes: string[]; cookie: string }> {
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    readingLanguages: options.readingLanguages,
  });
  const hashes: string[] = [];
  for (const [n, doc] of docs.entries()) {
    hashes.push(
      await writeDocument(library, {
        filename: options.filenames?.[n] ?? `scan-${n}.pdf`,
        content: `document ${n}`,
        ...doc,
      }),
    );
    await Bun.sleep(3);
  }
  zayla = await reader.start(library);
  return { owner: browser(zayla, cookie), hashes, cookie };
}

// Typed to take `hashes[n]` on the expected side as it comes.
const found = async (
  owner: Browser,
  query: string,
): Promise<(string | undefined)[]> =>
  (await owner.search(query)).map((h) => h.hash);

/** The hits as [hash, tier] pairs, typed as `found` is. */
const ranked = (hits: ApiSearchHit[]): [string | undefined, number][] =>
  hits.map((h) => [h.hash, h.tier]);

/** The passages a snippet marks, as text. */
const marked = (hit: ApiSearchHit | undefined) =>
  hit?.snippet?.marks.map(([from, to]) => hit.snippet?.text.slice(from, to));

test("a word only the Transcription holds finds the Document", async () => {
  const { owner, hashes } = await libraryOf([
    {
      title: "Invoice",
      transcription: "Rechnung der Hausverwaltung Nordhaus AG",
    },
    { title: "Lease" },
  ]);

  expect(await found(owner, "nordhaus")).toEqual([hashes[0]]);
});

test("a query's terms may each match somewhere different, but all must match", async () => {
  const { owner, hashes } = await libraryOf([
    {
      title: "Mietvertrag",
      keywords: ["birkental"],
      transcription: "Vermieterin: Nordhaus AG",
    },
    { title: "Mietvertrag" },
  ]);

  expect(await found(owner, "mietvertrag birkental nordhaus")).toEqual([
    hashes[0],
  ]);
  expect(await found(owner, "mietvertrag bergstädt")).toEqual([]);
});

test("a term shorter than three letters still matches", async () => {
  const { owner, hashes } = await libraryOf([
    { title: "Invoice", transcription: "Nordhaus AG, Birkental" },
    { title: "Invoice", transcription: "Nordhaus GmbH" },
  ]);

  expect(await found(owner, "ag")).toEqual([hashes[0]]);
  expect(await found(owner, "nordhaus ag")).toEqual([hashes[0]]);
});

test("terms match by substring, ignoring case and accents on both sides", async () => {
  const { owner, hashes } = await libraryOf([
    {
      title: "NORDVITA Premium Invoice",
      transcription: "Veranlagungsverfügung Kanton Bergstädt",
    },
  ]);

  for (const q of [
    "nordvita",
    "NORDVITA",
    "verfugung",
    "VERANLAGUNG",
    "bergstadt",
    "Bergstädt",
    "  nordvita   bergstädt ",
  ])
    expect(await found(owner, q)).toEqual([hashes[0]]);
});

test("an empty query finds nothing, and so does a missing one", async () => {
  const { owner } = await libraryOf([{ title: "Invoice" }]);

  expect(await owner.search("")).toEqual([]);
  expect(await owner.search("   ")).toEqual([]);
  expect(await owner.json<unknown[]>("/api/search")).toEqual([]);
});

test("a Document not yet read is found by its filename", async () => {
  const { owner, hashes } = await libraryOf([{}, { title: "Invoice" }], {
    filenames: ["unread-scan.png", "invoice.pdf"],
  });

  expect(await found(owner, "unread")).toEqual([hashes[0]]);
});

test("everything a Document was read as finds it: summary, keywords, parties and people", async () => {
  const { owner, hashes } = await libraryOf([
    {
      texts: { EN: { title: "Letter", summary: "About the Kaution" } },
      keywords: ["Birkental"],
      sender: { organization: "Stadtwerke Porto", person: "Hans Müller" },
      receiver: { person: "Jane Doe" },
      people: ["Erika Muster"],
    },
    { title: "Unrelated" },
  ]);

  for (const q of [
    "kaution",
    "birkental",
    "stadtwerke",
    "muller",
    "jane",
    "erika",
  ])
    expect(await found(owner, q)).toEqual([hashes[0]]);
});

test("a title in a language the reader doesn't read still finds the Document", async () => {
  const { owner, hashes } = await libraryOf(
    [
      {
        texts: {
          EN: { title: "Lease" },
          FR: { title: "Bail de location" },
        },
      },
    ],
    { readingLanguages: ["EN"] },
  );

  expect(await found(owner, "bail")).toEqual([hashes[0]]);
  expect(await found(owner, "location")).toEqual([hashes[0]]);
});

test("a Document found only through its Transcription shows the passage that matched", async () => {
  const filler = "Sehr geehrte Damen und Herren, ".repeat(20);
  const { owner, hashes } = await libraryOf([
    {
      title: "Rent increase",
      transcription: `${filler}Ihre Vermieterin, die Nordhaus AG in Bergstädt,\n\nteilt mit: ${filler}`,
    },
    {
      texts: {
        EN: { title: "Rent increase", summary: "From Nordhaus, Bergstädt" },
      },
    },
  ]);
  const [bodyOnly, inReading] = hashes;

  const hits = await owner.search("rent bergstadt nordhaus");
  const body = hits.find((h) => h.hash === bodyOnly);
  expect(body?.tier).toBe(3);
  expect(body?.snippet?.text).toContain(
    "die Nordhaus AG in Bergstädt, teilt mit",
  );
  expect(body?.snippet?.text.length).toBeLessThan(200);
  // Every term the snippet holds is marked, as the Transcription spells it.
  expect(marked(body)).toEqual(["Nordhaus", "Bergstädt"]);

  expect(hits.find((h) => h.hash === inReading)?.snippet).toBe(null);
});

test("a snippet keeps its match even inside a word longer than the snippet", async () => {
  const compound = `Grundstücks${"verwaltungs".repeat(12)}gesellschaft`;
  const { owner } = await libraryOf([
    {
      title: "Letter",
      transcription: `Sehr geehrte Damen und Herren, die ${compound} teilt mit`,
    },
  ]);

  const [hit] = await owner.search("gesellschaft");
  expect(marked(hit)).toEqual(["gesellschaft"]);
});

// ---- Best match --------------------------------------------------------------

test("Best match ranks by where the terms were found, then newest first", async () => {
  const { owner, hashes } = await libraryOf([
    // only in the Transcription, and the newest of all
    {
      title: "Insurance",
      date: "2026-05-01",
      transcription: "deductible against tax",
    },
    // on the card, oldest
    { title: "Tax Assessment 2020", date: "2021-03-01" },
    // elsewhere in the reading
    {
      texts: { EN: { title: "Payslip", summary: "Tax withheld" } },
      date: "2025-01-31",
    },
    // on the card, undated
    { title: "Tax return draft" },
    // on the card, as the sender
    {
      title: "Assessment",
      date: "2023-03-01",
      sender: { organization: "Tax Office" },
    },
  ]);
  const [body, oldCard, rest, undatedCard, senderCard] = hashes;

  expect(ranked(await owner.search("tax"))).toEqual([
    [senderCard, 1],
    [oldCard, 1],
    [undatedCard, 1],
    [rest, 2],
    [body, 3],
  ]);
});

test("a Document ranks by its weakest term, so one term found only in the body pulls it down", async () => {
  const { owner, hashes } = await libraryOf([
    {
      title: "Tax Assessment",
      keywords: ["birkental"],
      transcription: "Steuerverwaltung",
    },
    {
      texts: { EN: { title: "Tax Assessment", summary: "steuerverwaltung" } },
      keywords: ["birkental"],
    },
  ]);

  expect(ranked(await owner.search("tax steuerverwaltung"))).toEqual([
    [hashes[1], 2],
    [hashes[0], 3],
  ]);
});

test("Best match ranks by the date the owner set, not the one the Enrichment read", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const older = await writeDocument(library, {
    filename: "a.pdf",
    content: "a",
    title: "Tax letter",
    date: "2020-01-01",
  });
  const newer = await writeDocument(library, {
    filename: "b.pdf",
    content: "b",
    title: "Tax letter",
    date: "2024-01-01",
  });
  zayla = await writer.start(library);
  await browser(zayla, cookie).send("PATCH", `/api/documents/${older}`, {
    owner: { date: "2025-06-01" },
  });
  await zayla.stop();
  zayla = await reader.start(library);

  expect(await found(browser(zayla, cookie), "tax")).toEqual([older, newer]);
});

// ---- the six sort orders -----------------------------------------------------------

test("the Documents carry what each of the six sort orders sorts by", async () => {
  // The gallery sorts the Documents it is given: Best match in the order search
  // answers; Newest and Oldest by `date`; Recently added by `addedAt`; Name by
  // the title, or the filename until there is one; Size by `bytes`.
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const seeds: DocumentSeed[] = [
    {
      filename: "zeta.pdf",
      content: "x".repeat(30),
      title: "Tax: alpha",
      date: "2023-05-01",
    },
    { filename: "beta-scan.png", content: "x".repeat(10) },
    {
      filename: "gamma.pdf",
      content: "x".repeat(20),
      title: "Mail about tax",
      date: "2021-02-03",
    },
  ];
  const hashes: string[] = [];
  for (const seed of seeds) {
    hashes.push(await writeDocument(library, seed));
    await Bun.sleep(5);
  }
  const [alpha = "", beta = "", gamma = ""] = hashes;
  zayla = await writer.start(library);
  // An Owner's date is the date the sorts go by.
  await browser(zayla, cookie).send("PATCH", `/api/documents/${gamma}`, {
    owner: { date: "2024-12-24" },
  });
  await zayla.stop();
  zayla = await reader.start(library);
  const owner = browser(zayla, cookie);

  const docs = await owner.documents();
  // Listed most recently added first, each with a time it was added.
  expect(docs.map((d) => d.hash)).toEqual([gamma, beta, alpha]);
  const added = docs.map((d) => d.addedAt);
  expect([...added].sort().reverse()).toEqual(added);
  for (const at of added) expect(at).toMatch(/^\d{4}-\d\d-\d\dT/);

  const by = Object.fromEntries(
    docs.map((d) => [
      d.hash,
      { date: d.date, title: d.title, filename: d.filename, bytes: d.bytes },
    ]),
  );
  expect(by).toEqual({
    [alpha ?? ""]: {
      date: "2023-05-01",
      title: "Tax: alpha",
      filename: "zeta.pdf",
      bytes: 30,
    },
    [beta ?? ""]: {
      date: null,
      title: null,
      filename: "beta-scan.png",
      bytes: 10,
    },
    [gamma ?? ""]: {
      date: "2024-12-24",
      title: "Mail about tax",
      filename: "gamma.pdf",
      bytes: 20,
    },
  });

  // Best match is search's own order, newest first by the Owner's date.
  expect(ranked(await owner.search("tax"))).toEqual([
    [gamma, 1],
    [alpha, 1],
  ]);
});

// ---- a Derived index -----------------------------------------------------------

test("the search index is Derived: deleted, it is rebuilt and finds and ranks the same", async () => {
  const { owner, hashes, cookie } = await libraryOf([
    { title: "Tax Assessment", date: "2024-01-01" },
    { title: "Letter", transcription: "about tax" },
  ]);
  const before = await owner.search("tax");
  expect(ranked(before)).toEqual([
    [hashes[0], 1],
    [hashes[1], 3],
  ]);
  await zayla?.stop();

  await rm(join(library, "derived"), { recursive: true, force: true });
  zayla = await reader.start(library);

  expect(await browser(zayla, cookie).search("tax")).toEqual(before);
});

test("a Document whose file changed while no server ran is found by what its file says", async () => {
  const { owner, hashes, cookie } = await libraryOf([
    { title: "Invoice", transcription: "Nordhaus AG" },
  ]);
  const [hash = ""] = hashes;
  expect(await found(owner, "nordhaus")).toEqual([hash]);
  await zayla?.stop();

  await Bun.write(
    join(library, "about", hash, "transcription.txt"),
    "Lindenhof AG",
  );
  const file = join(library, "about", hash, "document.yaml");
  await Bun.write(
    file,
    (await Bun.file(file).text()).replace("Invoice", "Receipt"),
  );
  zayla = await reader.start(library);
  const after = browser(zayla, cookie);

  expect(await found(after, "lindenhof")).toEqual([hash]);
  expect(await found(after, "receipt")).toEqual([hash]);
  expect(await found(after, "nordhaus")).toEqual([]);
  expect(await found(after, "invoice")).toEqual([]);
});

test("a Document filed while no server ran is found, and one removed is not", async () => {
  const { owner, hashes, cookie } = await libraryOf([{ title: "Invoice" }]);
  expect(await found(owner, "invoice")).toEqual([hashes[0]]);
  await zayla?.stop();

  await rm(join(library, "about", hashes[0] ?? ""), { recursive: true });
  const added = await writeDocument(library, {
    filename: "b.pdf",
    content: "b",
    title: "Invoice again",
  });
  zayla = await reader.start(library);

  expect(await found(browser(zayla, cookie), "invoice")).toEqual([added]);
});

test("reading a Document again replaces what it can be found by", async () => {
  const provider = startFakeProvider({
    reply: reading({
      title: { EN: "Invoice" },
      transcription: "Lindenhof AG",
    }),
  });
  try {
    library = await newLibrary();
    const { cookie } = await writeUser(library, {
      username: "owner",
      provider: { baseUrl: provider.baseUrl, model: "fake-model" },
    });
    const hash = await writeDocument(library, {
      filename: "invoice.png",
      content: "an invoice",
      title: "Invoice",
      transcription: "Nordhaus AG",
    });
    zayla = await writer.start(library);
    const read = await browser(zayla, cookie).send(
      "POST",
      `/api/documents/${hash}/enrich`,
    );
    expect(read.status).toBe(200);
    await zayla.stop();
    zayla = await reader.start(library);

    const owner = browser(zayla, cookie);
    expect(await found(owner, "lindenhof")).toEqual([hash]);
    expect(await found(owner, "nordhaus")).toEqual([]);
  } finally {
    await provider.stop();
  }
});

test("searching requires a session", async () => {
  await libraryOf([{ title: "Invoice" }]);

  const res = await fetch(`${zayla?.url}/api/search?q=invoice`);
  expect(res.status).toBe(401);
});
