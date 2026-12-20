import { afterEach, expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import { parse } from "yaml";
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

/** Ask for the session user's Reading languages, as Settings does. */
async function languagesOf(
  zayla: RunningZayla,
  cookie: string,
): Promise<string[]> {
  const res = await fetch(`${zayla.url}/api/reading-languages`, {
    headers: { Cookie: cookie },
  });
  expect(res.status).toBe(200);
  return ((await res.json()) as { languages: string[] }).languages;
}

/** Replace the session user's Reading languages, as Settings does. */
const chooseLanguages = (
  zayla: RunningZayla,
  cookie: string,
  languages: unknown,
) =>
  fetch(`${zayla.url}/api/reading-languages`, {
    method: "PUT",
    headers: { Cookie: cookie, "Content-Type": "application/json" },
    body: JSON.stringify({ languages }),
  });

/** The title and summary this user is shown for the Library's only Document. */
async function shownTo(zayla: RunningZayla, cookie: string) {
  const res = await fetch(`${zayla.url}/api/documents`, {
    headers: { Cookie: cookie },
  });
  const [d] = (await res.json()) as { title: string; summary: string }[];
  return { title: d?.title, summary: d?.summary };
}

/**
 * A Library with one user reading in `readingLanguages`, and one Document
 * written in `languages`, its title and summary in each of `titles`.
 */
async function startWithDocument(
  languages: string[],
  titles: Record<string, string>,
  readingLanguages: string[],
) {
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    readingLanguages,
  });
  const hash = await writeDocument(library, {
    filename: "lease.png",
    content: "a lease",
    languages,
    texts: Object.fromEntries(
      Object.entries(titles).map(([code, title]) => [
        code,
        { title, summary: `${title}.` },
      ]),
    ),
  });
  zayla = await reader.start(library);
  return { zayla, cookie, hash };
}

test("Reading languages require authentication, to read them as much as to choose them", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });
  zayla = await reader.start(library);

  const get = await fetch(`${zayla.url}/api/reading-languages`);
  const put = await fetch(`${zayla.url}/api/reading-languages`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ languages: ["DE"] }),
  });

  expect(get.status).toBe(401);
  expect(put.status).toBe(401);
});

test("a user reads in English until they choose, and their choice is read back in order", async () => {
  library = await newLibrary();
  const { id, cookie } = await writeUser(library, { username: "owner" });
  zayla = await writer.start(library);
  expect(await languagesOf(zayla, cookie)).toEqual(["EN"]);

  const res = await chooseLanguages(zayla, cookie, ["de", "AR", "fr"]);

  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({ languages: ["DE", "AR", "FR"] });
  await zayla.stop();
  zayla = await reader.start(library);
  expect(await languagesOf(zayla, cookie)).toEqual(["DE", "AR", "FR"]);
  const file = parse(
    await Bun.file(join(library, "users", `${id}.yaml`)).text(),
  ) as { reading_languages: string[] };
  expect(file.reading_languages).toEqual(["DE", "AR", "FR"]);
});

test("Reading languages written in the user file are the ones read back", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    readingLanguages: ["AR", "EN"],
  });
  zayla = await reader.start(library);

  expect(await languagesOf(zayla, cookie)).toEqual(["AR", "EN"]);
});

test("Reading languages are 1 to 4 ISO 639-1 codes, none twice, and anything else is refused", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  zayla = await writer.start(library);
  await chooseLanguages(zayla, cookie, ["DE"]);

  for (const refused of [
    [],
    ["EN", "DE", "FR", "AR", "IT"],
    ["XX"],
    ["English"],
    ["DE", "de"],
    [7],
    "DE",
    null,
  ]) {
    const res = await chooseLanguages(zayla, cookie, refused);
    expect(res.status).toBe(400);
    expect(await res.json()).toMatchObject({ error: expect.any(String) });
  }
  // Nothing refused replaced the list.
  expect(await languagesOf(zayla, cookie)).toEqual(["DE"]);
});

test("each user's Reading languages are their own", async () => {
  library = await newLibrary();
  const ada = (await writeUser(library, { username: "ada" })).cookie;
  const ben = (await writeUser(library, { username: "ben" })).cookie;
  zayla = await writer.start(library);

  await chooseLanguages(zayla, ada, ["AR"]);

  expect(await languagesOf(zayla, ada)).toEqual(["AR"]);
  expect(await languagesOf(zayla, ben)).toEqual(["EN"]);
});

test("a Document is read in the Reading languages of the user who asked, named in the prompt", async () => {
  provider = startFakeProvider({
    reply: reading({
      title: { DE: "Rechnung", AR: "فاتورة" },
      summary: { DE: "Eine Rechnung.", AR: "فاتورة كهرباء." },
      languages: ["DE"],
    }),
  });
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    readingLanguages: ["DE", "AR"],
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  });
  const hash = await writeDocument(library, {
    filename: "invoice.png",
    content: "an invoice",
  });
  zayla = await writer.start(library);

  const res = await fetch(`${zayla.url}/api/documents/${hash}/enrich`, {
    method: "POST",
    headers: { Cookie: cookie },
  });

  expect(res.status).toBe(200);
  const system = String(provider.requests[0]?.body.messages?.[0]?.content);
  expect(system).toContain("German");
  expect(system).toContain("Arabic");
  expect(await res.json()).toMatchObject({
    title: "Rechnung",
    summary: "Eine Rechnung.",
  });

  await zayla.stop();
  zayla = await reader.start(library);
  expect(await shownTo(zayla, cookie)).toEqual({
    title: "Rechnung",
    summary: "Eine Rechnung.",
  });
});

test("a Document is shown in its own language when that is one of the user's", async () => {
  const { zayla, cookie } = await startWithDocument(
    ["DE"],
    { EN: "Lease", DE: "Mietvertrag" },
    ["EN", "DE"],
  );

  expect(await shownTo(zayla, cookie)).toEqual({
    title: "Mietvertrag",
    summary: "Mietvertrag.",
  });
});

test("a Document in a language the user doesn't read is shown in the first of theirs it has", async () => {
  const { zayla, cookie } = await startWithDocument(
    ["IT"],
    { EN: "Lease", DE: "Mietvertrag" },
    ["FR", "DE", "EN"],
  );

  expect(await shownTo(zayla, cookie)).toEqual({
    title: "Mietvertrag",
    summary: "Mietvertrag.",
  });
});

test("a Document's own language without a title written in it falls to the user's first", async () => {
  const { zayla, cookie } = await startWithDocument(["DE"], { EN: "Lease" }, [
    "DE",
    "EN",
  ]);

  expect(await shownTo(zayla, cookie)).toEqual({
    title: "Lease",
    summary: "Lease.",
  });
});

test("a Document written in none of the user's languages is shown with whatever title it has", async () => {
  const { zayla, cookie } = await startWithDocument(
    ["DE"],
    { DE: "Mietvertrag" },
    ["FR"],
  );

  expect(await shownTo(zayla, cookie)).toEqual({
    title: "Mietvertrag",
    summary: "Mietvertrag.",
  });
});

test("two users of one Library see one Document each in their own language", async () => {
  library = await newLibrary();
  const ada = (
    await writeUser(library, { username: "ada", readingLanguages: ["EN"] })
  ).cookie;
  const ben = (
    await writeUser(library, { username: "ben", readingLanguages: ["AR"] })
  ).cookie;
  await writeDocument(library, {
    filename: "lease.png",
    content: "a lease",
    languages: ["IT"],
    texts: { EN: { title: "Lease" }, AR: { title: "عقد إيجار" } },
  });
  zayla = await reader.start(library);

  expect((await shownTo(zayla, ada)).title).toBe("Lease");
  expect((await shownTo(zayla, ben)).title).toBe("عقد إيجار");
});

test("removing a Reading language discards nothing: search still finds what was written in it", async () => {
  const { zayla, cookie, hash } = await startWithDocument(
    ["DE"],
    { EN: "Lease", FR: "Bail de location" },
    ["EN"],
  );
  const found = async (query: string) => {
    const res = await fetch(
      `${zayla.url}/api/search?q=${encodeURIComponent(query)}`,
      { headers: { Cookie: cookie } },
    );
    expect(res.status).toBe(200);
    return ((await res.json()) as { hash: string }[]).map((h) => h.hash);
  };

  expect(await found("bail")).toEqual([hash]);
  expect(await found("location")).toEqual([hash]);
  // And taking the language back shows it again, with nothing read anew.
  await chooseLanguages(zayla, cookie, ["FR"]);
  expect((await shownTo(zayla, cookie)).title).toBe("Bail de location");
});
