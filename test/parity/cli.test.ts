import { afterEach, expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { browser, type Naming, PIXEL, pdfOf, readYaml } from "./archive.ts";
import { type RunningZayla, reader, writer } from "./backend.ts";
import {
  newLibrary,
  writeDocument,
  writeNaming,
  writeUser,
} from "./library.ts";
import { type FakeProvider, reading, startFakeProvider } from "./provider.ts";

let zayla: RunningZayla | null = null;
let provider: FakeProvider | null = null;
let holder: Bun.Subprocess | null = null;
let library = "";
let files = "";

afterEach(async () => {
  await zayla?.stop();
  zayla = null;
  await provider?.stop();
  provider = null;
  holder?.kill();
  await holder?.exited;
  holder = null;
  await rm(library, { recursive: true, force: true });
  if (files) await rm(files, { recursive: true, force: true });
  files = "";
});

const sha256 = (bytes: string | Uint8Array) =>
  new Bun.CryptoHasher("sha256").update(bytes).digest("hex");

/** A file outside the Library, to be imported. */
async function fileToImport(
  name: string,
  content: string | Uint8Array,
): Promise<string> {
  files ||= await mkdtemp(join(tmpdir(), "zayla-files-"));
  const path = join(files, name);
  await Bun.write(path, content);
  return path;
}

/** The lines a command printed, without the final newline. */
const lines = (out: string) => out.replace(/\n$/, "").split("\n");

// ---- import ---------------------------------------------------------------------

test("import files a Document under its hash, and a second import of it is a dedupe", async () => {
  library = await newLibrary();
  const path = await fileToImport("shot.png", PIXEL);
  const hash = sha256(PIXEL);

  const first = await writer.run(library, ["import", path]);
  expect(first).toEqual({
    exitCode: 0,
    stdout: `imported  ${hash}\n  → ${join(library, "objects", `${hash}.png`)}\n`,
    stderr: "",
  });

  const copy = await fileToImport("copy.png", PIXEL);
  const second = await reader.run(library, ["import", copy]);
  expect(second.exitCode).toBe(0);
  expect(lines(second.stdout)).toEqual([
    `already imported (deduped)  ${hash}`,
    `  → ${join(library, "objects", `${hash}.png`)}`,
  ]);

  const listed = await reader.run(library, ["list"]);
  expect(lines(listed.stdout)).toEqual([
    expect.stringMatching(
      new RegExp(
        `^${hash}  imported    \\d{4}-\\d\\d-\\d\\dT\\S+Z  shot\\.png$`,
      ),
    ),
  ]);
});

test("import refuses what it can't file, saying why, and changes nothing", async () => {
  library = await newLibrary();
  const page = await fileToImport("page.html", "<html><body>hi</body></html>");

  const missing = await writer.run(library, [
    "import",
    join(library, "nope.pdf"),
  ]);
  expect(missing.exitCode).toBe(1);
  expect(missing.stderr).toBe(`file not found: ${join(library, "nope.pdf")}\n`);

  const folder = await writer.run(library, ["import", library]);
  expect(folder.exitCode).toBe(1);
  expect(folder.stderr).toBe(`not a file: ${library}\n`);

  const refused = await writer.run(library, ["import", page]);
  expect(refused.exitCode).toBe(1);
  expect(refused.stderr).toBe(
    "page.html: web pages, SVG and XML can't be added\n",
  );

  const none = await writer.run(library, ["import"]);
  expect(none.exitCode).toBe(1);
  expect(none.stderr).toStartWith(
    "import needs a file path\n\nzayla\n\nUsage:",
  );

  expect((await reader.run(library, ["list"])).stdout).toBe("(no documents)\n");
});

// ---- list and show ----------------------------------------------------------------

test("list prints each Document with its status, when it was added, and its title or filename", async () => {
  library = await newLibrary();
  const read = await writeDocument(library, {
    filename: "lease.pdf",
    content: "a lease",
    title: "Apartment lease",
  });
  const unread = await writeDocument(library, {
    filename: "scan.png",
    content: PIXEL,
  });

  const addedAt = async (hash: string) =>
    (
      await readYaml<{ added_at: string }>(
        library,
        `about/${hash}/document.yaml`,
      )
    )?.added_at;

  const { exitCode, stdout } = await reader.run(library, ["list"]);
  expect(exitCode).toBe(0);
  expect(lines(stdout).sort()).toEqual(
    [
      `${read}  enriched    ${await addedAt(read)}  Apartment lease`,
      `${unread}  imported    ${await addedAt(unread)}  scan.png`,
    ].sort(),
  );
});

test("list and show use the only user's Reading languages", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner", readingLanguages: ["DE"] });
  await writeDocument(library, {
    filename: "lease.pdf",
    content: "a lease",
    texts: { EN: { title: "Lease" }, DE: { title: "Mietvertrag" } },
  });

  expect((await reader.run(library, ["list"])).stdout).toContain(
    "  Mietvertrag\n",
  );
});

test("show prints a read Document's whole record, by a prefix of its hash", async () => {
  library = await newLibrary();
  const content = "x".repeat(1234);
  const hash = await writeDocument(library, {
    filename: "Mietvertrag.pdf",
    content,
    texts: {
      EN: { title: "Apartment lease", summary: "A rental contract." },
      DE: { title: "Mietvertrag", summary: "Ein Mietvertrag." },
    },
    languages: ["DE"],
    date: "2024-03-01",
    people: ["Erika Muster", "Hans Müller"],
    keywords: ["Mietvertrag", "Kaution"],
    readBy: {
      model: "vision-model-1",
      baseUrl: "https://models.example.net/v1",
      at: "2024-03-02T10:00:00.000Z",
    },
  });
  const added = (
    await readYaml<{ added_at: string }>(library, `about/${hash}/document.yaml`)
  )?.added_at;

  const { exitCode, stdout } = await reader.run(library, [
    "show",
    hash.slice(0, 12),
  ]);
  expect(exitCode).toBe(0);
  expect(lines(stdout)).toEqual([
    "Apartment lease",
    `  hash       ${hash}`,
    "  file       Mietvertrag.pdf  (application/pdf, 1,234 bytes)",
    "  status     enriched",
    `  added      ${added}`,
    "",
    "  date       2024-03-01",
    "  languages  DE",
    "  people     Erika Muster, Hans Müller",
    "  keywords   Mietvertrag, Kaution",
    "  summary    A rental contract.",
    "  written in EN, DE",
    "",
    "  via        vision-model-1 at https://models.example.net/v1  (text: ?, at 2024-03-02T10:00:00.000Z)",
  ]);
});

test("show tells how to read a Document not yet read", async () => {
  library = await newLibrary();
  const hash = await writeDocument(library, {
    filename: "scan.png",
    content: PIXEL,
  });

  const { exitCode, stdout } = await reader.run(library, ["show", hash]);
  expect(exitCode).toBe(0);
  expect(lines(stdout)).toEqual([
    "scan.png",
    `  hash       ${hash}`,
    `  file       scan.png  (image/png, ${PIXEL.length} bytes)`,
    "  status     imported",
    expect.stringMatching(/^ {2}added {6}\S+$/),
    "",
    `  (not enriched yet — run: zayla enrich ${hash.slice(0, 12)})`,
  ]);
});

test("show refuses a hash nothing matches, and one more than one Document begins with", async () => {
  library = await newLibrary();
  const first = "letter 0";
  let second = "";
  for (let i = 1; !second; i++)
    if (sha256(`letter ${i}`)[0] === sha256(first)[0]) second = `letter ${i}`;
  for (const [n, content] of [first, second].entries())
    await writeDocument(library, {
      filename: `l${n}.pdf`,
      content,
      title: `Letter ${n}`,
    });
  const prefix = sha256(first)[0] ?? "";

  const missing = await reader.run(library, ["show", "zzzz"]);
  expect(missing).toMatchObject({
    exitCode: 1,
    stderr: "no document matching: zzzz\n",
  });

  const ambiguous = await reader.run(library, ["show", prefix]);
  expect(ambiguous.exitCode).toBe(1);
  expect(lines(ambiguous.stderr)[0]).toBe(
    `ambiguous prefix '${prefix}' matches 2 documents:`,
  );
  expect(lines(ambiguous.stderr).slice(1).sort()).toEqual(
    [
      `  ${sha256(first).slice(0, 16)}  Letter 0`,
      `  ${sha256(second).slice(0, 16)}  Letter 1`,
    ].sort(),
  );

  const none = await reader.run(library, ["show"]);
  expect(none.exitCode).toBe(1);
  expect(none.stderr).toStartWith("show needs a hash\n");
});

// ---- entities, merge, unmerge -----------------------------------------------------

test("entities lists Organizations and People with ids, counts, roles and affiliations, and the look-alikes", async () => {
  library = await newLibrary();
  await writeNaming(library, {
    organizations: [{ id: 1, name: "Stadt Porto" }],
    people: [
      { id: 2, name: "M. Schmidt" },
      { id: 3, name: "Jordan Okafor" },
      { id: 4, name: "J. Okafor" },
    ],
  });
  await writeDocument(library, {
    filename: "a.pdf",
    content: "a",
    title: "A",
    sender: { organization: "Stadt Porto", person: "M. Schmidt" },
    people: ["Jordan Okafor"],
  });
  await writeDocument(library, {
    filename: "b.pdf",
    content: "b",
    title: "B",
    receiver: { organization: "Stadt Porto" },
    people: ["Jordan Okafor", "J. Okafor"],
  });

  const { exitCode, stdout } = await reader.run(library, ["entities"]);
  expect(exitCode).toBe(0);
  expect(stdout).toBe(
    [
      "",
      "ORGANIZATIONS",
      "   2  #1  Stadt Porto  sender, receiver",
      "",
      "PEOPLE",
      "   2  #3  Jordan Okafor  mentioned",
      "   1  #4  J. Okafor      mentioned",
      "   1  #2  M. Schmidt     sender  (for Stadt Porto)",
      "",
      "SUSPECTED DUPLICATES",
      "  person        Jordan Okafor (2)  ↔  J. Okafor (1)",
      "",
      "  Nothing has been merged: these are questions, not changes.",
      "  Answer one with: zayla merge <a> <b>",
      "",
    ].join("\n"),
  );
});

test("entities says when there is nobody yet", async () => {
  library = await newLibrary();

  expect(await reader.run(library, ["entities"])).toMatchObject({
    exitCode: 0,
    stdout: "(no persons or organizations yet — enrich some documents first)\n",
  });
});

/** A Library where the Foundation is in two Documents and the Stiftung in one. */
async function acmeLibrary() {
  library = await newLibrary();
  await writeNaming(library, {
    organizations: [
      { id: 1, name: "Acme Foundation" },
      { id: 2, name: "Acme Stiftung" },
    ],
  });
  for (const [n, organization] of [
    "Acme Foundation",
    "Acme Foundation",
    "Acme Stiftung",
  ].entries())
    await writeDocument(library, {
      filename: `${n}.pdf`,
      content: `letter ${n}`,
      title: `Letter ${n}`,
      sender: { organization },
    });
}

test("merge puts two names behind one, named by id or spelling, and records it in naming.yaml", async () => {
  await acmeLibrary();

  const merged = await writer.run(library, ["merge", "Acme Stiftung", "#1"]);
  expect(merged).toEqual({
    exitCode: 0,
    stdout:
      "merged    #2 Acme Stiftung  into  #1 Acme Foundation\n  → Acme Foundation appears in 3 documents\n",
    stderr: "",
  });
  expect((await readYaml<Naming>(library, "naming.yaml"))?.merges).toEqual([
    { absorbed: 2, survivor: 1 },
  ]);

  const listed = await reader.run(library, ["entities"]);
  expect(listed.stdout).toContain(
    "   3  #1  Acme Foundation  sender  (merged #2 Acme Stiftung)\n",
  );
});

test("merge takes a chosen name with --name", async () => {
  await acmeLibrary();

  const merged = await writer.run(library, [
    "merge",
    "1",
    "2",
    "--name",
    "Acme",
  ]);
  expect(merged.exitCode).toBe(0);
  expect(lines(merged.stdout)).toEqual([
    "merged    #2 Acme Stiftung  into  #1 Acme",
    "  → Acme appears in 3 documents",
  ]);
  expect((await readYaml<Naming>(library, "naming.yaml"))?.merges).toEqual([
    expect.objectContaining({
      absorbed: 2,
      survivor: 1,
      chosen_name: "Acme",
      replaced_name: "Acme Foundation",
    }),
  ]);
});

test("merge refuses what it can't do, saying why, and changes nothing", async () => {
  await acmeLibrary();
  await writeDocument(library, {
    filename: "p.pdf",
    content: "p",
    title: "P",
    people: ["Acme Foundation"],
  });
  const nobody = await writer.run(library, ["merge", "1", "Globex"]);
  expect(nobody).toMatchObject({
    exitCode: 1,
    stderr: "no person or organization matching: Globex\n",
  });

  const ambiguous = await writer.run(library, [
    "merge",
    "Acme Foundation",
    "2",
  ]);
  expect(ambiguous.exitCode).toBe(1);
  expect(lines(ambiguous.stderr)[0]).toBe(
    "'Acme Foundation' names 2 of them — say which by its id:",
  );

  const one = await writer.run(library, ["merge", "1"]);
  expect(one.exitCode).toBe(1);
  expect(one.stderr).toStartWith("merge needs two persons or organizations\n");

  const kinds = await reader.run(library, ["entities"]);
  const personId = kinds.stdout.match(
    /#(\d+)\s+Acme Foundation\s+mentioned/,
  )?.[1];
  const mixed = await writer.run(library, ["merge", "1", `${personId}`]);
  expect(mixed.exitCode).toBe(1);
  expect(mixed.stderr).toContain("cannot merge");

  expect((await readYaml<Naming>(library, "naming.yaml"))?.merges).toEqual([]);
});

test("unmerge takes a Merge back, restoring both names", async () => {
  await acmeLibrary();
  await writer.run(library, ["merge", "1", "2", "--name", "Acme"]);

  const unmerged = await reader.run(library, ["unmerge", "Acme Stiftung"]);
  expect(unmerged).toEqual({
    exitCode: 0,
    stdout: [
      "unmerged  #2 Acme Stiftung  from  #1 Acme Foundation",
      "  → Acme Stiftung appears in 1 document",
      "  → Acme Foundation appears in 2 documents",
      "",
    ].join("\n"),
    stderr: "",
  });
  expect((await readYaml<Naming>(library, "naming.yaml"))?.merges).toEqual([]);
});

test("unmerge refuses a name no Merge took in", async () => {
  await acmeLibrary();

  const refused = await writer.run(library, ["unmerge", "1"]);
  expect(refused).toMatchObject({
    exitCode: 1,
    stderr: "#1 Acme Foundation is not merged into another organization\n",
  });
  const none = await writer.run(library, ["unmerge"]);
  expect(none.exitCode).toBe(1);
  expect(none.stderr).toStartWith("unmerge needs a person or organization\n");
});

test("a Merge made by the CLI is seen by the server", async () => {
  await acmeLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  await writer.run(library, ["merge", "1", "2"]);

  zayla = await reader.start(library);
  const view = await browser(zayla, cookie).browse();
  expect(
    view.organizations.map((o) => [o.id, o.displayName, o.documents]),
  ).toEqual([[1, "Acme Foundation", 3]]);
});

// ---- delete ---------------------------------------------------------------------

test("delete removes a Document by its whole hash, and refuses one not in the Library", async () => {
  library = await newLibrary();
  const hash = await writeDocument(library, {
    filename: "letter.pdf",
    content: pdfOf(1),
    title: "Letter",
  });

  const prefix = await writer.run(library, ["delete", hash.slice(0, 12)]);
  expect(prefix).toMatchObject({
    exitCode: 1,
    stderr: `no document with hash: ${hash.slice(0, 12)}\n`,
  });

  const deleted = await writer.run(library, ["delete", hash]);
  expect(deleted).toEqual({
    exitCode: 0,
    stdout: `deleted   ${hash}\n  → letter.pdf\n`,
    stderr: "",
  });
  expect((await reader.run(library, ["list"])).stdout).toBe("(no documents)\n");
  expect(await Bun.file(join(library, "objects", `${hash}.pdf`)).exists()).toBe(
    false,
  );

  const none = await writer.run(library, ["delete"]);
  expect(none.exitCode).toBe(1);
  expect(none.stderr).toStartWith("delete needs a hash\n");
});

// ---- enrich ---------------------------------------------------------------------

test("enrich reads every Document waiting, with the only user's Provider, and says what it read", async () => {
  provider = startFakeProvider({
    reply: reading({ title: { EN: "Apartment lease" } }),
  });
  library = await newLibrary();
  await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "fake-vision-1" },
  });
  const a = await writeDocument(library, { filename: "a.png", content: PIXEL });
  const b = await writeDocument(library, {
    filename: "b.pdf",
    content: pdfOf(1),
  });
  await writeDocument(library, {
    filename: "c.pdf",
    content: "c",
    title: "Done",
  });

  const { exitCode, stdout } = await writer.run(library, ["enrich"]);
  expect(exitCode).toBe(0);
  const printed = lines(stdout);
  expect(printed[0]).toBe(`using fake-vision-1 at ${provider.baseUrl}`);
  expect(printed.slice(1).sort()).toEqual(
    [
      `enriched   ${a.slice(0, 12)}  Apartment lease`,
      `enriched   ${b.slice(0, 12)}  Apartment lease`,
    ].sort(),
  );
  expect(provider.requests).toHaveLength(2);

  const again = await reader.run(library, ["enrich"]);
  expect(again).toMatchObject({ exitCode: 0, stdout: "(nothing to enrich)\n" });
});

test("enrich takes a Provider for one run, without saving it", async () => {
  provider = startFakeProvider({
    reply: reading({ title: { EN: "Invoice" } }),
  });
  library = await newLibrary();
  const hash = await writeDocument(library, {
    filename: "a.png",
    content: PIXEL,
  });

  const { exitCode, stdout } = await writer.run(library, [
    "enrich",
    hash,
    "--base-url",
    provider.baseUrl,
    `--model=one-off`,
    "--api-key",
    "sk-run",
  ]);
  expect(exitCode).toBe(0);
  expect(lines(stdout)).toEqual([
    `using one-off at ${provider.baseUrl}`,
    `enriched   ${hash.slice(0, 12)}  Invoice`,
  ]);
  expect(provider.requests[0]).toMatchObject({
    authorization: "Bearer sk-run",
    body: { model: "one-off" },
  });
});

test("enrich without a Provider says how to name one, and one it can't find is refused", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });
  await writeDocument(library, { filename: "a.png", content: PIXEL });

  const none = await writer.run(library, ["enrich"]);
  expect(none.exitCode).toBe(1);
  expect(none.stderr).toContain(
    "choose one in the web UI, under Settings, or name one for this run with --base-url and --model",
  );

  provider = startFakeProvider();
  const missing = await writer.run(library, [
    "enrich",
    "0".repeat(64),
    "--base-url",
    provider.baseUrl,
    "--model",
    "m",
  ]);
  expect(missing).toMatchObject({
    exitCode: 1,
    stderr: `no document with hash: ${"0".repeat(64)}\n`,
  });
});

test("enrich reports a Document the Provider failed on, and goes on", async () => {
  provider = startFakeProvider({
    reply: new Response(
      JSON.stringify({ error: { message: "model overloaded" } }),
      {
        status: 503,
      },
    ),
  });
  library = await newLibrary();
  const hash = await writeDocument(library, {
    filename: "a.png",
    content: PIXEL,
  });

  const { exitCode, stderr } = await writer.run(library, [
    "enrich",
    "--base-url",
    provider.baseUrl,
    "--model",
    "m",
  ]);
  expect(exitCode).toBe(0);
  expect(stderr).toStartWith(`failed     ${hash.slice(0, 12)}  `);
  expect((await reader.run(library, ["list"])).stdout).toContain("imported");
});

// ---- help -------------------------------------------------------------------------

test("help prints the usage, and an unknown command is refused with it", async () => {
  library = await newLibrary();

  for (const args of [[], ["help"], ["-h"], ["--help"]]) {
    const { exitCode, stdout } = await reader.run(library, args);
    expect(exitCode).toBe(0);
    expect(stdout).toStartWith("zayla\n\nUsage:\n  zayla import <file>");
  }
  const unknown = await reader.run(library, ["frobnicate"]);
  expect(unknown.exitCode).toBe(1);
  expect(unknown.stderr).toStartWith(
    "unknown command: frobnicate\n\nzayla\n\nUsage:",
  );
});

// ---- the one-writer lock --------------------------------------------------------

test("while the server runs, the commands that change the Library refuse, naming it, and change nothing", async () => {
  library = await newLibrary();
  const hash = await writeDocument(library, {
    filename: "a.pdf",
    content: "a",
    title: "A",
    sender: { organization: "Acme Foundation" },
  });
  await writeDocument(library, {
    filename: "b.pdf",
    content: "b",
    title: "B",
    sender: { organization: "Acme Stiftung" },
  });
  const path = await fileToImport("shot.png", PIXEL);
  zayla = await writer.start(library);

  for (const args of [
    ["import", path],
    ["enrich", hash, "--base-url", "http://127.0.0.1:9/v1", "--model", "m"],
    ["merge", "Acme Foundation", "Acme Stiftung"],
    ["unmerge", "Acme Stiftung"],
    ["delete", hash],
  ]) {
    const refused = await reader.run(library, args);
    expect(refused.exitCode).toBe(1);
    expect(refused.stderr).toMatch(
      /^the Zayla server \(process \d+\) is using this library\. Stop the server, or make this change in the web interface\.\n$/,
    );
  }

  const listed = await reader.run(library, ["list"]);
  expect(listed.exitCode).toBe(0);
  expect(lines(listed.stdout)).toHaveLength(2);
});

test("while the server runs, the commands that only read work as usual", async () => {
  library = await newLibrary();
  const hash = await writeDocument(library, {
    filename: "a.pdf",
    content: "a",
    title: "Letter",
    sender: { organization: "Stadt Porto" },
  });
  zayla = await writer.start(library);

  for (const args of [["list"], ["show", hash], ["entities"]]) {
    const run = await reader.run(library, args);
    expect(run.exitCode).toBe(0);
    expect(run.stdout).not.toBe("");
  }
});

test("a command refuses while another command changes the Library, naming it", async () => {
  library = await newLibrary();
  holder = Bun.spawn(["sleep", "30"]);
  await Bun.write(
    join(library, "lock.yaml"),
    `pid: ${holder.pid}\nby: import\n`,
  );

  const refused = await writer.run(library, ["delete", "0".repeat(64)]);
  expect(refused).toMatchObject({
    exitCode: 1,
    stderr: `zayla import (process ${holder.pid}) is changing this library. Wait for it to finish, then try again.\n`,
  });
});

test("a lock left by a process that no longer runs is taken over, and let go of after", async () => {
  library = await newLibrary();
  const gone = Bun.spawn(["true"]);
  await gone.exited;
  await Bun.write(join(library, "lock.yaml"), `pid: ${gone.pid}\nby: server\n`);
  const path = await fileToImport("shot.png", PIXEL);

  const imported = await writer.run(library, ["import", path]);
  expect(imported.exitCode).toBe(0);
  expect(await Bun.file(join(library, "lock.yaml")).exists()).toBe(false);
});

test("a command that changes the Library lets go of it when it fails", async () => {
  library = await newLibrary();

  const failed = await writer.run(library, ["delete", "0".repeat(64)]);
  expect(failed.exitCode).toBe(1);
  expect(await Bun.file(join(library, "lock.yaml")).exists()).toBe(false);

  const path = await fileToImport("shot.png", PIXEL);
  expect((await reader.run(library, ["import", path])).exitCode).toBe(0);
});

test("the server refuses to start while a command changes the Library", async () => {
  library = await newLibrary();
  holder = Bun.spawn(["sleep", "30"]);
  await Bun.write(
    join(library, "lock.yaml"),
    `pid: ${holder.pid}\nby: import\n`,
  );

  await expect(writer.start(library)).rejects.toThrow();
});

// ---- healthcheck ------------------------------------------------------------------

test("healthcheck succeeds while the server answers on the port, and fails once it has stopped", async () => {
  library = await newLibrary();
  zayla = await writer.start(library);
  const port = new URL(zayla.url).port;

  const healthy = await reader.run(library, ["healthcheck", port]);
  expect(healthy.exitCode).toBe(0);

  await zayla.stop();
  zayla = null;
  const unhealthy = await reader.run(library, ["healthcheck", port]);
  expect(unhealthy.exitCode).toBe(1);
  expect(unhealthy.stderr).toContain(port);
});
