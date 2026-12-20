//! The Library: every file ADR 0003 names, the one-writer lock, and what
//! Zayla knows about Documents, Persons and Organizations, with no HTTP in it
//! and no async runtime of its own, so that a local app can embed it.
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
//! - [`render`]: the renderer interface for PDFs, and poppler behind it.
//! - [`provider`]: each user's Provider, and the models an address offers.
//! - [`enrichment`]: a Document read by a model at a Provider, and filed.
//!
//! Areas still to come each get their own module beside these: `search`,
//! `naming` (Persons, Organizations and Merges), `ingest`
//! (adding and deleting Documents) and `connections`.

pub mod auth;
pub mod documents;
pub mod enrichment;
pub mod files;
pub mod library;
pub mod lock;
pub mod provider;
pub mod reading_languages;
pub mod render;
pub mod setup;
mod users;

pub use library::{Library, OpenError};
