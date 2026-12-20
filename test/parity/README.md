# Parity harness

A black-box suite that defines how Zayla's backend behaves, so the same tests
can run against the TypeScript backend and the Rust one
([ADR 0005](../../docs/adr/0005-the-backend-is-rewritten-in-rust.md)). It talks
to Zayla only at the process boundary: it writes a Library folder, starts the
server or runs the CLI from a command, drives it over HTTP, MCP or argv, and
checks the responses and the Library files afterwards. **Nothing here may
import from `src/`.**

## Running it

```sh
bun run parity                 # against the TypeScript backend
```

Point it at another backend with environment variables. Each takes a command
as words separated by spaces or as a JSON array:

| Variable | What it sets |
|---|---|
| `PARITY_SERVER` | The server command for both backends. Run with a port appended (`0` for any). |
| `PARITY_CLI` | The CLI command for both backends. Run with the CLI's arguments appended. |
| `PARITY_WRITER_SERVER`, `PARITY_WRITER_CLI` | Override them for `writer`, the backend that changes the Library. |
| `PARITY_READER_SERVER`, `PARITY_READER_CLI` | Override them for `reader`, the backend that checks it. |

Unset, every command runs the TypeScript backend (`bun src/cli.ts …`). The four
pairings:

```sh
bun run parity                                                        # TS alone
PARITY_SERVER="zayla serve" PARITY_CLI="zayla" bun run parity         # Rust alone
PARITY_READER_SERVER="zayla serve" PARITY_READER_CLI="zayla" bun run parity   # TS writes, Rust reads
PARITY_WRITER_SERVER="zayla serve" PARITY_WRITER_CLI="zayla" bun run parity   # Rust writes, TS reads
```

## Against the Rust backend

The Rust backend lives in the Cargo workspace at the repository's root
(`crates/core`, `crates/server`, `crates/cli`; the binary is `zayla`). Until
it reaches parity it fails some of the harness, so its run is checked against
[`expected-failures.txt`](expected-failures.txt), one test per line, named
`<file> > <describe blocks> > <test>`:

```sh
bun run parity:rust            # build target/debug/zayla, run the harness against it, check the list
bun run parity:rust --update   # rewrite the list to exactly the tests that fail now
```

The run fails when a test not on the list fails, when a test on the list
passes, or when the list names a test that doesn't exist, so the list can only
shrink:

- When your change makes a test pass, delete its line. Each line stands
  alone, so changes that fix different tests don't collide.
- When a new harness test is added that Rust doesn't pass yet, add its line,
  or run `--update` and check the diff only adds lines.

`PARITY_SERVER` and `PARITY_CLI`, when set, override `target/debug/zayla`.
`cargo build` runs `bun build` for the frontend the binary embeds, so it needs
`bun install` first.

A backend is started with only `PATH`, `LIBRARY_DIR` and, when a test names
them, `ZAYLA_URL` and `OPENROUTER_BASE_URL` (where it reaches OpenRouter,
pointed at a fake one) in its environment. A server must print the address it
serves at as the first URL on its standard output and stop on SIGTERM. With no
user in the Library, it prints its Setup code (`XXXX-XXXX-XXXX`) on its
standard output too, and with one, prints none.

## Writing a test

Add a `*.test.ts` file here; each area of the backend gets its own file. The
helpers each live in their own module:

| Module | What it gives a test |
|---|---|
| `backend.ts` | `writer` and `reader`: `start(library, { zaylaUrl, openRouterUrl })` a server (whose `output()` is what it has printed), `run(library, args, { input })` the CLI. `signIn` with a password. |
| `library.ts` | The Library fixture writer: `newLibrary`, `writeDocument`, `writeNaming`, `writeUser` (which writes a session and returns its `cookie`, plus passkeys and a Provider). |
| `provider.ts` | `startFakeProvider`, an OpenAI-compatible `/v1/chat/completions` and `/v1/models`, recording requests; `reading(…)` builds a model's answer. |
| `passkey.ts` | `PasskeyDevice`, a software authenticator (`register`, `assert`, `stored`; `backedUp` or not, `verifiesUser` or not), and `signInWithPasskey`. |
| `agent.ts` | `connectedAgent`, an MCP client connected through the whole OAuth flow. |
| `archive.ts` | Files to add (`PIXEL`, `pdfOf`), `isJpeg`, `browser` (a signed-in browser's calls: `documents`, `upload`, `browse`, `entity`, `search`, `send`), `readYaml` and the API's types. |

Change the Library through `writer` and check it through `reader`, so the
cross pairings test that each backend reads what the other wrote. A test that
only reads uses `reader`.

Assert on what any backend has to give: status codes, JSON, headers a client
relies on, and the meaning of Library files (parse the YAML, never compare its
bytes). For rendered images, check that a JPEG came back, never its pixels.

```ts
import { afterEach, expect, test } from "bun:test";
import { rm } from "node:fs/promises";
import { type RunningZayla, reader } from "./backend.ts";
import { newLibrary, writeDocument, writeUser } from "./library.ts";

let zayla: RunningZayla | null = null;
let library = "";

afterEach(async () => {
  await zayla?.stop();
  zayla = null;
  await rm(library, { recursive: true, force: true });
});

test("…", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, { username: "owner" });
  const hash = await writeDocument(library, { filename: "a.pdf", content: "…" });
  zayla = await reader.start(library);
  const res = await fetch(`${zayla.url}/api/documents`, { headers: { Cookie: cookie } });
  expect(res.status).toBe(200);
});
```
