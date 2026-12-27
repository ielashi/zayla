//! Rewriting every Library file the way this backend writes it, leaving what
//! each says alone: run once at the cutover to the Rust backend (ADR 0005), so
//! every formatting difference from the TypeScript backend lands in one diff.

use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::files::{self, Access};
use crate::library::Library;

/// What a reformat did: how many of the Library's files it rewrote, and the
/// Documents' records it left alone because they couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reformatted {
    pub rewritten: usize,
    pub files: usize,
    /// Relative to the Library's folder.
    pub unreadable: Vec<PathBuf>,
}

impl Library {
    /// Write every Document's record, `naming.yaml` and every user's file as
    /// this backend writes them. A file already written that way is left
    /// alone, so a second reformat rewrites nothing. A record that couldn't
    /// be read when the Library opened is not touched but named in
    /// [`Reformatted::unreadable`]; a Transcription (raw text) and the
    /// Derived files are not touched; `naming.yaml` is not created when the
    /// Library has none.
    pub fn reformat(&mut self) -> io::Result<Reformatted> {
        let root = self.root().to_owned();
        let mut done = Reformatted {
            rewritten: 0,
            files: 0,
            unreadable: self
                .unreadable_documents
                .iter()
                .map(|hash| Path::new("about").join(hash).join("document.yaml"))
                .collect(),
        };
        for document in self.documents.values() {
            let path = files::document_path(&root, &document.hash);
            done.count(rewrite(&path, &document.file, Access::Umask)?);
        }
        let naming = files::naming_path(&root);
        if naming.is_file() {
            done.count(rewrite(&naming, &self.naming.to_file(), Access::Umask)?);
        }
        for user in self.users.values() {
            let path = files::user::user_path(&root, &user.id);
            done.count(rewrite(&path, &user.file, Access::OwnerOnly)?);
        }
        Ok(done)
    }
}

impl Reformatted {
    fn count(&mut self, rewritten: bool) {
        self.files += 1;
        if rewritten {
            self.rewritten += 1;
        }
    }
}

/// Write `value` to `path` unless the file already says it in these words.
fn rewrite<T: Serialize>(path: &Path, value: &T, access: Access) -> io::Result<bool> {
    let text = serde_norway::to_string(value).map_err(io::Error::other)?;
    if std::fs::read_to_string(path).is_ok_and(|on_disk| on_disk == text) {
        return Ok(false);
    }
    files::write_whole(path, text.as_bytes(), access)?;
    Ok(true)
}
