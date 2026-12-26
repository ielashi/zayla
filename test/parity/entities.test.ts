import { expect, test } from "bun:test";
import { readdir } from "node:fs/promises";
import { join } from "node:path";
import {
  type ApiBrowse,
  type Browser,
  browser,
  type Naming,
  readYaml,
} from "./archive.ts";
import { type Backend, type RunningZayla, reader, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import {
  type DocumentSeed,
  newLibrary,
  writeDocument,
  writeNaming,
  writeUser,
} from "./library.ts";

let zayla: RunningZayla | null = null;
let library = "";
let cookie = "";

putAwayAfterEach(() => [zayla, library]);

/** What a reading of one Document says about who it involves. */
type Reading = Pick<DocumentSeed, "sender" | "receiver" | "people" | "date">;

/**
 * A Library with one signed-in user and a read Document per reading, with
 * `naming` written as its `naming.yaml` when given. Returns the hashes.
 */
async function libraryOf(
  readings: Reading[],
  naming?: Parameters<typeof writeNaming>[1],
): Promise<string[]> {
  library = await newLibrary();
  cookie = (await writeUser(library, { username: "owner" })).cookie;
  if (naming) await writeNaming(library, naming);
  const hashes: string[] = [];
  for (const [n, reading] of readings.entries())
    hashes.push(
      await writeDocument(library, {
        filename: `letter-${n}.pdf`,
        content: `letter ${n}`,
        title: `Letter ${n}`,
        ...reading,
      }),
    );
  return hashes;
}

/** Start `backend`'s server over the Library, stopping any other first, and sign in. */
async function open(backend: Backend): Promise<Browser> {
  await zayla?.stop();
  zayla = await backend.start(library);
  return browser(zayla, cookie);
}

const orgNamed = (view: ApiBrowse, name: string) =>
  view.organizations.find((o) => o.displayName === name)?.id ?? 0;
const personNamed = (view: ApiBrowse, name: string) =>
  [...view.people, ...view.organizations.flatMap((o) => o.people)].find(
    (p) => p.displayName === name,
  )?.id ?? 0;
const peopleIn = (view: ApiBrowse) => view.people.map((p) => p.displayName);

const naming = () => readYaml<Naming>(library, "naming.yaml");

// ---- browsing -------------------------------------------------------------------

test("each Document is counted once however many parts a name played in it", async () => {
  await libraryOf([
    {
      sender: { organization: "Stadt Porto", person: "Jordan Okafor" },
      receiver: { organization: "Stadt Porto", person: "Jordan Okafor" },
      people: ["Jordan Okafor"],
    },
    { sender: { organization: "Stadt Porto" } },
  ]);

  const view = await (await open(reader)).browse();
  expect(view.organizations.map((o) => [o.displayName, o.documents])).toEqual([
    ["Stadt Porto", 2],
  ]);
  expect(
    view.organizations[0]?.people.map((p) => [p.displayName, p.documents]),
  ).toEqual([["Jordan Okafor", 1]]);
});

test("a Person is listed under each Organization they appeared for, and on their own only with none", async () => {
  await libraryOf([
    { sender: { organization: "Stadt Porto", person: "M. Schmidt" } },
    { sender: { organization: "Region Osaka", person: "M. Schmidt" } },
    { people: ["Jana Okafor"] },
  ]);

  const view = await (await open(reader)).browse();
  expect(
    view.organizations.map((o) => [
      o.displayName,
      o.people.map((p) => [p.displayName, p.documents]),
    ]),
  ).toEqual([
    ["Region Osaka", [["M. Schmidt", 2]]],
    ["Stadt Porto", [["M. Schmidt", 2]]],
  ]);
  const ids = view.organizations.flatMap((o) => o.people.map((p) => p.id));
  expect(new Set(ids).size).toBe(1);
  expect(peopleIn(view)).toEqual(["Jana Okafor"]);
});

test("the lists put the names with the most Documents first, then by name ignoring case and accents", async () => {
  await libraryOf([
    { people: ["émile Zola"] },
    { people: ["Bea Arthur"] },
    { people: ["Cid Moreau", "Bea Arthur"] },
    { people: ["Edda Göring"] },
  ]);

  const view = await (await open(reader)).browse();
  expect(view.people.map((p) => [p.displayName, p.documents])).toEqual([
    ["Bea Arthur", 2],
    ["Cid Moreau", 1],
    ["Edda Göring", 1],
    ["émile Zola", 1],
  ]);
});

test("shortcuts lead to the five names with the most Documents, from the first Document on", async () => {
  await libraryOf([
    { sender: { organization: "Stadt Porto" } },
    { sender: { organization: "Stadt Porto" }, people: ["Ann Lee"] },
    { sender: { organization: "Region Osaka" }, people: ["Bo Chen"] },
    { people: ["Cy Diaz", "Di Eng", "Ed Fox"] },
  ]);

  const view = await (await open(reader)).browse();
  expect(view.shortcuts).toHaveLength(5);
  expect(view.shortcuts[0]).toEqual({
    id: orgNamed(view, "Stadt Porto"),
    displayName: "Stadt Porto",
    documents: 2,
    path: `/organizations/${orgNamed(view, "Stadt Porto")}`,
  });
  const ann = view.shortcuts.find((s) => s.displayName === "Ann Lee");
  if (ann) expect(ann.path).toBe(`/people/${ann.id}`);
});

test("spellings differing only in case, punctuation or accents are one name", async () => {
  await libraryOf([
    { people: ["Jürgen Müller"] },
    { people: ["JURGEN MULLER"] },
    { people: ["Jürgen  Müller."] },
  ]);

  const view = await (await open(reader)).browse();
  expect(view.people.map((p) => [p.displayName, p.documents])).toEqual([
    ["Jürgen Müller", 3],
  ]);
});

test("a Person and an Organization of the same name are two names", async () => {
  await libraryOf([
    { sender: { organization: "Morgan Stanley" } },
    { people: ["Morgan Stanley"] },
  ]);

  const view = await (await open(reader)).browse();
  expect(view.organizations.map((o) => o.displayName)).toEqual([
    "Morgan Stanley",
  ]);
  expect(peopleIn(view)).toEqual(["Morgan Stanley"]);
  expect(view.duplicates).toEqual([]);
});

test("a field naming two signatories gives two People, and a placeholder gives none", async () => {
  await libraryOf([
    { sender: { person: "Anna Berg and Carl Dahl" }, people: ["unknown"] },
  ]);

  const view = await (await open(reader)).browse();
  expect([...peopleIn(view)].sort()).toEqual(["Anna Berg", "Carl Dahl"]);
});

test("names that look like one name are put to the owner as a question, on the lists and on each page", async () => {
  await libraryOf([
    { people: ["Jordan Okafor"] },
    { people: ["Jordan Okafor"] },
    { people: ["J. Okafor"] },
    { people: ["Ada Okafor"] },
    { sender: { organization: "Stadt Porto" } },
  ]);
  const owner = await open(reader);

  const view = await owner.browse();
  const jordan = personNamed(view, "Jordan Okafor");
  const initial = personNamed(view, "J. Okafor");
  expect(view.duplicates).toEqual([
    {
      kind: "person",
      entities: [
        { id: jordan, displayName: "Jordan Okafor", documents: 2 },
        { id: initial, displayName: "J. Okafor", documents: 1 },
      ],
    },
  ]);
  expect((await owner.entity(jordan)).suspected).toEqual([
    { id: initial, displayName: "J. Okafor", documents: 1 },
  ]);
  expect((await owner.entity(initial)).suspected).toEqual([
    { id: jordan, displayName: "Jordan Okafor", documents: 2 },
  ]);
  expect((await owner.entity(orgNamed(view, "Stadt Porto"))).suspected).toEqual(
    [],
  );
});

test("a name whose last Document is Deleted is no longer listed, but its spellings are kept", async () => {
  const [hash = ""] = await libraryOf([
    { sender: { organization: "Stadt Porto", person: "M. Schmidt" } },
  ]);
  const owner = await open(writer);
  expect((await owner.browse()).organizations).toHaveLength(1);

  await owner.send("DELETE", `/api/documents/${hash}`);

  const view = await (await open(reader)).browse();
  expect(view.organizations).toEqual([]);
  expect(view.people).toEqual([]);
  expect((await naming())?.organizations.map((o) => o.name)).toEqual([
    "Stadt Porto",
  ]);
});

test("browsing requires a session", async () => {
  await libraryOf([{ sender: { organization: "Stadt Porto" } }]);
  await open(reader);

  for (const path of ["/api/entities", "/api/entities/1"]) {
    const res = await fetch(`${zayla?.url}${path}`);
    expect(res.status).toBe(401);
  }
});

// ---- one entity ------------------------------------------------------------------

test("an entity's page carries its kind, count, spellings and what a Person appeared for", async () => {
  await libraryOf([
    { sender: { organization: "Stadt Porto", person: "M. Schmidt" } },
    { sender: { organization: "Stadt Porto" } },
  ]);
  const owner = await open(reader);
  const view = await owner.browse();
  const stadt = orgNamed(view, "Stadt Porto");
  const schmidt = personNamed(view, "M. Schmidt");

  expect(await owner.entity(stadt)).toEqual({
    id: stadt,
    kind: "organization",
    displayName: "Stadt Porto",
    documents: 2,
    variants: ["Stadt Porto"],
    affiliations: [],
    mergedNames: [],
    suspected: [],
    roles: [{ role: "sender", hashes: expect.any(Array) }],
  });
  expect(await owner.entity(schmidt)).toMatchObject({
    kind: "person",
    documents: 1,
    affiliations: [{ id: stadt, displayName: "Stadt Porto" }],
  });
});

test("an entity's page groups its Documents by the part it played, each Document once", async () => {
  const [a = "", b = "", c = "", d = "", e = ""] = await libraryOf([
    { sender: { organization: "Stadt Porto" } },
    { sender: { organization: "Stadt Porto" } },
    { receiver: { organization: "Stadt Porto" } },
    { people: ["Jordan Okafor"] },
    {
      sender: { organization: "Region Osaka" },
      people: ["Jordan Okafor"],
      receiver: { organization: "Stadt Porto" },
    },
  ]);
  const owner = await open(reader);
  const view = await owner.browse();

  const sorted = (roles: { role: string; hashes: string[] }[]) =>
    roles.map(({ role, hashes }) => ({ role, hashes: [...hashes].sort() }));
  expect(
    sorted((await owner.entity(orgNamed(view, "Stadt Porto"))).roles),
  ).toEqual([
    { role: "sender", hashes: [a, b].sort() },
    { role: "receiver", hashes: [c, e].sort() },
  ]);
  // A part the entity never played is absent rather than empty.
  expect(
    sorted((await owner.entity(personNamed(view, "Jordan Okafor"))).roles),
  ).toEqual([{ role: "mentioned", hashes: [d, e].sort() }]);
});

test("a Document a name both sent and received is under the more prominent part", async () => {
  const [hash = ""] = await libraryOf([
    {
      sender: { organization: "Stadt Porto" },
      receiver: { organization: "Stadt Porto" },
    },
  ]);
  const owner = await open(reader);
  const stadt = orgNamed(await owner.browse(), "Stadt Porto");

  expect((await owner.entity(stadt)).roles).toEqual([
    { role: "sender", hashes: [hash] },
  ]);
});

test("an id that is nobody's, or no id at all, has no page", async () => {
  await libraryOf([{ sender: { organization: "Stadt Porto" } }]);
  const owner = await open(reader);

  for (const id of ["9999", "0", "acme", "01"]) {
    const res = await owner.get(`/api/entities/${id}`);
    expect(res.status).toBe(404);
  }
});

test("an entity's address serves the application shell, and an address that is no entity's is not found", async () => {
  await libraryOf([
    { sender: { organization: "Stadt Porto", person: "M. Schmidt" } },
  ]);
  const owner = await open(reader);
  const view = await owner.browse();
  const org = orgNamed(view, "Stadt Porto");
  const person = personNamed(view, "M. Schmidt");
  const shell = await (await fetch(`${zayla?.url}/`)).text();

  for (const path of [`/organizations/${org}`, `/people/${person}`]) {
    const res = await owner.get(path);
    expect(res.status).toBe(200);
    expect(res.headers.get("Content-Type")).toContain("text/html");
    expect(await res.text()).toBe(shell);
  }
  for (const path of [
    "/organizations/9999",
    `/people/${org}`,
    `/organizations/${person}`,
    "/organizations/acme",
  ]) {
    const res = await owner.get(path);
    expect(res.status).toBe(404);
    expect(await res.text()).toContain("nothing at this address");
  }
});

test("without a session, every entity's address is the same shell, so none can be probed", async () => {
  await libraryOf([{ sender: { organization: "Stadt Porto" } }]);
  const owner = await open(reader);
  const held = orgNamed(await owner.browse(), "Stadt Porto");
  const shell = await (await fetch(`${zayla?.url}/`)).text();

  for (const path of [`/organizations/${held}`, "/organizations/9999"]) {
    const res = await fetch(`${zayla?.url}${path}`);
    expect(res.status).toBe(200);
    expect(await res.text()).toBe(shell);
  }
  expect((await fetch(`${zayla?.url}/organizations/acme`)).status).toBe(404);
});

// ---- naming.yaml --------------------------------------------------------------------

test("names are read from naming.yaml with the ids and display names it gives", async () => {
  await libraryOf([{ people: ["Jane Doe"] }, { people: ["J. Doe"] }], {
    people: [
      {
        id: 7,
        name: "Dr. Jane Doe",
        variants: ["Jane Doe", "J. Doe", "Dr. Jane Doe"],
      },
    ],
  });

  const owner = await open(reader);
  const view = await owner.browse();
  expect(view.people).toEqual([
    { id: 7, displayName: "Dr. Jane Doe", documents: 2 },
  ]);
  expect((await owner.entity(7)).variants).toEqual([
    "Jane Doe",
    "J. Doe",
    "Dr. Jane Doe",
  ]);
});

test("a spelling first seen when the Library opens is written to naming.yaml, keeping its id from then on", async () => {
  await libraryOf([
    { sender: { organization: "Stadt Porto", person: "M. Schmidt" } },
  ]);
  const first = await (await open(writer)).browse();
  await zayla?.stop();
  zayla = null;

  const written = await naming();
  expect(written?.organizations).toEqual([
    {
      id: orgNamed(first, "Stadt Porto"),
      name: "Stadt Porto",
      variants: ["Stadt Porto"],
    },
  ]);
  expect(written?.people).toEqual([
    {
      id: personNamed(first, "M. Schmidt"),
      name: "M. Schmidt",
      variants: ["M. Schmidt"],
    },
  ]);
  expect(written?.merges).toEqual([]);
  expect(written?.next_id).toBeGreaterThan(
    Math.max(orgNamed(first, "Stadt Porto"), personNamed(first, "M. Schmidt")),
  );

  const again = await (await open(reader)).browse();
  expect(orgNamed(again, "Stadt Porto")).toBe(orgNamed(first, "Stadt Porto"));
  expect(personNamed(again, "M. Schmidt")).toBe(
    personNamed(first, "M. Schmidt"),
  );
});

test("a naming.yaml with every spelling already in it is left as it was", async () => {
  await libraryOf([{ people: ["Jane Doe"] }], {
    people: [{ id: 1, name: "Jane Doe" }],
  });
  const before = await Bun.file(join(library, "naming.yaml")).text();

  await (await open(writer)).browse();
  await zayla?.stop();
  zayla = null;

  expect(await Bun.file(join(library, "naming.yaml")).text()).toBe(before);
});

// ---- merging --------------------------------------------------------------------------

/** Two spellings of one Organization: the Foundation in two Documents, the Stiftung in one. */
const ACME: Reading[] = [
  { sender: { organization: "Acme Foundation" } },
  { sender: { organization: "Acme Foundation" } },
  { sender: { organization: "Acme Stiftung" } },
];

test("a Merge puts two names behind the more frequent one, and is recorded in naming.yaml", async () => {
  await libraryOf(ACME);
  const owner = await open(writer);
  const before = await owner.browse();
  const foundation = orgNamed(before, "Acme Foundation");
  const stiftung = orgNamed(before, "Acme Stiftung");

  const res = await owner.send("POST", "/api/merges", {
    a: stiftung,
    b: foundation,
  });
  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({
    survivor: { id: foundation, displayName: "Acme Foundation", documents: 3 },
    absorbed: { id: stiftung, displayName: "Acme Stiftung" },
  });

  const checker = await open(reader);
  const after = await checker.browse();
  expect(
    after.organizations.map((o) => [o.id, o.displayName, o.documents]),
  ).toEqual([[foundation, "Acme Foundation", 3]]);
  const page = await checker.entity(foundation);
  expect(page.mergedNames).toEqual([
    { id: stiftung, displayName: "Acme Stiftung" },
  ]);
  expect(page.variants).toEqual(["Acme Foundation", "Acme Stiftung"]);
  // The absorbed name's own address answers with the page that answers for it.
  expect((await checker.entity(stiftung)).id).toBe(foundation);

  // A statement about naming: both names stay, and one answers to the other.
  const file = await naming();
  expect(file?.organizations.map((o) => o.id).sort()).toEqual(
    [foundation, stiftung].sort(),
  );
  expect(file?.merges).toEqual([{ absorbed: stiftung, survivor: foundation }]);
});

test("a Merge shows the name the owner chose, and records the choice", async () => {
  await libraryOf(ACME);
  const owner = await open(writer);
  const before = await owner.browse();
  const foundation = orgNamed(before, "Acme Foundation");
  const stiftung = orgNamed(before, "Acme Stiftung");

  const res = await owner.send("POST", "/api/merges", {
    a: foundation,
    b: stiftung,
    displayName: "  Acme  ",
  });
  expect(res.status).toBe(200);
  expect(
    ((await res.json()) as { survivor: { displayName: string } }).survivor
      .displayName,
  ).toBe("Acme");

  const checker = await open(reader);
  expect(
    (await checker.browse()).organizations.map((o) => o.displayName),
  ).toEqual(["Acme"]);
  expect((await checker.entity(foundation)).variants).toContain("Acme");
  const [merge] = (await naming())?.merges ?? [];
  expect(merge).toMatchObject({
    absorbed: stiftung,
    survivor: foundation,
    chosen_name: "Acme",
    replaced_name: "Acme Foundation",
  });
});

test("each name in a Document says whose page it leads to, in the Document's own spelling", async () => {
  await libraryOf([
    {
      sender: {
        organization: "Stadt Porto",
        person: "Anna Berg and Carl  Dahl",
      },
      receiver: { organization: "Unknown", person: "" },
      people: ["ANNA BERG", "Jana Okafor"],
    },
  ]);
  const owner = await open(reader);
  const view = await owner.browse();
  const anna = personNamed(view, "Anna Berg");

  const [doc] = await owner.documents();
  expect(doc?.names).toEqual([
    {
      name: "Stadt Porto",
      kind: "organization",
      id: orgNamed(view, "Stadt Porto"),
    },
    { name: "Anna Berg", kind: "person", id: anna },
    { name: "Carl Dahl", kind: "person", id: personNamed(view, "Carl Dahl") },
    { name: "ANNA BERG", kind: "person", id: anna },
    {
      name: "Jana Okafor",
      kind: "person",
      id: personNamed(view, "Jana Okafor"),
    },
  ]);
});

test("a merged spelling in a Document leads to the surviving name until the Merge is taken back", async () => {
  await libraryOf(ACME);
  const owner = await open(writer);
  const before = await owner.browse();
  const foundation = orgNamed(before, "Acme Foundation");
  const stiftung = orgNamed(before, "Acme Stiftung");
  const led = async () =>
    (await owner.documents())
      .flatMap((d) => d.names)
      .filter((n) => n.name === "Acme Stiftung")
      .map((n) => n.id);
  expect(new Set(await led())).toEqual(new Set([stiftung]));

  await owner.send("POST", "/api/merges", { a: foundation, b: stiftung });
  expect(new Set(await led())).toEqual(new Set([foundation]));

  await owner.send("DELETE", `/api/merges/${stiftung}`);
  expect(new Set(await led())).toEqual(new Set([stiftung]));
});

test("a blank chosen name is no choice", async () => {
  await libraryOf(ACME);
  const owner = await open(writer);
  const before = await owner.browse();

  const res = await owner.send("POST", "/api/merges", {
    a: orgNamed(before, "Acme Stiftung"),
    b: orgNamed(before, "Acme Foundation"),
    displayName: "   ",
  });
  expect(res.status).toBe(200);
  expect(
    ((await res.json()) as { survivor: { displayName: string } }).survivor
      .displayName,
  ).toBe("Acme Foundation");
});

test("a Person and an Organization are never merged, and the refusal says why", async () => {
  await libraryOf([
    { sender: { organization: "Stadt Porto", person: "M. Schmidt" } },
  ]);
  const owner = await open(writer);
  const view = await owner.browse();

  const res = await owner.send("POST", "/api/merges", {
    a: orgNamed(view, "Stadt Porto"),
    b: personNamed(view, "M. Schmidt"),
  });
  expect(res.status).toBe(400);
  const { error } = (await res.json()) as { error: string };
  expect(error).toContain("cannot merge");
  expect(error).toContain("an organization");
  expect(error).toContain("a person");
  expect((await naming())?.merges).toEqual([]);
});

test("a Merge is refused for an id that is nobody's, one name twice, or a body that names no pair", async () => {
  await libraryOf([{ sender: { organization: "Stadt Porto" } }]);
  const owner = await open(writer);
  const held = orgNamed(await owner.browse(), "Stadt Porto");

  const shapeError = {
    error: "a merge needs two persons or organizations, by id",
  };
  for (const [body, expected] of [
    [{ a: held }, shapeError],
    [{ a: held, b: "Acme" }, shapeError],
    [{ a: held, b: 0 }, shapeError],
    [{ a: held, b: 1.5 }, shapeError],
    ["not an object", shapeError],
    [
      { a: held, b: 9999 },
      { error: "no person or organization with id: 9999" },
    ],
    [{ a: held, b: held }, { error: expect.any(String) }],
  ] as const) {
    const res = await owner.send("POST", "/api/merges", body);
    expect(res.status).toBe(400);
    expect(await res.json()).toEqual(expected);
  }
  expect((await naming())?.merges).toEqual([]);
});

test("a chosen name that is already another name's is refused", async () => {
  await libraryOf([...ACME, { sender: { organization: "Globex" } }]);
  const owner = await open(writer);
  const view = await owner.browse();

  const res = await owner.send("POST", "/api/merges", {
    a: orgNamed(view, "Acme Foundation"),
    b: orgNamed(view, "Acme Stiftung"),
    displayName: "Globex",
  });
  expect(res.status).toBe(400);
  expect((await naming())?.merges).toEqual([]);
});

test("a Merge settles the question it answers: the pair is no longer put to the owner", async () => {
  await libraryOf([{ people: ["Jordan Okafor"] }, { people: ["J. Okafor"] }]);
  const owner = await open(writer);
  const before = await owner.browse();
  expect(before.duplicates).toHaveLength(1);

  await owner.send("POST", "/api/merges", {
    a: personNamed(before, "Jordan Okafor"),
    b: personNamed(before, "J. Okafor"),
  });

  const checker = await open(reader);
  const after = await checker.browse();
  expect(after.duplicates).toEqual([]);
  const page = await checker.entity(after.people[0]?.id ?? 0);
  expect(page.suspected).toEqual([]);
  expect(page.mergedNames).toHaveLength(1);
});

test("a Merge outlives the Documents it was made over, and catches a spelling read later", async () => {
  const [a = "", b = "", c = ""] = await libraryOf(ACME);
  const owner = await open(writer);
  const before = await owner.browse();
  const foundation = orgNamed(before, "Acme Foundation");
  await owner.send("POST", "/api/merges", {
    a: foundation,
    b: orgNamed(before, "Acme Stiftung"),
  });
  for (const hash of [a, b, c])
    await owner.send("DELETE", `/api/documents/${hash}`);
  await zayla?.stop();
  zayla = null;
  await writeDocument(library, {
    filename: "later.pdf",
    content: "a later letter",
    title: "Later",
    sender: { organization: "Acme Stiftung" },
  });

  const view = await (await open(reader)).browse();
  expect(
    view.organizations.map((o) => [o.id, o.displayName, o.documents]),
  ).toEqual([[foundation, "Acme Foundation", 1]]);
});

test("a Person merged from two spellings appeared for the Organizations of both", async () => {
  await libraryOf([
    { sender: { organization: "Stadt Porto", person: "Jordan Okafor" } },
    { sender: { organization: "Region Osaka", person: "J. Okafor" } },
  ]);
  const owner = await open(writer);
  const before = await owner.browse();
  const jordan = personNamed(before, "Jordan Okafor");

  await owner.send("POST", "/api/merges", {
    a: jordan,
    b: personNamed(before, "J. Okafor"),
  });

  const checker = await open(reader);
  const view = await checker.browse();
  const survivor = view.organizations[0]?.people[0]?.id ?? 0;
  expect(
    (await checker.entity(survivor)).affiliations
      .map((a) => a.displayName)
      .sort(),
  ).toEqual(["Region Osaka", "Stadt Porto"]);
});

test("merging requires a session", async () => {
  await libraryOf(ACME);
  await open(writer);

  const post = await fetch(`${zayla?.url}/api/merges`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ a: 1, b: 2 }),
  });
  expect(post.status).toBe(401);
  const del = await fetch(`${zayla?.url}/api/merges/1`, { method: "DELETE" });
  expect(del.status).toBe(401);
});

// ---- unmerging --------------------------------------------------------------------------

test("taking a Merge back restores both names as they stood, the chosen name going with it", async () => {
  await libraryOf(ACME);
  const owner = await open(writer);
  const before = await owner.browse();
  const foundation = orgNamed(before, "Acme Foundation");
  const stiftung = orgNamed(before, "Acme Stiftung");
  await owner.send("POST", "/api/merges", {
    a: foundation,
    b: stiftung,
    displayName: "Acme",
  });
  await zayla?.stop();
  zayla = null;

  // Taken back by the other backend, from the file the first one wrote.
  const second = await open(writer);
  const res = await second.send("DELETE", `/api/merges/${stiftung}`);
  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({
    survivor: { id: foundation, displayName: "Acme Foundation", documents: 2 },
    restored: { id: stiftung, displayName: "Acme Stiftung", documents: 1 },
  });

  const checker = await open(reader);
  expect(
    (await checker.browse()).organizations.map((o) => [
      o.displayName,
      o.documents,
    ]),
  ).toEqual([
    ["Acme Foundation", 2],
    ["Acme Stiftung", 1],
  ]);
  expect((await checker.entity(foundation)).mergedNames).toEqual([]);
  expect((await naming())?.merges).toEqual([]);
});

test("taking one Merge back leaves the others standing", async () => {
  await libraryOf([...ACME, { sender: { organization: "ACME Holding" } }]);
  const owner = await open(writer);
  const view = await owner.browse();
  const foundation = orgNamed(view, "Acme Foundation");
  const stiftung = orgNamed(view, "Acme Stiftung");
  const holding = orgNamed(view, "ACME Holding");
  await owner.send("POST", "/api/merges", { a: foundation, b: stiftung });
  await owner.send("POST", "/api/merges", { a: foundation, b: holding });

  expect((await owner.send("DELETE", `/api/merges/${stiftung}`)).status).toBe(
    200,
  );

  const checker = await open(reader);
  expect(
    (await checker.browse()).organizations.map((o) => [
      o.displayName,
      o.documents,
    ]),
  ).toEqual([
    ["Acme Foundation", 3],
    ["Acme Stiftung", 1],
  ]);
  expect((await naming())?.merges).toEqual([
    { absorbed: holding, survivor: foundation },
  ]);
});

test("taking back a name no Merge took in is refused, and says why", async () => {
  await libraryOf([{ sender: { organization: "Stadt Porto" } }]);
  const owner = await open(writer);
  const held = orgNamed(await owner.browse(), "Stadt Porto");

  const res = await owner.send("DELETE", `/api/merges/${held}`);
  expect(res.status).toBe(400);
  expect(await res.json()).toEqual({
    error: `#${held} Stadt Porto is not merged into another organization`,
  });
  const nobody = await owner.send("DELETE", "/api/merges/9999");
  expect(nobody.status).toBe(400);
  expect(await nobody.json()).toEqual({
    error: "no person or organization with id: 9999",
  });
  expect((await owner.send("DELETE", "/api/merges/acme")).status).toBe(404);
});

// ---- Me ---------------------------------------------------------------------------------

test("a Person marked as Me heads the People, and the mark is kept in the user's file", async () => {
  await libraryOf([
    { receiver: { person: "Jordan Okafor" } },
    { people: ["Jana Okafor"] },
    { people: ["Jana Okafor"] },
  ]);
  const owner = await open(writer);
  const before = await owner.browse();
  expect(before.me).toBe(null);
  expect(peopleIn(before)).toEqual(["Jana Okafor", "Jordan Okafor"]);
  const jordan = personNamed(before, "Jordan Okafor");

  const res = await owner.send("POST", `/api/entities/${jordan}/me`);
  expect(res.status).toBe(200);
  expect(await res.json()).toEqual({ me: jordan });

  const after = await (await open(reader)).browse();
  expect(after.me).toBe(jordan);
  expect(peopleIn(after)).toEqual(["Jordan Okafor", "Jana Okafor"]);
  const [userFile = ""] = await readdir(join(library, "users"));
  expect(
    (await readYaml<{ me: { person: number } }>(library, `users/${userFile}`))
      ?.me?.person,
  ).toBe(jordan);
});

test("Me marked in a user's file is read back", async () => {
  library = await newLibrary();
  await writeNaming(library, { people: [{ id: 3, name: "Jordan Okafor" }] });
  cookie = (await writeUser(library, { username: "owner", me: 3 })).cookie;
  await writeDocument(library, {
    filename: "a.pdf",
    content: "a",
    title: "A",
    people: ["Jordan Okafor"],
  });

  expect((await (await open(reader)).browse()).me).toBe(3);
});

test("marking a different Person replaces the mark", async () => {
  await libraryOf([{ people: ["Jordan Okafor"] }, { people: ["Jana Okafor"] }]);
  const owner = await open(writer);
  const view = await owner.browse();

  await owner.send(
    "POST",
    `/api/entities/${personNamed(view, "Jordan Okafor")}/me`,
  );
  await owner.send(
    "POST",
    `/api/entities/${personNamed(view, "Jana Okafor")}/me`,
  );

  const after = await (await open(reader)).browse();
  expect(after.me).toBe(personNamed(view, "Jana Okafor"));
  expect(peopleIn(after)).toEqual(["Jana Okafor", "Jordan Okafor"]);
});

test("each user of one Library has their own Me", async () => {
  await libraryOf([{ people: ["Jordan Okafor"] }, { people: ["Jana Okafor"] }]);
  const housemate = (await writeUser(library, { username: "housemate" }))
    .cookie;
  const owner = await open(writer);
  const view = await owner.browse();
  const jordan = personNamed(view, "Jordan Okafor");
  const jana = personNamed(view, "Jana Okafor");

  await owner.send("POST", `/api/entities/${jordan}/me`);
  await browser(zayla as RunningZayla, housemate).send(
    "POST",
    `/api/entities/${jana}/me`,
  );

  const checker = await open(reader);
  expect((await checker.browse()).me).toBe(jordan);
  expect((await browser(zayla as RunningZayla, housemate).browse()).me).toBe(
    jana,
  );
});

test("an Organization is refused as Me, and an id that is nobody's is not found", async () => {
  await libraryOf([{ sender: { organization: "Stadt Porto" } }]);
  const owner = await open(writer);
  const stadt = orgNamed(await owner.browse(), "Stadt Porto");

  const refused = await owner.send("POST", `/api/entities/${stadt}/me`);
  expect(refused.status).toBe(400);
  expect(await refused.json()).toEqual({
    error: `#${stadt} Stadt Porto is an organization, and only a person can be me`,
  });
  expect((await owner.send("POST", "/api/entities/9999/me")).status).toBe(404);
  expect((await owner.send("POST", "/api/entities/acme/me")).status).toBe(404);

  expect((await (await open(reader)).browse()).me).toBe(null);
});

test("marking Me requires a session", async () => {
  await libraryOf([{ people: ["Jordan Okafor"] }]);
  const owner = await open(writer);
  const jordan = personNamed(await owner.browse(), "Jordan Okafor");

  const res = await fetch(`${zayla?.url}/api/entities/${jordan}/me`, {
    method: "POST",
  });
  expect(res.status).toBe(401);
  expect((await owner.browse()).me).toBe(null);
});

test("Me follows a Merge to the surviving name, and taking it back leaves the mark where it was made", async () => {
  await libraryOf([
    { people: ["Jordan Okafor"] },
    { people: ["J. Okafor"] },
    { people: ["J. Okafor"] },
  ]);
  const owner = await open(writer);
  const view = await owner.browse();
  const jordan = personNamed(view, "Jordan Okafor");
  const shortened = personNamed(view, "J. Okafor");
  await owner.send("POST", `/api/entities/${jordan}/me`);

  expect(
    (await owner.send("POST", "/api/merges", { a: jordan, b: shortened }))
      .status,
  ).toBe(200);
  const merged = await (await open(reader)).browse();
  expect(peopleIn(merged)).toEqual(["J. Okafor"]);
  expect(merged.me).toBe(shortened);

  const again = await open(writer);
  expect((await again.send("DELETE", `/api/merges/${jordan}`)).status).toBe(
    200,
  );
  expect((await (await open(reader)).browse()).me).toBe(jordan);
});
