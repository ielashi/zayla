# The backend is rewritten in Rust

The whole backend (the server, the CLI, the Library core, MCP, OAuth and
passkeys) is rewritten in Rust, behind exactly the same HTTP, MCP and CLI
surface and reading and writing exactly the same Library files. The frontend
stays TypeScript, built with `bun build` and embedded in the Rust binary.

The reasons, in order:

1. **Maintainability.** Zayla has one maintainer, who would rather work in Rust
   than keep working in TypeScript.
2. **A future Mac app.** Bun runs only as a separate process, never as a
   library. A Rust core with no HTTP and no async runtime of its own can be
   embedded in a local app directly.
3. **Memory and image size.** The server idles at about 125 MB RSS, and the
   image carries the whole Bun runtime plus `node_modules`. A Rust server is
   estimated at 10–20 MB idle, in a much smaller image.

This is **not** a performance decision. Request CPU is already negligible:
measured on a small Library, 2,000 requests took 0.85 s of CPU including
startup. The time goes to model calls and PDF rendering, and the language
changes neither.

## Strategy

**A big-bang replacement, built beside the TypeScript backend.** The Rust code
lives on main in a Cargo workspace (core, server, CLI), built and tested by CI
from its first commit, and new features freeze until cutover so it never ports
a moving target.

**Parity is a black-box harness.** A single test suite, `test/parity/`, talks
to Zayla only at the process boundary: it writes a Library folder directly,
starts the server or runs the CLI from a command given as a parameter, drives
it over HTTP, MCP or argv, and asserts on responses and on the Library files
afterwards. It never imports backend code, so it runs unchanged against either
backend. It passes against TypeScript before any Rust is written, so the spec
is fixed before the implementation starts.

**Cutover needs four pairings green:** TypeScript alone, Rust alone,
TypeScript writing a Library that Rust reads, and Rust writing one that
TypeScript reads. Since both read each other's files, rolling back is running
the previous image on the same Library. A one-shot `zayla reformat` at cutover
puts every formatting difference in the YAML into a single diff.

The one deliberate change in behaviour: signing in with a passkey requires user
verification, where today it is only preferred.

## Considered Options

**Staying on TypeScript, slimmed with `bun build --compile`.** One binary and a
smaller image, but the same runtime in memory, still not embeddable, and still
the language the maintainer would rather leave.

**A strangler rewrite**, moving one route at a time behind a proxy. Every step
would need both backends to share the Library live, the lock, sessions and
in-memory OAuth state across two processes; the seam would cost more than the
rewrite.

**Rewriting the core only**, called from Bun over FFI. Keeps two languages in
the backend for good, and the server, OAuth and MCP (most of the code) would
still be TypeScript.

**A long-lived rewrite branch.** It would drift from the TypeScript code it
replaces with nothing to notice; on main, CI builds and tests both from the
first commit.

**Generating the frontend's API types from Rust.** One more build step and a
new dependency of the frontend on the backend's language, for a contract the
harness already checks from outside.

## Consequences

**The Library format is the contract, not the code.** Files the Rust backend
writes are semantically equal to TypeScript's but not necessarily
byte-identical, and it never rewrites a file it didn't change, so
[ADR 0003](0003-the-library-is-plain-files.md) holds across the switch.

**The shared TypeScript modules stay for the frontend**, and the Rust server
reimplements the server-side behaviour it needs from them. API types are not
generated from Rust; the harness enforces the wire contract.

**Passkeys and Connections survive the upgrade.** The Rust backend reads
passkeys stored in the format `@simplewebauthn` produces and refresh tokens as
[ADR 0004](0004-agents-connect-over-mcp-with-oauth.md) keeps them, so nobody
registers or reconnects again.

**The core has no async API, but not no runtime at all.** Its calls block, so
an embedder needs no runtime of its own. Reaching a Provider uses
`reqwest::blocking`, which keeps a small Tokio runtime on a hidden thread
while a request is in flight; calling it from inside another runtime panics,
so the server moves every such call to `spawn_blocking`. A truly
runtime-free core would mean a second HTTP client (such as `ureq`) beside the
`reqwest` the rest of the backend uses, which wasn't worth it for an
invisible thread.

## Deliberate deviations

Where the Rust backend departs from what was planned, or from the TypeScript
backend, on purpose:

- **The CLI reads its arguments by hand, not with `clap`.** The plan named
  `clap`, and the walking skeleton used it, but `clap` writes its own usage,
  errors and exit codes. Reading arguments by hand, as the TypeScript CLI
  did, keeps every message and exit code word for word, which the harness
  checks.
- **`zayla healthcheck` is new.** The image is distroless: no shell and no
  `curl` for a Docker `HEALTHCHECK`, so the binary asks its own server
  instead.
- **Passkey user verification changed in both backends.** Requiring user
  verification was meant to be the Rust backend's one change in behaviour,
  but the TypeScript backend was changed too before it was deleted, so the
  harness held both to the same behaviour and rolling back keeps it.
- **MCP `tools/list` has no `execution.taskSupport`.** The TypeScript
  backend's MCP SDK wrote it on every tool; `rmcp` leaves it out. None of
  Zayla's tools runs as a task, which is what a missing field means too.
- **Transport-level MCP errors come from `rmcp`.** A request the MCP
  transport itself refuses, such as malformed JSON-RPC, is answered in
  `rmcp`'s words and codes rather than the TypeScript SDK's. Tool calls and
  their errors, which the harness checks, are unchanged.

## At cutover

Recorded on 2026-12-20, just before the TypeScript backend was deleted.

**All four pairings passed** the harness's 292 tests (289 shared, and three
for `zayla reformat` that run only when the writer has it): TypeScript alone,
Rust alone, TypeScript writing for Rust and Rust writing for TypeScript. The
cross pairings needed no fixes. After `zayla reformat`, the TypeScript backend
reads the Library exactly as it did before.

**Binary size**, on macOS arm64 with Bun 1.3.11 and Rust's default release
profile, frontend included in both:

| Build | Size |
|---|---|
| TypeScript, `bun build --compile src/cli.ts` | 63.7 MB |
| Rust, `cargo build --release -p zayla-cli` | 17.3 MB |
