import { expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import { browser, isJpeg, jpegSize, PIXEL, pdfOf } from "./archive.ts";
import { type RunningZayla, reader } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, writeDocument, writeUser } from "./library.ts";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

/** A server over a Library `seed` writes, and a browser signed in to it. */
async function signedInOver(seed: (library: string) => Promise<void>) {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  await seed(library);
  zayla = await reader.start(library);
  return browser(zayla, cookie);
}

test("a Document's details carry its catalog fields and everything its Enrichment read", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "Mietvertrag.pdf",
      content: pdfOf(2, "lease"),
      texts: {
        EN: { title: "Apartment lease", summary: "A rental contract." },
      },
      languages: ["DE"],
      date: "2024-03-01",
      sender: { organization: "Hausverwaltung Müller", person: "Hans Müller" },
      receiver: { person: "Jane Doe" },
      people: ["Erika Muster"],
      keywords: ["Mietvertrag", "Kaution"],
      // Held by files earlier versions wrote; shown nowhere.
      deadlines: [{ label: "Pay the deposit", date: "2024-03-15" }],
      readBy: {
        model: "vision-model-1",
        baseUrl: "https://models.example.net/v1",
        at: "2024-03-02T10:00:00.000Z",
      },
    });
  });

  const [doc] = await owner.documents();
  expect(doc).toEqual({
    hash,
    filename: "Mietvertrag.pdf",
    mime: "application/pdf",
    ext: "pdf",
    bytes: pdfOf(2, "lease").length,
    addedAt: expect.any(String),
    status: "enriched",
    title: "Apartment lease",
    people: ["Erika Muster"],
    date: "2024-03-01",
    readDate: "2024-03-01",
    dateSetByOwner: false,
    languages: ["DE"],
    keywords: ["Mietvertrag", "Kaution"],
    summary: "A rental contract.",
    sender: { organization: "Hausverwaltung Müller", person: "Hans Müller" },
    receiver: { organization: "", person: "Jane Doe" },
    names: [
      { name: "Hausverwaltung Müller", kind: "organization", id: 1 },
      { name: "Hans Müller", kind: "person", id: 2 },
      { name: "Jane Doe", kind: "person", id: 3 },
      { name: "Erika Muster", kind: "person", id: 4 },
    ],
    readBy: "vision-model-1",
    transcription: null,
    pages: 2,
  });
});

test("a Document still waiting to be read has its catalog fields and nothing invented", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "scan.png",
      content: PIXEL,
    });
  });

  expect(await owner.documents()).toEqual([
    {
      hash,
      filename: "scan.png",
      mime: "image/png",
      ext: "png",
      bytes: PIXEL.length,
      addedAt: expect.any(String),
      status: "imported",
      title: null,
      people: [],
      date: null,
      readDate: null,
      dateSetByOwner: false,
      languages: [],
      keywords: [],
      summary: null,
      sender: null,
      receiver: null,
      names: [],
      readBy: null,
      transcription: null,
      pages: 1,
    },
  ]);
});

test("Documents are listed newest filed first", async () => {
  const owner = await signedInOver(async (library) => {
    for (const name of ["first", "second", "third"]) {
      await writeDocument(library, { filename: `${name}.pdf`, content: name });
      await Bun.sleep(5);
    }
  });

  expect((await owner.documents()).map((d) => d.filename)).toEqual([
    "third.pdf",
    "second.pdf",
    "first.pdf",
  ]);
});

test("a type with no pages reports none", async () => {
  const owner = await signedInOver(async (library) => {
    await writeDocument(library, { filename: "notes.txt", content: "notes" });
  });

  const [doc] = await owner.documents();
  expect(doc?.mime).toStartWith("text/plain");
  expect(doc?.pages).toBe(null);
});

// ---- the Original ------------------------------------------------------------

test("an Original opens byte for byte, by its hash or a prefix of it, with its type", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "receipt.png",
      content: PIXEL,
    });
  });

  for (const ref of [hash, hash.slice(0, 12)]) {
    const res = await owner.get(`/api/documents/${ref}/original`);
    expect(res.status).toBe(200);
    expect(res.headers.get("Content-Type")).toStartWith("image/png");
    expect(res.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(res.headers.get("Content-Disposition")).toBe(
      'inline; filename="receipt.png"',
    );
    expect(res.headers.get("Content-Security-Policy")).toBe(null);
    expect(new Uint8Array(await res.arrayBuffer())).toEqual(PIXEL);
  }
  expect(
    (await owner.get(`/api/documents/${"0".repeat(64)}/original`)).status,
  ).toBe(404);
});

test("an Original's filename is given encoded, so any name survives the header", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: 'Brief "März" #1.pdf',
      content: "%PDF-1.4 a letter",
    });
  });

  const res = await owner.get(`/api/documents/${hash}/original`);
  expect(res.headers.get("Content-Disposition")).toBe(
    `inline; filename="${encodeURIComponent('Brief "März" #1.pdf')}"`,
  );
});

test.each([
  ["a page", "old.html", "<html><script></script></html>"],
  ["an XML file", "old.xml", "<?xml version='1.0'?><x/>"],
  ["an SVG", "old.svg", "<svg xmlns='http://www.w3.org/2000/svg'/>"],
  ["a text file", "notes.txt", "notes"],
])(
  "%s already in the Library is only ever downloaded, and runs nothing",
  async (_, filename, content) => {
    let hash = "";
    const owner = await signedInOver(async (library) => {
      hash = await writeDocument(library, { filename, content });
    });

    const res = await owner.get(`/api/documents/${hash}/original`);
    expect(res.status).toBe(200);
    expect(res.headers.get("Content-Disposition")).toStartWith("attachment");
    expect(res.headers.get("Content-Security-Policy")).toContain("sandbox");
    expect(res.headers.get("X-Content-Type-Options")).toBe("nosniff");
  },
);

test.each(["original", "thumb", "pages/1"])(
  "an SVG already in the Library runs nothing at %s",
  async (route) => {
    let hash = "";
    const owner = await signedInOver(async (library) => {
      hash = await writeDocument(library, {
        filename: "old.svg",
        content: "<svg xmlns='http://www.w3.org/2000/svg'/>",
      });
    });

    const res = await owner.get(`/api/documents/${hash}/${route}`);
    expect(res.status).toBe(200);
    expect(res.headers.get("Content-Disposition")).toStartWith("attachment");
    expect(res.headers.get("Content-Security-Policy")).toContain("sandbox");
  },
);

// ---- the Transcription -------------------------------------------------------

test("a Transcription is served as text, exactly as written, and is not found when there is none", async () => {
  let read = "";
  let unread = "";
  const text = "Rechnung Nr. 4711\n\nBetrag: 120,00 €\n";
  const owner = await signedInOver(async (library) => {
    read = await writeDocument(library, {
      filename: "invoice.pdf",
      content: "an invoice",
      title: "Invoice",
      transcription: text,
    });
    unread = await writeDocument(library, {
      filename: "photo.jpg",
      content: "a photo",
    });
  });

  const res = await owner.get(
    `/api/documents/${read.slice(0, 12)}/transcription`,
  );
  expect(res.status).toBe(200);
  expect(res.headers.get("Content-Type")).toStartWith("text/plain");
  expect(res.headers.get("Content-Type")).toContain("charset=utf-8");
  expect(await res.text()).toBe(text);

  expect(
    (await owner.get(`/api/documents/${unread}/transcription`)).status,
  ).toBe(404);
});

// ---- thumbnails and pages --------------------------------------------------------

test("a PDF's thumbnail is a JPEG, and an image's is the image itself", async () => {
  let pdf = "";
  let png = "";
  const owner = await signedInOver(async (library) => {
    pdf = await writeDocument(library, {
      filename: "letter.pdf",
      content: pdfOf(2),
    });
    png = await writeDocument(library, {
      filename: "shot.png",
      content: PIXEL,
    });
  });

  const thumb = await owner.get(`/api/documents/${pdf.slice(0, 12)}/thumb`);
  expect(thumb.status).toBe(200);
  expect(thumb.headers.get("Content-Type")).toBe("image/jpeg");
  expect(isJpeg(await thumb.arrayBuffer())).toBe(true);

  const image = await owner.get(`/api/documents/${png}/thumb`);
  expect(image.status).toBe(200);
  expect(image.headers.get("Content-Type")).toStartWith("image/png");
  expect(new Uint8Array(await image.arrayBuffer())).toEqual(PIXEL);
});

test("a Document with nothing to draw has no thumbnail", async () => {
  let text = "";
  let broken = "";
  const owner = await signedInOver(async (library) => {
    text = await writeDocument(library, {
      filename: "notes.txt",
      content: "notes",
    });
    broken = await writeDocument(library, {
      filename: "broken.pdf",
      content: "%PDF-1.4 nothing a renderer can read",
    });
  });

  expect((await owner.get(`/api/documents/${text}/thumb`)).status).toBe(404);
  expect((await owner.get(`/api/documents/${broken}/thumb`)).status).toBe(404);
  expect(
    (await owner.get(`/api/documents/${"0".repeat(64)}/thumb`)).status,
  ).toBe(404);
});

test("each page of a PDF is served as a JPEG, and nothing past them", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "letter.pdf",
      content: pdfOf(2),
    });
  });

  for (const n of [1, 2]) {
    const res = await owner.get(`/api/documents/${hash}/pages/${n}`);
    expect(res.status).toBe(200);
    expect(res.headers.get("Content-Type")).toBe("image/jpeg");
    expect(isJpeg(await res.arrayBuffer())).toBe(true);
  }
  for (const path of [
    `${hash}/pages/0`,
    `${hash}/pages/3`,
    `${hash}/pages/one`,
    `${hash}/pages/01`,
    `${"0".repeat(64)}/pages/1`,
  ])
    expect((await owner.get(`/api/documents/${path}`)).status).toBe(404);
});

test("a page too tall to draw at full width is drawn smaller, and whole", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "receipt.pdf",
      content: pdfOf(1, "", "100 1000"),
    });
  });

  const page = await owner.get(`/api/documents/${hash}/pages/1`);
  expect(page.status).toBe(200);
  // At the usual 1600 wide it would be 16000 tall.
  const [width, height] = jpegSize(await page.arrayBuffer());
  expect(width * height).toBeLessThanOrEqual(10_000_000);
  expect(height / width).toBeCloseTo(10, 1);

  const thumb = await owner.get(`/api/documents/${hash}/thumb`);
  expect(jpegSize(await thumb.arrayBuffer())).toEqual([48, 480]);
});

test("an image's one page is its Original", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "shot.png",
      content: PIXEL,
    });
  });

  const page = await owner.get(`/api/documents/${hash}/pages/1`);
  expect(page.status).toBe(200);
  expect(page.headers.get("Content-Type")).toStartWith("image/png");
  expect(new Uint8Array(await page.arrayBuffer())).toEqual(PIXEL);
  expect((await owner.get(`/api/documents/${hash}/pages/2`)).status).toBe(404);
});

test("a type with no pages has none to serve", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "notes.txt",
      content: "notes",
    });
  });

  expect((await owner.get(`/api/documents/${hash}/pages/1`)).status).toBe(404);
});

test("a page and a thumbnail are drawn once: asked for again, they are served without the Original", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "letter.pdf",
      content: pdfOf(2),
    });
  });
  const draw = async (path: string) => {
    const res = await owner.get(`/api/documents/${hash}/${path}`);
    return {
      status: res.status,
      bytes: new Uint8Array(await res.arrayBuffer()),
    };
  };
  const page = await draw("pages/2");
  const thumb = await draw("thumb");
  expect(page.status).toBe(200);
  expect(thumb.status).toBe(200);

  // With the Original gone, drawing again could only fail.
  await rm(join(library, "objects", `${hash}.pdf`));
  expect(await draw("pages/2")).toEqual(page);
  expect(await draw("thumb")).toEqual(thumb);
});

test("what has been drawn is disposable: with derived/ deleted, pages are drawn again", async () => {
  let hash = "";
  const owner = await signedInOver(async (library) => {
    hash = await writeDocument(library, {
      filename: "letter.pdf",
      content: pdfOf(2),
    });
  });
  expect((await owner.get(`/api/documents/${hash}/pages/2`)).status).toBe(200);

  await rm(join(library, "derived", hash), { recursive: true, force: true });

  const again = await owner.get(`/api/documents/${hash}/pages/2`);
  expect(again.status).toBe(200);
  expect(isJpeg(await again.arrayBuffer())).toBe(true);
});

// ---- the gate ----------------------------------------------------------------

test("without a session, nothing about a Document is given", async () => {
  library = await newLibrary();
  await writeUser(library, { username: "owner" });
  const hash = await writeDocument(library, {
    filename: "letter.pdf",
    content: pdfOf(1),
    title: "Letter",
    transcription: "Dear owner",
  });
  zayla = await reader.start(library);

  for (const path of [
    "/api/documents",
    `/api/documents/${hash}/original`,
    `/api/documents/${hash}/thumb`,
    `/api/documents/${hash}/pages/1`,
    `/api/documents/${hash}/transcription`,
    "/api/search?q=letter",
  ]) {
    const res = await fetch(`${zayla.url}${path}`);
    expect(res.status).toBe(401);
    expect(await res.json()).toEqual({ error: "unauthorized" });
  }
});
