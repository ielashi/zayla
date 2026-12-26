/**
 * A fake Provider: an OpenAI-compatible server the harness starts, answering
 * `POST /v1/chat/completions` with the reply a test gives and `GET /v1/models`
 * with the models it names, and keeping every completion request it was sent.
 * A user file points at it with `writeUser(…, { provider: { baseUrl, model } })`.
 */

/**
 * What a completion request asks for: the details as JSON ("understand"), or
 * the Document word for word ("transcribe").
 */
export type Step = "understand" | "transcribe";

/** A completion request the fake Provider was sent. */
export type ProviderRequest = {
  step: Step;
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

/** What a model answers to each step of reading one Document. */
export type Reading = Record<Step, string>;

/**
 * How the fake Provider answers a completion: the message content as text
 * (with `finish_reason` "stop"), a `Reading` holding the text for each step,
 * or a whole `Response`, such as an error.
 */
export type Reply = string | Reading | Response;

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
          const body = (await req.json()) as ProviderRequest["body"];
          const request: ProviderRequest = {
            step: stepOf(body),
            path: new URL(req.url).pathname,
            authorization: req.headers.get("Authorization"),
            body,
          };
          requests.push(request);
          const chosen =
            typeof options.reply === "function"
              ? options.reply(request)
              : (options.reply ?? reading({ title: { EN: "A document" } }));
          if (chosen instanceof Response) return chosen;
          return completion(
            typeof chosen === "string" ? chosen : chosen[request.step],
          );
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

/** Only the details are asked for as JSON. */
export const stepOf = (body: ProviderRequest["body"]): Step =>
  String(body.messages?.[0]?.content).includes("JSON")
    ? "understand"
    : "transcribe";

/** The images a request carries, as data URLs, in order. */
export const imagesOf = (request: ProviderRequest | undefined): string[] =>
  (
    (request?.body.messages?.[1]?.content ?? []) as {
      image_url?: { url: string };
    }[]
  ).flatMap((part) => (part.image_url ? [part.image_url.url] : []));

/**
 * A chat completion carrying `content`, ended by the model on its own unless
 * said otherwise, and costing `cost` if given, as OpenRouter reports it.
 */
export function completion(
  content: string,
  finishReason: "stop" | "length" = "stop",
  cost?: number,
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
    ...(cost === undefined ? {} : { usage: { cost } }),
  });
}

/**
 * What a model answers when it reads a Document as Zayla asks: the details as
 * JSON, and the Transcription, which for a Document without words is
 * `[no text]`. Titles and summaries are by uppercase language code.
 */
export function reading(read: {
  title: Record<string, string>;
  summary?: Record<string, string>;
  people?: string[];
  sender?: { organization?: string; person?: string };
  receiver?: { organization?: string; person?: string };
  date?: string | null;
  languages?: string[];
  keywords?: string[];
  transcription?: string;
}): Reading {
  const party = (p?: { organization?: string; person?: string }) => ({
    organization: p?.organization ?? "",
    person: p?.person ?? "",
  });
  return {
    understand: JSON.stringify({
      title: read.title,
      people: read.people ?? [],
      sender: party(read.sender),
      receiver: party(read.receiver),
      date: read.date ?? null,
      languages: read.languages ?? ["EN"],
      keywords: read.keywords ?? [],
      summary: read.summary ?? {},
    }),
    transcribe: read.transcription ?? "[no text]",
  };
}
