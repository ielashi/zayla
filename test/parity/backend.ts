/**
 * The backends under test, reached only at the process boundary: a server
 * started from a command, and a CLI run from a command. Nothing here imports
 * Zayla's code, so the same tests run against any backend started the same
 * way.
 *
 * A server command is run with a port appended (0 for one the system picks),
 * with the Library's folder in `LIBRARY_DIR` and, when a test names one, the
 * address it is opened at in `ZAYLA_URL`. It prints the address it serves at
 * as the first URL on its standard output and stops on SIGTERM. A CLI command
 * is run with the command's arguments appended and the same environment.
 *
 * There are two backends, so that one can write a Library and another read it:
 * a test changes the Library through `writer` and checks it through `reader`.
 * Both are the TypeScript backend unless the environment says otherwise (see
 * README.md):
 *
 * - `PARITY_SERVER`, `PARITY_CLI`: the commands for both.
 * - `PARITY_WRITER_SERVER`, `PARITY_WRITER_CLI`: override them for `writer`.
 * - `PARITY_READER_SERVER`, `PARITY_READER_CLI`: override them for `reader`.
 *
 * A command is a JSON array of strings, or words separated by spaces.
 */

import { join } from "node:path";

/** The TypeScript backend's CLI. */
const TYPESCRIPT_CLI = [
  "bun",
  // The tests name everything the backend reads; a developer's .env mustn't.
  "--no-env-file",
  join(import.meta.dir, "..", "..", "src", "cli.ts"),
];

/** A command as an environment variable gives it, or null when it is unset. */
export function parseCommand(raw: string | undefined): string[] | null {
  const text = raw?.trim();
  if (!text) return null;
  if (text.startsWith("[")) {
    const parsed: unknown = JSON.parse(text);
    if (
      !Array.isArray(parsed) ||
      parsed.length === 0 ||
      !parsed.every((word) => typeof word === "string")
    )
      throw new Error(`not a command: ${text}`);
    return parsed;
  }
  return text.split(/\s+/);
}

/** A server a test started, at `url` (no trailing slash), until it is stopped. */
export type RunningZayla = {
  url: string;
  stop: () => Promise<void>;
  /** Everything it has printed to its standard output so far. */
  output: () => string;
};

/** How a test sets up a backend beyond its Library. */
export type ServerOptions = {
  /** The address the server is told it is opened at (`ZAYLA_URL`); unset by default. */
  zaylaUrl?: string;
  /** Where it reaches OpenRouter (`OPENROUTER_BASE_URL`), such as a fake one; its default when unset. */
  openRouterUrl?: string;
};

/** What a CLI command did. */
export type CliResult = { exitCode: number; stdout: string; stderr: string };

export type CliOptions = ServerOptions & {
  /** What is typed at its prompts. */
  input?: string;
};

/** One backend: how to start its server and run its CLI. */
export type Backend = {
  /** Start its server over the Library at `library`, once it says where it listens. */
  start(library: string, options?: ServerOptions): Promise<RunningZayla>;
  /** Run its CLI with `args` over the Library at `library`, to the end. */
  run(
    library: string,
    args: string[],
    options?: CliOptions,
  ): Promise<CliResult>;
};

function environment(library: string, options: ServerOptions) {
  return {
    PATH: process.env.PATH,
    LIBRARY_DIR: library,
    ...(options.zaylaUrl ? { ZAYLA_URL: options.zaylaUrl } : {}),
    ...(options.openRouterUrl
      ? { OPENROUTER_BASE_URL: options.openRouterUrl }
      : {}),
  };
}

/** The backend whose server and CLI are run with these commands. */
export function backend(commands: {
  server: string[];
  cli: string[];
}): Backend {
  return {
    async start(library, options = {}) {
      const proc = Bun.spawn([...commands.server, "0"], {
        env: environment(library, options),
        stdout: "pipe",
        stderr: "pipe",
      });
      const stop = async () => {
        proc.kill("SIGTERM");
        // One that won't stop isn't left holding the test until it times out.
        const timer = setTimeout(() => proc.kill("SIGKILL"), 5000);
        await proc.exited;
        clearTimeout(timer);
      };
      try {
        const printed = await listeningAt(proc.stdout);
        return { url: printed.url, stop, output: printed.output };
      } catch (err) {
        proc.kill("SIGKILL");
        const stderr = await new Response(proc.stderr).text();
        throw new Error(`${(err as Error).message}\n${stderr}`);
      }
    },

    async run(library, args, options = {}) {
      const proc = Bun.spawn([...commands.cli, ...args], {
        env: environment(library, options),
        stdin: new TextEncoder().encode(options.input ?? ""),
        stdout: "pipe",
        stderr: "pipe",
      });
      const [stdout, stderr, exitCode] = await Promise.all([
        new Response(proc.stdout).text(),
        new Response(proc.stderr).text(),
        proc.exited,
      ]);
      return { exitCode, stdout, stderr };
    },
  };
}

/** The backend in one role, from the environment, falling back to TypeScript. */
function fromEnvironment(role: "WRITER" | "READER"): Backend {
  const env = process.env;
  const cli =
    parseCommand(env[`PARITY_${role}_CLI`]) ??
    parseCommand(env.PARITY_CLI) ??
    TYPESCRIPT_CLI;
  const server = parseCommand(env[`PARITY_${role}_SERVER`]) ??
    parseCommand(env.PARITY_SERVER) ?? [...TYPESCRIPT_CLI, "serve"];
  return backend({ server, cli });
}

/** The backend a test changes the Library through. */
export const writer: Backend = fromEnvironment("WRITER");

/** The backend a test checks the Library through; also the one for tests that only read. */
export const reader: Backend = fromEnvironment("READER");

/**
 * The address the server says it serves at, read from its output. What it
 * prints after is read on and kept, so the pipe never fills or closes on it.
 */
async function listeningAt(
  output: ReadableStream<Uint8Array<ArrayBuffer>>,
): Promise<{ url: string; output: () => string }> {
  const reader = output.getReader();
  const decoder = new TextDecoder();
  let seen = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done)
      throw new Error(
        `the server stopped before it said where it listens:\n${seen}`,
      );
    seen += decoder.decode(value, { stream: true });
    const url = seen.match(/https?:\/\/\S+/)?.[0];
    if (url) {
      void (async () => {
        for (;;) {
          const { done, value } = await reader.read();
          if (done) return;
          seen += decoder.decode(value, { stream: true });
        }
      })();
      return { url: url.replace(/\/$/, ""), output: () => seen };
    }
  }
}

/**
 * Sign in to `zayla` with a password over HTTP. Returns the `Cookie` header
 * that carries the session.
 */
export async function signIn(
  zayla: RunningZayla,
  password: string,
): Promise<string> {
  const res = await fetch(`${zayla.url}/api/auth/password/login`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ password }),
  });
  const session = res.headers.get("Set-Cookie")?.split(";")[0];
  if (!res.ok || !session)
    throw new Error(`signing in was refused: ${res.status}`);
  return session;
}
