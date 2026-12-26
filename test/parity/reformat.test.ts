/**
 * `zayla reformat`, run once at the cutover to the Rust backend (ADR 0005):
 * it rewrites every Library file the way the backend writes it, so every
 * formatting difference lands in one diff, and leaves what the files mean
 * alone. The `reader` sees the same Library afterwards as before: at the
 * cutover, run with the Rust backend as `writer` and the TypeScript one as
 * `reader`, this showed the previous version still reads a reformatted Library.
 */

import { expect, test } from "bun:test";
import { readdir } from "node:fs/promises";
import { join, relative } from "node:path";
import { browser, PIXEL, pdfOf, readYaml } from "./archive.ts";
import { type RunningZayla, reader, signIn, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import {
  newLibrary,
  writeDocument,
  writeNaming,
  writeUser,
} from "./library.ts";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

/** A Library with something in every kind of file, and the hashes of its Documents. */
async function fullLibrary() {
  library = await newLibrary();
  const letter = await writeDocument(library, {
    filename: "Brief: 2024 #1.pdf",
    content: pdfOf(2, "rent"),
    texts: {
      EN: { title: "Rent increase: from 1 March", summary: "Two\nlines" },
      DE: { title: "Mieterhöhung" },
    },
    languages: ["DE"],
    date: "2026-02-01",
    sender: { organization: "Acme Foundation", person: "Jane Doe" },
    receiver: { person: "Jordan Okafor" },
    people: ["Jane Doe", "null", "123"],
    keywords: ["Mietvertrag", "yes", "on", "2026-01-01", "#tag"],
    deadlines: [{ label: "Pay", date: "2026-03-01" }],
    transcription: "Dear tenant,\nthe rent goes up.",
    transcriptionTruncated: false,
    readBy: {
      model: "mock/model",
      baseUrl: "http://mock.test/v1",
      at: "2026-12-20T04:45:35.590Z",
    },
  });
  const shot = await writeDocument(library, {
    filename: "shot.png",
    content: PIXEL,
  });
  await writeNaming(library, {
    organizations: [{ id: 1, name: "Acme Foundation" }],
    people: [
      { id: 2, name: "Jane Doe" },
      { id: 3, name: "J. Doe" },
      { id: 4, name: "Jordan Okafor" },
    ],
    merges: [{ absorbed: 3, survivor: 2 }],
  });
  const owner = await writeUser(library, {
    username: "owner",
    password: "correct horse",
    readingLanguages: ["EN", "DE"],
    me: 4,
    provider: { baseUrl: "http://mock.test/v1", model: "gemma", apiKey: "sk" },
    passkeys: [
      {
        id: "Y3JlZA",
        publicKey: "AQID-g",
        counter: 3,
        transports: ["internal", "hybrid"],
        deviceType: "multiDevice",
        backedUp: true,
      },
    ],
  });
  return { letter, shot, owner };
}

/** Every file under the Library's folder but the Derived ones, by path, with its text. */
async function libraryFiles(): Promise<Record<string, string>> {
  const files: Record<string, string> = {};
  for (const entry of await readdir(library, {
    recursive: true,
    withFileTypes: true,
  })) {
    const path = join(entry.parentPath, entry.name);
    const name = relative(library, path);
    if (!entry.isFile() || name.startsWith("derived")) continue;
    files[name] = await Bun.file(path).text();
  }
  return files;
}

/** Everything the `reader` shows of the Library, from its CLI and its server. */
async function whatTheReaderSees(
  hashes: string[],
  cookie: string,
): Promise<unknown> {
  const cli: unknown[] = [];
  for (const args of [
    ["list"],
    ["entities"],
    ["auth-list"],
    ...hashes.map((h) => ["show", h]),
  ])
    cli.push(await reader.run(library, args));
  zayla = await reader.start(library);
  const signedIn = browser(zayla, cookie);
  const server = {
    documents: await signedIn.documents(),
    people: await signedIn.browse(),
    me: await signedIn.json("/api/auth/me"),
    provider: await signedIn.json("/api/provider"),
    readingLanguages: await signedIn.json("/api/reading-languages"),
    entity: await signedIn.entity(2),
    transcription: await (
      await signedIn.get(`/api/documents/${hashes[0]}/transcription`)
    ).text(),
    signsInWithPassword: (await signIn(zayla, "correct horse")) !== "",
  };
  await zayla.stop();
  zayla = null;
  return { cli, server };
}

test("reformat rewrites the Library's files, and the reader sees the same Library afterwards", async () => {
  const { letter, shot, owner } = await fullLibrary();
  const before = await whatTheReaderSees([letter, shot], owner.cookie);
  const written = await libraryFiles();

  const reformatted = await writer.run(library, ["reformat"]);

  expect(reformatted.stderr).toBe("");
  expect(reformatted.exitCode).toBe(0);
  expect(reformatted.stdout).toMatch(/^reformatted \d+ of 4 files\n$/);
  expect(await libraryFiles()).not.toEqual({});
  expect(Object.keys(await libraryFiles()).sort()).toEqual(
    Object.keys(written).sort(),
  );
  expect(await whatTheReaderSees([letter, shot], owner.cookie)).toEqual(before);
  // Nothing shows deadlines, so the reader can't say they are still there.
  expect(
    await readYaml(library, `about/${letter}/document.yaml`),
  ).toMatchObject({ deadlines: [{ label: "Pay", date: "2026-03-01" }] });
});

test("a file written another way is rewritten, and reformatting again changes nothing", async () => {
  const { shot } = await fullLibrary();
  const record = join("about", shot, "document.yaml");
  // The same record as the fixture wrote it, in flow style.
  const flow = `{ filename: shot.png, ext: png, mime: image/png, bytes: ${PIXEL.length}, status: imported, added_at: "2026-01-03T03:04:05.000Z" }\n`;
  await Bun.write(join(library, record), flow);

  expect((await writer.run(library, ["reformat"])).exitCode).toBe(0);
  const once = await libraryFiles();
  expect(once[record]).not.toBe(flow);

  expect(await writer.run(library, ["reformat"])).toEqual({
    exitCode: 0,
    stdout: "reformatted 0 of 4 files\n",
    stderr: "",
  });
  expect(await libraryFiles()).toEqual(once);
  const listed = await reader.run(library, ["list"]);
  expect(listed.stdout).toContain(
    `${shot}  imported    2026-01-03T03:04:05.000Z  shot.png`,
  );
});

test("a record that can't be read is left as it is, and reformat says it skipped it", async () => {
  const { shot } = await fullLibrary();
  const record = join("about", shot, "document.yaml");
  const broken = "filename: [shot.png\n";
  await Bun.write(join(library, record), broken);

  const reformatted = await writer.run(library, ["reformat"]);

  expect(reformatted.exitCode).toBe(0);
  expect(reformatted.stdout).toMatch(
    new RegExp(
      `^reformatted \\d+ of 3 files\\nskipped 1 file that could not be read:\\n  ${record}\\n$`,
    ),
  );
  expect((await libraryFiles())[record]).toBe(broken);
});

test("reformat changes the Library, so it waits for the server to stop", async () => {
  await fullLibrary();
  zayla = await writer.start(library);
  const refused = await writer.run(library, ["reformat"]);
  expect(refused.exitCode).toBe(1);
  expect(refused.stderr).toContain(
    "is using this library. Stop the server, or make this change in the web interface.",
  );
});
