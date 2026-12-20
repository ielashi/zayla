//! The Library: every file ADR 0003 names, the one-writer lock, and what
//! Zayla knows about Documents, Persons and Organizations, with no HTTP
//! server in it and no async API, so that a local app can embed it.
//!
//! Its calls block. Reaching a Provider uses `reqwest::blocking`, which runs
//! a small Tokio runtime of its own on a hidden thread while a request is in
//! flight: an embedder needs no runtime, but must not call those functions
//! from inside one (the server uses `spawn_blocking`). ADR 0005 records the
//! trade-off.
//!
//! One module per area of the Library, so that work on one area rarely
//! touches another's files:
//!
//! - [`files`]: reading (and writing) the Library's YAML files, one submodule per file.
//! - [`library`]: opening a Library and what it holds in memory.
//! - [`lock`]: the one-writer lock.
//! - [`documents`]: finding and listing Documents.
//! - [`reading_languages`]: which of a Document's texts a user is shown.
//! - [`auth`]: users, their sessions, passwords and passkeys, and `ZAYLA_URL`.
//! - [`setup`]: claiming a Library with no user, guarded by the Setup code.
//! - [`render`]: the renderer interface for PDFs, and MuPDF behind it.
//! - [`import`]: adding Documents, by content, and Deleting them.
//! - [`document_edits`]: what the owner sets on a Document, the Owner's date.
//! - [`appearances`]: the names a reading names, and when two spellings are one.
//! - [`naming`]: Persons, Organizations, Merges and Me (`naming.yaml`).
//! - [`entities`]: browsing them: the listing, one entity's page, look-alikes.
//! - [`provider`]: each user's Provider, and the models an address offers.
//! - [`enrichment`]: a Document read by a model at a Provider, and filed.
//! - [`connections`]: the agents each user let read the Library, and their refresh tokens.
//! - [`js_compat`]: comparing, counting and writing strings as JavaScript does.
//! - [`reformat`]: rewriting every Library file the way this backend writes it.

pub mod appearances;
pub mod auth;
pub mod connections;
pub mod document_edits;
pub mod documents;
pub mod enrichment;
pub mod entities;
pub mod files;
pub mod import;
pub mod js_compat;
pub mod library;
pub mod lock;
pub mod naming;
pub mod provider;
pub mod reading_languages;
pub mod reformat;
pub mod render;
pub mod search;
pub mod setup;
mod users;

pub use library::{Library, OpenError};
