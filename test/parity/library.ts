/**
 * The Library fixture writer: a test writes the Library it needs as files, in
 * the shapes ADR 0003 describes, before starting a backend over it. Nothing
 * here calls into Zayla's own code, so the files are what any backend that
 * keeps a Library the same way has to read.
 */

import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { extname, join } from "node:path";
import { stringify } from "yaml";

/** A new, empty Library folder. */
export function newLibrary(): Promise<string> {
  return mkdtemp(join(tmpdir(), "zayla-library-"));
}

/** A Document as a test describes it; anything left out is as an unread Import leaves it. */
export type DocumentSeed = {
  filename: string;
  /** The Original's bytes. */
  content: string | Uint8Array;
  /** Its title in English, as an Enrichment would write it. */
  title?: string;
  /**
   * Its titles and summaries by uppercase language code, as an Enrichment
   * writes one for each Reading language; `title` is short for `{ EN: … }`.
   */
  texts?: Record<string, { title: string; summary?: string }>;
  /** The languages it is written in, by uppercase code; English by default. */
  languages?: string[];
  /** The date its Enrichment read, yyyy-mm-dd. */
  date?: string;
  sender?: { organization?: string; person?: string };
  receiver?: { organization?: string; person?: string };
  /** The people its Enrichment names, which is what makes a Person appear. */
  people?: string[];
  transcription?: string;
  /** Whether the reading of `transcription` ran out of room; unrecorded by default. */
  transcriptionTruncated?: boolean;
  keywords?: string[];
  /** What earlier versions read; kept in the file, and shown nowhere. */
  deadlines?: { label: string; date: string }[];
  /** Which model read it, the address it was sent to, and when. */
  readBy?: { model: string; baseUrl: string; at: string };
};

const party = (p: DocumentSeed["sender"]) =>
  p ? { organization: p.organization ?? "", person: p.person ?? "" } : null;

/**
 * Write a Document: its Original under `objects/`, then its `document.yaml`
 * (and Transcription, if any) under `about/<hash>/`. Returns its hash.
 */
export async function writeDocument(
  library: string,
  doc: DocumentSeed,
): Promise<string> {
  const bytes =
    typeof doc.content === "string"
      ? new TextEncoder().encode(doc.content)
      : doc.content;
  const hash = new Bun.CryptoHasher("sha256").update(bytes).digest("hex");
  const ext = extname(doc.filename).slice(1).toLowerCase();
  await Bun.write(
    join(library, "objects", ext ? `${hash}.${ext}` : hash),
    bytes,
  );
  const about = join(library, "about", hash);
  if (doc.transcription !== undefined)
    await Bun.write(join(about, "transcription.txt"), doc.transcription);
  const texts = Object.fromEntries(
    Object.entries(
      doc.texts ??
        (doc.title !== undefined ? { EN: { title: doc.title } } : {}),
    ).map(([code, t]) => [code, { title: t.title, summary: t.summary ?? "" }]),
  );
  const enriched = Object.keys(texts).length > 0;
  await Bun.write(
    join(about, "document.yaml"),
    stringify({
      filename: doc.filename,
      ext,
      mime: Bun.file(doc.filename).type.split(";")[0],
      bytes: bytes.length,
      status: enriched ? "enriched" : "imported",
      added_at: new Date().toISOString(),
      ...(enriched
        ? {
            texts,
            languages: doc.languages ?? ["EN"],
            date: doc.date ?? null,
            sender: party(doc.sender),
            receiver: party(doc.receiver),
            ...(doc.keywords ? { keywords: doc.keywords } : {}),
            ...(doc.deadlines ? { deadlines: doc.deadlines } : {}),
            ...(doc.readBy
              ? {
                  enrichment: {
                    model: doc.readBy.model,
                    base_url: doc.readBy.baseUrl,
                    enriched_at: doc.readBy.at,
                  },
                }
              : {}),
          }
        : {}),
      ...(doc.people ? { people: doc.people } : {}),
      ...(doc.transcription !== undefined &&
      doc.transcriptionTruncated !== undefined
        ? {
            transcription: {
              model: doc.readBy?.model ?? "test-model",
              base_url: doc.readBy?.baseUrl ?? "https://models.example.net",
              truncated: doc.transcriptionTruncated,
              finish_reason: doc.transcriptionTruncated ? "length" : "stop",
              chars: doc.transcription.length,
              created_at: new Date().toISOString(),
            },
          }
        : {}),
    }),
  );
  return hash;
}

/** A Person or Organization: its id, the name it is shown under, and its spellings. */
export type EntitySeed = { id: number; name: string; variants?: string[] };

/** A Merge: the name with id `absorbed` answers to the one with id `survivor`. */
export type MergeSeed = { absorbed: number; survivor: number };

/** Write the Library's `naming.yaml`. */
export async function writeNaming(
  library: string,
  naming: {
    people?: EntitySeed[];
    organizations?: EntitySeed[];
    merges?: MergeSeed[];
  },
): Promise<void> {
  const entity = (e: EntitySeed) => ({
    id: e.id,
    name: e.name,
    variants: e.variants ?? [e.name],
  });
  const people = (naming.people ?? []).map(entity);
  const organizations = (naming.organizations ?? []).map(entity);
  await Bun.write(
    join(library, "naming.yaml"),
    stringify({
      next_id:
        Math.max(0, ...[...people, ...organizations].map((e) => e.id)) + 1,
      people,
      organizations,
      merges: naming.merges ?? [],
    }),
  );
}

/** The cookie a browser holds a session in. */
export const SESSION_COOKIE = "zayla_session";

/**
 * A passkey as the user file stores it, in the shape `@simplewebauthn`'s
 * registration gives: what a `PasskeyDevice` hands over as `stored`.
 */
export type PasskeySeed = {
  /** The credential id, base64url. */
  id: string;
  /** The COSE public key, base64url. */
  publicKey: string;
  counter: number;
  transports?: string[];
  deviceType: "singleDevice" | "multiDevice";
  backedUp: boolean;
};

/** A Custom Provider: an OpenAI-compatible server, such as a `FakeProvider`. */
export type ProviderSeed = {
  /** The endpoint, up to and including `/v1`. */
  baseUrl: string;
  model: string;
  apiKey?: string;
};

/** A user as `writeUser` wrote them. */
export type WrittenUser = {
  id: string;
  /** The `Cookie` header that carries the session written for them. */
  cookie: string;
  /** The token in that cookie, which the user file holds only as its hash. */
  token: string;
};

const DAY_MS = 24 * 60 * 60 * 1000;

/**
 * Write a user under `users/<id>.yaml`, signed in with one session whose
 * cookie is returned. They sign in with `password` and `passkeys`, if given;
 * have marked the Person with id `me` as Me, if given; and send Documents to
 * `provider`, if given. Their session is kept as its token's hash, or, with
 * `sessionInClear`, as the token itself, the way versions up to 0.5 wrote it.
 */
export async function writeUser(
  library: string,
  user: {
    username: string;
    password?: string;
    passkeys?: PasskeySeed[];
    /** Uppercase codes in order of preference; the default ones when left out. */
    readingLanguages?: string[];
    me?: number;
    provider?: ProviderSeed;
    sessionInClear?: boolean;
  },
): Promise<WrittenUser> {
  const id = crypto.randomUUID();
  const now = new Date();
  const token = Buffer.from(
    crypto.getRandomValues(new Uint8Array(32)),
  ).toString("base64url");
  await Bun.write(
    join(library, "users", `${id}.yaml`),
    stringify({
      username: user.username,
      display_name: null,
      created_at: now.toISOString(),
      password_hash:
        user.password === undefined
          ? null
          : await Bun.password.hash(user.password, { algorithm: "argon2id" }),
      ...(user.readingLanguages
        ? { reading_languages: user.readingLanguages }
        : {}),
      ...(user.me !== undefined
        ? { me: { person: user.me, marked_at: now.toISOString() } }
        : {}),
      provider: user.provider
        ? {
            kind: "custom",
            base_url: user.provider.baseUrl,
            model: user.provider.model,
            api_key: user.provider.apiKey ?? null,
            chosen_at: now.toISOString(),
          }
        : null,
      passkeys: (user.passkeys ?? []).map((p) => ({
        id: p.id,
        public_key: p.publicKey,
        counter: p.counter,
        transports: p.transports ?? null,
        device_type: p.deviceType,
        backed_up: p.backedUp,
        created_at: now.toISOString(),
        last_used_at: null,
      })),
      sessions: [
        {
          ...(user.sessionInClear
            ? { token }
            : {
                token_sha256: new Bun.CryptoHasher("sha256")
                  .update(token)
                  .digest("hex"),
              }),
          created_at: now.toISOString(),
          expires_at: new Date(now.getTime() + 30 * DAY_MS).toISOString(),
        },
      ],
    }),
  );
  return { id, cookie: `${SESSION_COOKIE}=${token}`, token };
}
