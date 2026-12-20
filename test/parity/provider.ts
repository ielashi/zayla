/**
 * A fake Provider: an OpenAI-compatible server the harness starts, answering
 * `POST /v1/chat/completions` with the reply a test gives and `GET /v1/models`
 * with the models it names, and keeping every completion request it was sent.
 * A user file points at it with `writeUser(…, { provider: { baseUrl, model } })`.
 */

/** A completion request the fake Provider was sent. */
export type ProviderRequest = {
  path: string;
  /** The `Authorization` header, if any. */
  authorization: string | null;
  /** The JSON body. */
  body: {
    model?: string;
    messages?: { role: string; content: unknown }[];
    [key: string]: unknown;
  };
};

/**
 * How the fake Provider answers a completion: the message content as text
 * (with `finish_reason` "stop"), or a whole `Response`, such as an error.
 */
export type Reply = string | Response;

export type FakeProvider = {
  /** Its endpoint, up to and including `/v1`, as a user file names it. */
  baseUrl: string;
  /** Every completion request it was sent, in order. */
  requests: ProviderRequest[];
  stop: () => Promise<void>;
};

/** Start a fake Provider on a port the system picks. */
export function startFakeProvider(
  options: {
    /** The answer to each completion, or a function choosing it per request. */
    reply?: Reply | ((request: ProviderRequest) => Reply);
    /** The model ids `GET /v1/models` lists. */
    models?: string[];
  } = {},
): FakeProvider {
  const requests: ProviderRequest[] = [];
  const server = Bun.serve({
    port: 0,
    routes: {
      "/v1/models": () =>
        Response.json({
          object: "list",
          data: (options.models ?? ["fake-model"]).map((id) => ({
            id,
            object: "model",
          })),
        }),
      "/v1/chat/completions": {
        POST: async (req) => {
          const request: ProviderRequest = {
            path: new URL(req.url).pathname,
            authorization: req.headers.get("Authorization"),
            body: (await req.json()) as ProviderRequest["body"],
          };
          requests.push(request);
          const chosen =
            typeof options.reply === "function"
              ? options.reply(request)
              : (options.reply ?? reading({ title: { EN: "A document" } }));
          return typeof chosen === "string" ? completion(chosen) : chosen;
        },
      },
    },
    fetch: () => new Response("not found", { status: 404 }),
  });
  return {
    baseUrl: `http://127.0.0.1:${server.port}/v1`,
    requests,
    stop: () => server.stop(true),
  };
}

/** A chat completion carrying `content`, ended by the model on its own. */
export function completion(
  content: string,
  finishReason: "stop" | "length" = "stop",
): Response {
  return Response.json({
    id: "chatcmpl-fake",
    object: "chat.completion",
    created: 0,
    model: "fake-model",
    choices: [
      {
        index: 0,
        message: { role: "assistant", content },
        finish_reason: finishReason,
      },
    ],
  });
}

/** Marks where the metadata JSON ends and the Transcription begins in a model's answer. */
const TRANSCRIPTION_SENTINEL = "---TRANSCRIPTION---";

/**
 * What a model answers when it reads a Document as Zayla asks: the metadata
 * as JSON, then the Transcription after its sentinel line. Titles and
 * summaries are by uppercase language code.
 */
export function reading(read: {
  title: Record<string, string>;
  summary?: Record<string, string>;
  people?: string[];
  sender?: { organization?: string; person?: string };
  receiver?: { organization?: string; person?: string };
  deadlines?: { label: string; date: string }[];
  date?: string | null;
  languages?: string[];
  keywords?: string[];
  transcription?: string;
}): string {
  const party = (p?: { organization?: string; person?: string }) => ({
    organization: p?.organization ?? "",
    person: p?.person ?? "",
  });
  const json = JSON.stringify({
    title: read.title,
    people: read.people ?? [],
    sender: party(read.sender),
    receiver: party(read.receiver),
    deadlines: read.deadlines ?? [],
    date: read.date ?? null,
    languages: read.languages ?? ["EN"],
    keywords: read.keywords ?? [],
    summary: read.summary ?? {},
  });
  return read.transcription === undefined
    ? json
    : `${json}\n${TRANSCRIPTION_SENTINEL}\n${read.transcription}`;
}
