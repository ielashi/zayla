//! The `zayla` command. One module per command (or group of commands), each
//! with a `run` that [`main`] dispatches to; [`open`] opens the Library to
//! read it or, as its one writer, to change it.
//!
//! Arguments are read by hand, as the TypeScript CLI reads them, so that its
//! usage, messages and exit codes stay word for word what they were.

use std::process::ExitCode;

mod archive;
mod auth;
mod enrich;
mod entities;
mod healthcheck;
mod open;
mod reformat;
mod serve;
mod text;

/// A command that couldn't do what it was asked, in words for its user.
pub struct Failure(pub String);

/// The same failure, with the usage after it: for a command missing an argument.
pub fn usage_failure(message: &str) -> Failure {
    Failure(format!("{message}\n\n{USAGE}"))
}

pub const USAGE: &str = "zayla

Usage:
  zayla import <file>    Ingest a document into the library
  zayla enrich [<hash>] [--base-url U] [--model M] [--api-key K]
               [--only details|text]
                             Send documents to a vision model, which reads their
                             details and their text (all pending if no hash)
  zayla show <hash>      Print a document's full record (hash or 12-char prefix)
  zayla list             List catalogued documents
  zayla entities         List the persons & organizations the documents
                             involve, and the names that look like duplicates
  zayla merge <a> <b> [--name N]
                             Say that two names are the same person, or the same
                             organization. The name with the most documents behind
                             it survives unless --name says otherwise
  zayla unmerge <a>      Take a merge back, restoring both names
  zayla delete <hash>    Remove a document (catalog row + original + derived)
  zayla serve [<port>]   Serve the gallery UI + library data (default port 3000)
  zayla healthcheck [<port>]
                             Exit 0 if the server on this machine answers on the
                             port (as serve picks it), for a container health check
  zayla auth-list        Show registered users, passkey counts and who has a password
  zayla auth-password [<username>]
                             Set a user's password (recover a forgotten one) and
                             sign them out in every browser. Passkeys, connected
                             apps and Me are left as they are
  zayla auth-reset       Remove all users, passkeys & sessions (recover a lost passkey)
  zayla reformat         Rewrite every library file the way this version writes it,
                             leaving what each says as it is

A person or organization is named by an id as `entities` prints it (#4, or just 4)
or by any spelling the library has seen it under.

The library lives at ./library (override with LIBRARY_DIR). Passkeys are offered
once ZAYLA_URL names the address Zayla is opened at, e.g. https://zayla.example.com.

One process changes the library at a time. While the server runs, the commands
that change it (import, enrich, merge, unmerge, delete, auth-password,
auth-reset and reformat) refuse; the ones that only read (show, list, entities, auth-list)
work as usual.

Enrichment sends each document to a Provider: a server speaking the
OpenAI-compatible chat completions API, in the cloud or on this machine. Each
user chooses their own in the web UI, under Settings; `enrich` uses the only
user's, and writes titles and summaries in that user's Reading languages. For
one run, without saving:
  --base-url   the endpoint, up to and including /v1
  --model      the model id, as that server names it
  --api-key    sent as a bearer token; the saved key goes only to its own address
Every document goes as images, a PDF as one of each page, so the model has to be
one that takes images. Details and text are read in two separate steps, and one
that works is saved even if the other fails; --only reads just the one named
again.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, rest) = match args.split_first() {
        Some((command, rest)) => (Some(command.as_str()), rest),
        None => (None, &[][..]),
    };
    let outcome = match command {
        Some("import") => archive::import(rest),
        Some("enrich") => enrich::run(rest),
        Some("show") => archive::show(rest),
        Some("list") => archive::list(),
        Some("delete") => archive::delete(rest),
        Some("entities") => entities::list(),
        Some("merge") => entities::merge(rest),
        Some("unmerge") => entities::unmerge(rest),
        Some("serve") => serve::run(rest.first().cloned()),
        Some("healthcheck") => healthcheck::run(rest.first().cloned()),
        Some("auth-list") => auth::list(),
        Some("auth-password") => auth::password(rest),
        Some("auth-reset") => auth::reset(),
        Some("reformat") => reformat::run(),
        None | Some("help" | "-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(usage_failure(&format!("unknown command: {other}"))),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure(message)) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
