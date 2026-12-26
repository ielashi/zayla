/**
 * A reading's two steps, understanding a Document's details and transcribing
 * its text: each is tried, retried, saved and kept without the other.
 */

import { expect, test } from "bun:test";
import { join } from "node:path";
import { connectedAgent } from "./agent.ts";
import {
  type ApiDocument,
  type Browser,
  browser,
  pdfOf,
  readYaml,
} from "./archive.ts";
import { type RunningZayla, reader, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import {
  type DocumentSeed,
  newLibrary,
  writeDocument,
  writeUser,
} from "./library.ts";
import {
  completion,
  type FakeProvider,
  imagesOf,
  type ProviderRequest,
  type Reply,
  reading,
  type Step,
  startFakeProvider,
} from "./provider.ts";

let zayla: RunningZayla | null = null;
let provider: FakeProvider | null = null;
let library = "";
let cookie = "";

putAwayAfterEach(() => {
  const left = [zayla, provider, library];
  zayla = null;
  provider = null;
  return left;
});

const INVOICE = reading({
  title: { EN: "Invoice" },
  sender: { organization: "Nordhaus AG" },
  transcription: "Invoice no. 4711",
});

const failure = () => new Response("overloaded", { status: 503 });

/** A Library of one Document, whose user reads with a Provider answering `reply`. */
async function libraryOf(
  reply: Reply | ((request: ProviderRequest) => Reply),
  doc: Partial<DocumentSeed> = {},
): Promise<string> {
  provider = startFakeProvider({ reply });
  library = await newLibrary();
  ({ cookie } = await writeUser(library, {
    username: "owner",
    provider: { baseUrl: provider.baseUrl, model: "gemma" },
  }));
  return writeDocument(library, {
    filename: "scan.png",
    content: "a scan",
    ...doc,
  });
}

/** The Library as `backend` serves it, once whichever ran before has stopped. */
async function open(backend = writer): Promise<Browser> {
  await zayla?.stop();
  zayla = await backend.start(library);
  return browser(zayla, cookie);
}

type Answer = ApiDocument & { problem?: string; error?: string };

async function enrich(owner: Browser, hash: string, only?: "details" | "text") {
  const res = await owner.send(
    "POST",
    `/api/documents/${hash}/enrich${only ? `?only=${only}` : ""}`,
  );
  return { status: res.status, body: (await res.json()) as Answer };
}

const steps = (): Step[] => (provider?.requests ?? []).map((r) => r.step);
const asked = (step: Step) => steps().filter((s) => s === step).length;

const textOf = async (hash: string): Promise<string | null> => {
  const file = Bun.file(join(library, "about", hash, "transcription.txt"));
  return (await file.exists()) ? file.text() : null;
};
const recordOf = (hash: string) =>
  readYaml(library, join("about", hash, "document.yaml"));

/** Answer each step with the next of the replies given for it, then with its last. */
function inTurn(replies: Record<Step, (string | (() => Response))[]>) {
  const at: Record<Step, number> = { understand: 0, transcribe: 0 };
  return ({ step }: ProviderRequest): Reply => {
    const given = replies[step];
    const next = given[Math.min(at[step]++, given.length - 1)] ?? "";
    return typeof next === "string" ? next : next();
  };
}

// ---- retrying -------------------------------------------------------------

for (const [step, unusable] of [
  ["understand", '{"title": {"EN": "Invoice"}, "people": ['],
  ["transcribe", "  \n"],
] as const)
  test(`an unusable answer to ${step} is asked for once more, without repeating the other step`, async () => {
    const hash = await libraryOf(
      inTurn({
        understand: [INVOICE.understand],
        transcribe: [INVOICE.transcribe],
        [step]: [unusable, INVOICE[step]],
      }),
    );

    const { status, body } = await enrich(await open(), hash);

    expect(status).toBe(200);
    expect(body).toMatchObject({ status: "enriched", title: "Invoice" });
    expect(body.problem).toBeUndefined();
    expect(await textOf(hash)).toBe("Invoice no. 4711");
    expect(asked(step)).toBe(2);
    expect(steps()).toHaveLength(3);
  });

test("a step gives up after one retry", async () => {
  const hash = await libraryOf({ understand: "Sorry.", transcribe: "" });

  const { status } = await enrich(await open(), hash);

  expect(status).toBe(500);
  expect([asked("understand"), asked("transcribe")]).toEqual([2, 2]);
});

test("a step is not retried when the model ran out of room or the Provider failed", async () => {
  const hash = await libraryOf(({ step }) =>
    step === "understand" ? completion('{"title": {', "length") : failure(),
  );

  const { status, body } = await enrich(await open(), hash);

  expect(status).toBe(500);
  expect(body.error).toContain("503");
  expect([asked("understand"), asked("transcribe")]).toEqual([1, 1]);
});

test("an error a Provider answers with a 200 is reported in its words, and not retried", async () => {
  const hash = await libraryOf(() =>
    Response.json({ error: { message: "quota used up", code: 429 } }),
  );

  const { status, body } = await enrich(await open(), hash);

  expect(status).toBe(500);
  expect(body.error).toContain("quota used up");
  expect(steps()).toHaveLength(2);
});

test("a stray bracket after the details doesn't lose them", async () => {
  const hash = await libraryOf({
    ...INVOICE,
    understand: `\`\`\`json\n${INVOICE.understand}}\n\`\`\``,
  });

  const { body } = await enrich(await open(), hash);

  expect(body.title).toBe("Invoice");
  expect(asked("understand")).toBe(1);
});

test("the reported cost covers every call, retries and failures included", async () => {
  const hash = await libraryOf(({ step }) =>
    completion(step === "understand" ? INVOICE.understand : "", "stop", 0.001),
  );

  const run = await writer.run(library, ["enrich", hash]);

  expect(run.stdout).toContain("total cost: $0.0030");
});

// ---- the pages sent -------------------------------------------------------

/**
 * A PDF of `pages` short pages, quick to draw, each with a height of its own
 * so that no two are drawn alike.
 */
const longPdf = (pages: number): string => {
  let n = 0;
  return pdfOf(pages).replaceAll("612 792", () => `612 ${100 + n++}`);
};

/** How tall a JPEG in a data URL is, as its start-of-frame marker says. */
function jpegHeight(url: string): number {
  const bytes = Buffer.from(url.split(",")[1] ?? "", "base64");
  let at = 2;
  while (at + 9 < bytes.length) {
    const marker = bytes[at + 1] ?? 0;
    if (marker >= 0xc0 && marker <= 0xc3) return bytes.readUInt16BE(at + 5);
    at += 2 + bytes.readUInt16BE(at + 2);
  }
  throw new Error("not a JPEG");
}

test("a Document of many pages is understood from its first ten and transcribed whole, in page order", async () => {
  let batch = 0;
  const hash = await libraryOf(
    ({ step }) =>
      step === "understand" ? INVOICE.understand : `Part ${++batch}.`,
    { filename: "long.pdf", content: longPdf(23) },
  );
  const owner = await open();

  const { body } = await enrich(owner, hash);

  expect(body.status).toBe("enriched");
  expect(await textOf(hash)).toBe("Part 1.\n\nPart 2.\n\nPart 3.");
  expect(await recordOf(hash)).toMatchObject({
    transcription: { truncated: false },
  });
  // Each page is taller than the one before it, so its height says which it is.
  const heights = (step: Step) =>
    provider?.requests
      .filter((r) => r.step === step)
      .map((r) => imagesOf(r).map(jpegHeight)) ?? [];
  const [first = [], ...others] = heights("transcribe");
  expect([first, ...others].map((b) => b.length)).toEqual([10, 10, 3]);
  const all = [first, ...others].flat();
  expect(all).toEqual([...new Set(all)].sort((a, b) => a - b));
  expect(heights("understand")).toEqual([first]);
});

test("pages without words add nothing to a Transcription", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [INVOICE.understand],
      transcribe: ["First.", "[no text]", "Last."],
    }),
    { filename: "long.pdf", content: longPdf(21) },
  );

  await enrich(await open(), hash);

  expect(await textOf(hash)).toBe("First.\n\nLast.");
});

test("a Transcription missing some pages is kept, recorded as incomplete, and says so", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [INVOICE.understand],
      transcribe: ["First.", failure, "Last."],
    }),
    { filename: "long.pdf", content: longPdf(21) },
  );

  const { status, body } = await enrich(await open(), hash);

  expect(status).toBe(200);
  expect(body.problem).toContain("pages 11–20");
  expect(await textOf(hash)).toBe("First.\n\nLast.");
  expect(await recordOf(hash)).toMatchObject({
    transcription: { truncated: true },
  });
});

test("a Document isn't said to have no text while some of its pages couldn't be read", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [INVOICE.understand],
      transcribe: ["[no text]", failure],
    }),
    { filename: "long.pdf", content: longPdf(11) },
  );

  const { body } = await enrich(await open(), hash);

  expect(body.transcription).toBeNull();
  expect(body.problem).toContain("page 11");
  expect(await textOf(hash)).toBeNull();
});

test("a Transcription with any pages cut off is recorded as incomplete", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [INVOICE.understand],
      transcribe: [() => completion("Fir", "length"), "Last."],
    }),
    { filename: "long.pdf", content: longPdf(11) },
  );

  await enrich(await open(), hash);

  expect(await textOf(hash)).toBe("Fir\n\nLast.");
  expect(asked("transcribe")).toBe(2);
  expect(await recordOf(hash)).toMatchObject({
    transcription: { truncated: true, finish_reason: "length" },
  });
});

test("a re-reading that couldn't read some pages keeps the text there was", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [INVOICE.understand],
      transcribe: ["First.", failure],
    }),
    {
      filename: "long.pdf",
      content: longPdf(11),
      title: "Old",
      transcription: "The whole text.",
    },
  );

  const { body } = await enrich(await open(), hash);

  expect(body.problem).toContain("page 11");
  expect(await textOf(hash)).toBe("The whole text.");
});

test("a PDF whose pages can't be drawn fails saying so, and nothing is sent", async () => {
  const hash = await libraryOf(INVOICE, {
    filename: "broken.pdf",
    content: "%PDF-1.4 nothing",
  });

  const cli = await writer.run(library, ["enrich", hash]);
  expect(cli.stderr).toContain("pages of broken.pdf couldn't be drawn");
  const { status, body } = await enrich(await open(), hash);

  expect(status).toBe(500);
  expect(body.error).toContain("pages of broken.pdf couldn't be drawn");
  expect(steps()).toEqual([]);
});

// ---- only one step working -------------------------------------------------

test("details without text are saved, and the text can be read on its own", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [INVOICE.understand],
      transcribe: [failure, INVOICE.transcribe],
    }),
  );
  let owner = await open();

  const first = await enrich(owner, hash);

  expect(first.status).toBe(200);
  expect(first.body).toMatchObject({
    status: "enriched",
    title: "Invoice",
    transcription: null,
  });
  expect(first.body.problem).toContain("503");
  expect(await textOf(hash)).toBeNull();

  const retried = await enrich(owner, hash, "text");

  expect(retried.body).toMatchObject({
    title: "Invoice",
    transcription: { readBy: "gemma" },
  });
  expect(asked("understand")).toBe(1);
  owner = await open(reader);
  expect((await owner.search("4711"))[0]?.hash).toBe(hash);
});

test("text without details is saved and searchable, and the details can be read on their own", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [failure, INVOICE.understand],
      transcribe: [INVOICE.transcribe],
    }),
  );
  let owner = await open();

  const first = await enrich(owner, hash);

  expect(first.status).toBe(200);
  expect(first.body).toMatchObject({
    status: "imported",
    title: null,
    transcription: { readBy: "gemma" },
  });
  expect(first.body.problem).toContain("503");
  expect((await owner.search("4711"))[0]?.hash).toBe(hash);

  await enrich(owner, hash, "details");

  expect(asked("transcribe")).toBe(1);
  owner = await open(reader);
  expect(await owner.documents()).toMatchObject([
    { status: "enriched", title: "Invoice", transcription: {} },
  ]);
  expect((await owner.browse()).organizations).toMatchObject([
    { displayName: "Nordhaus AG" },
  ]);
  expect(await textOf(hash)).toBe("Invoice no. 4711");
});

for (const [broken, title, text] of [
  ["transcribe", "Invoice", "Old text"],
  ["understand", "Old title", "Invoice no. 4711"],
] as const)
  test(`a re-reading that can't ${broken} replaces the other half, and each half says which model made it`, async () => {
    const hash = await libraryOf(
      ({ step }) => (step === broken ? failure() : INVOICE),
      {
        title: "Old title",
        transcription: "Old text",
        transcriptionTruncated: false,
        readBy: { model: "old", baseUrl: "https://old.test/v1", at: "" },
      },
    );

    const { status, body } = await enrich(await open(), hash);

    expect(status).toBe(200);
    expect(body.problem).toContain("kept");
    const [details, words] =
      broken === "transcribe" ? ["gemma", "old"] : ["old", "gemma"];
    expect((await (await open(reader)).documents())[0]).toMatchObject({
      status: "enriched",
      title,
      readBy: details,
      transcription: { readBy: words },
    });
    expect(await textOf(hash)).toBe(text);
    expect(await recordOf(hash)).toMatchObject({
      enrichment: { model: details },
      transcription: { model: words },
    });
  });

test("a re-reading that fails altogether removes nothing", async () => {
  const hash = await libraryOf(failure, {
    title: "Old title",
    transcription: "Old text",
  });
  const before = await recordOf(hash);

  expect((await enrich(await open(), hash)).status).toBe(500);

  expect(await recordOf(hash)).toEqual(before);
  expect(await textOf(hash)).toBe("Old text");
});

test("a step nobody has heard of is refused, and nothing is sent", async () => {
  const hash = await libraryOf(INVOICE);
  const owner = await open();

  const res = await owner.send("POST", `/api/documents/${hash}/enrich?only=x`);

  expect(res.status).toBe(400);
  expect(steps()).toEqual([]);
});

// ---- the CLI ----------------------------------------------------------------

test("enrich saves the step that worked, and --only retries the other", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [INVOICE.understand],
      transcribe: [failure, INVOICE.transcribe],
    }),
  );

  const first = await writer.run(library, ["enrich", hash]);
  expect(first.stdout).toContain(`enriched   ${hash.slice(0, 12)}  Invoice`);
  expect(first.stderr).toContain("503");
  expect((await reader.run(library, ["show", hash])).stdout).toContain(
    `zayla enrich ${hash} --only text`,
  );

  const retried = await writer.run(library, ["enrich", hash, "--only", "text"]);
  expect(retried.exitCode).toBe(0);
  expect(asked("understand")).toBe(1);
  expect(await textOf(hash)).toBe("Invoice no. 4711");
});

test("enrich with no hash reads only the details of a Document that has its text, and leaves one with details alone", async () => {
  const hash = await libraryOf(
    inTurn({
      understand: [failure, INVOICE.understand],
      transcribe: [INVOICE.transcribe],
    }),
  );
  await writeDocument(library, {
    filename: "old.png",
    content: "read before",
    title: "Read before without text",
  });

  const first = await writer.run(library, ["enrich"]);
  expect(first.stderr).toContain(`failed     ${hash.slice(0, 12)}`);
  expect((await reader.run(library, ["show", hash])).stdout).toContain(
    `zayla enrich ${hash} --only details`,
  );
  await writer.run(library, ["enrich"]);

  expect(steps().sort()).toEqual(["transcribe", "understand", "understand"]);
  expect(await recordOf(hash)).toMatchObject({ status: "enriched" });
});

test("enrich --only text on a Document not yet read says the text was read", async () => {
  const hash = await libraryOf(INVOICE);

  const run = await writer.run(library, ["enrich", hash, "--only", "text"]);

  expect(run.stderr).toBe("");
  expect(run.stdout).toContain(`text read  ${hash.slice(0, 12)}`);
  expect(steps()).toEqual(["transcribe"]);
});

test("enrich refuses an --only it doesn't know, or one naming no Document", async () => {
  const hash = await libraryOf(INVOICE);

  for (const args of [
    [hash, "--only", "title"],
    ["--only", "text"],
  ]) {
    const run = await writer.run(library, ["enrich", ...args]);
    expect(run.exitCode).toBe(1);
    expect(run.stderr).toContain("--only");
  }
  expect(steps()).toEqual([]);
});

// ---- connected agents ---------------------------------------------------------

test("an agent can tell a Document whose text wasn't read from one that has no text", async () => {
  const wordless = await libraryOf(reading({ title: { EN: "Beach photo" } }));
  const unread = await writeDocument(library, {
    filename: "old.png",
    content: "read before",
    title: "Read before without text",
  });
  await writeUser(library, { username: "agent", password: "correct horse" });
  const read = await writer.run(library, [
    "enrich",
    wordless,
    "--base-url",
    provider?.baseUrl ?? "",
    "--model",
    "gemma",
  ]);
  expect(read.stderr).toBe("");
  zayla = await reader.start(library, {
    zaylaUrl: "https://zayla.example.com",
  });
  const agent = await connectedAgent(zayla, "correct horse");
  const call = async (name: string, hash: string) => {
    const called = await agent.callTool({ name, arguments: { hash } });
    return JSON.parse((called.content as { text: string }[])[0]?.text ?? "");
  };
  try {
    expect(await call("get_transcription", wordless)).toEqual({
      hash: wordless,
      text: "",
      complete: true,
    });
    expect(await call("get_transcription", unread)).toEqual({
      hash: unread,
      text: null,
      complete: null,
    });
    expect((await call("get_document", wordless)).transcription).toEqual({
      exists: true,
      empty: true,
      complete: true,
    });
    expect((await call("get_document", unread)).transcription).toEqual({
      exists: false,
      empty: null,
      complete: null,
    });
    const { tools } = await agent.listTools();
    expect(
      tools.find((t) => t.name === "get_transcription")?.description,
    ).toContain("no transcription yet");
  } finally {
    await agent.close();
  }
});
