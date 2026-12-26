/**
 * What the archive's tests share: files to add, and the calls a browser makes
 * to look through and change a Library. Like every module here, it reaches
 * Zayla only over HTTP.
 */

import { join } from "node:path";
import { parse } from "yaml";
import type { RunningZayla } from "./backend.ts";

/** The smallest PNG there is: one transparent pixel. */
export const PIXEL = Uint8Array.from(
  atob(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
  ),
  (c) => c.charCodeAt(0),
);

/** A PNG of its own: the pixel with `n` appended, so each one is a different Document. */
export const pngNumbered = (n: number): Uint8Array =>
  new Uint8Array([...PIXEL, n]);

/**
 * A valid PDF of `pages` blank US-letter pages: a catalog, a page tree, the
 * pages, and a cross-reference table giving each object's byte offset, which
 * is all a renderer asks of one. `note` goes in a comment, making it a PDF of its own.
 * `size` is another width and height for the pages, in points.
 */
export function pdfOf(pages: number, note = "", size = "612 792"): string {
  const kids = Array.from({ length: pages }, (_, i) => `${i + 3} 0 R`);
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    `<< /Type /Pages /Kids [${kids.join(" ")}] /Count ${pages} >>`,
    ...kids.map(
      () => `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${size}] >>`,
    ),
  ];
  let body = `%PDF-1.4\n%${note}\n`;
  const offsets: number[] = [];
  objects.forEach((o, i) => {
    offsets.push(body.length);
    body += `${i + 1} 0 obj\n${o}\nendobj\n`;
  });
  const xref = body.length;
  body += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const o of offsets) body += `${String(o).padStart(10, "0")} 00000 n \n`;
  body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return body;
}

/** Whether these bytes are a JPEG, by its magic number; never its pixels. */
export const isJpeg = (bytes: ArrayBuffer): boolean => {
  const b = new Uint8Array(bytes);
  return b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff;
};

/** A JPEG's width and height, as its start-of-frame marker says. */
export function jpegSize(jpeg: ArrayBuffer): [number, number] {
  const bytes = Buffer.from(jpeg);
  let at = 2;
  while (at + 9 < bytes.length) {
    const marker = bytes[at + 1] ?? 0;
    if (marker >= 0xc0 && marker <= 0xc3)
      return [bytes.readUInt16BE(at + 7), bytes.readUInt16BE(at + 5)];
    at += 2 + bytes.readUInt16BE(at + 2);
  }
  throw new Error("not a JPEG");
}

/** A Document as the API gives it. */
export type ApiDocument = {
  hash: string;
  filename: string;
  mime: string;
  ext: string;
  bytes: number;
  addedAt: string;
  status: string;
  title: string | null;
  people: string[];
  date: string | null;
  readDate: string | null;
  dateSetByOwner: boolean;
  languages: string[];
  keywords: string[];
  summary: string | null;
  sender: { organization: string; person: string } | null;
  receiver: { organization: string; person: string } | null;
  names: { name: string; kind: string; id: number }[];
  readBy: string | null;
  transcription: { readBy: string | null } | null;
  pages: number | null;
};

/** One entity as a browse list gives it. */
export type ApiEntity = { id: number; displayName: string; documents: number };

/** What `GET /api/entities` gives. */
export type ApiBrowse = {
  organizations: (ApiEntity & { people: ApiEntity[] })[];
  people: ApiEntity[];
  shortcuts: (ApiEntity & { path: string })[];
  duplicates: { kind: string; entities: [ApiEntity, ApiEntity] }[];
  me: number | null;
};

/** What `GET /api/entities/:id` gives. */
export type ApiEntityPage = {
  id: number;
  kind: "person" | "organization";
  displayName: string;
  documents: number;
  variants: string[];
  affiliations: { id: number; displayName: string }[];
  mergedNames: { id: number; displayName: string }[];
  suspected: ApiEntity[];
  roles: { role: string; hashes: string[] }[];
};

/** What `GET /api/search` gives for one Document. */
export type ApiSearchHit = {
  hash: string;
  tier: 1 | 2 | 3;
  snippet: { text: string; marks: [number, number][] } | null;
};

/** A signed-in browser at one running Zayla. */
export type Browser = {
  get(path: string): Promise<Response>;
  /** GET `path` and read its JSON, failing on anything but 200. */
  json<T>(path: string): Promise<T>;
  send(method: string, path: string, body?: unknown): Promise<Response>;
  /** Add files as the gallery's drop zone does. */
  upload(
    files: { name: string; content: string | Uint8Array }[],
  ): Promise<Response>;
  documents(): Promise<ApiDocument[]>;
  browse(): Promise<ApiBrowse>;
  entity(id: number): Promise<ApiEntityPage>;
  search(query: string): Promise<ApiSearchHit[]>;
};

/** A browser at `zayla`, sending `cookie`. */
export function browser(zayla: RunningZayla, cookie: string): Browser {
  const get = (path: string) =>
    fetch(`${zayla.url}${path}`, { headers: { Cookie: cookie } });
  const json = async <T>(path: string): Promise<T> => {
    const res = await get(path);
    if (res.status !== 200)
      throw new Error(`GET ${path} answered ${res.status}`);
    return (await res.json()) as T;
  };
  return {
    get,
    json,
    send: (method, path, body) =>
      fetch(`${zayla.url}${path}`, {
        method,
        headers: {
          Cookie: cookie,
          ...(body === undefined ? {} : { "Content-Type": "application/json" }),
        },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      }),
    upload(files) {
      const form = new FormData();
      for (const f of files)
        form.append("files", new File([f.content], f.name));
      return fetch(`${zayla.url}/api/documents`, {
        method: "POST",
        headers: { Cookie: cookie },
        body: form,
      });
    },
    documents: () => json<ApiDocument[]>("/api/documents"),
    browse: () => json<ApiBrowse>("/api/entities"),
    entity: (id) => json<ApiEntityPage>(`/api/entities/${id}`),
    search: (query) =>
      json<ApiSearchHit[]>(`/api/search?q=${encodeURIComponent(query)}`),
  };
}

/** A Library file, parsed as YAML; null when it isn't there. */
export async function readYaml<T = Record<string, unknown>>(
  library: string,
  path: string,
): Promise<T | null> {
  const file = Bun.file(join(library, path));
  return (await file.exists()) ? (parse(await file.text()) as T) : null;
}

/** The Library's `naming.yaml`, as it means. */
export type Naming = {
  next_id: number;
  people: { id: number; name: string; variants: string[] }[];
  organizations: { id: number; name: string; variants: string[] }[];
  merges: {
    absorbed: number;
    survivor: number;
    chosen_name?: string;
    replaced_name?: string;
    adopted_name?: string;
  }[];
};
