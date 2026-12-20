//! The Library's files (ADR 0003): where each lives under the Library's root,
//! and how its YAML is read. Each kind of file has its own submodule with its
//! serde type, whose field order is the order the TypeScript backend writes.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

pub mod document;
pub mod user;

/// A Document's Original: `objects/<hash>.<ext>`, or `objects/<hash>` without an extension.
pub fn object_path(root: &Path, hash: &str, ext: &str) -> PathBuf {
    let name = if ext.is_empty() {
        hash.to_owned()
    } else {
        format!("{hash}.{ext}")
    };
    root.join("objects").join(name)
}

/// The folder of what is known about a Document: `about/<hash>/`.
pub fn about_dir(root: &Path, hash: &str) -> PathBuf {
    root.join("about").join(hash)
}

/// A Document's record, whose existence is what puts it in the Library.
pub fn document_path(root: &Path, hash: &str) -> PathBuf {
    about_dir(root, hash).join("document.yaml")
}

/// A Document's Transcription, as raw text.
pub fn transcription_path(root: &Path, hash: &str) -> PathBuf {
    about_dir(root, hash).join("transcription.txt")
}

/// Persons, Organizations and Merges.
pub fn naming_path(root: &Path) -> PathBuf {
    root.join("naming.yaml")
}

/// The folder of user files, one `<id>.yaml` each.
pub fn users_dir(root: &Path) -> PathBuf {
    root.join("users")
}

/// A Document's Derived artifacts: `derived/<hash>/`, always safe to delete.
pub fn derived_dir(root: &Path, hash: &str) -> PathBuf {
    root.join("derived").join(hash)
}

/// A PDF's page count, once counted.
pub fn page_count_path(root: &Path, hash: &str) -> PathBuf {
    derived_dir(root, hash).join("pages.txt")
}

/// A PDF's thumbnail, once drawn.
pub fn thumbnail_path(root: &Path, hash: &str) -> PathBuf {
    derived_dir(root, hash).join("thumb.jpg")
}

/// Page `n` (from 1) of a PDF, once drawn.
pub fn page_path(root: &Path, hash: &str, n: u32) -> PathBuf {
    derived_dir(root, hash).join(format!("page-{n}.jpg"))
}

/// The search index, built from the Documents and safe to delete.
pub fn search_index_path(root: &Path) -> PathBuf {
    root.join("derived").join("search.db")
}

/// The one-writer lock.
pub fn lock_path(root: &Path) -> PathBuf {
    root.join("lock.yaml")
}

/// A Library file that can't be read as what it should be.
#[derive(Debug)]
pub struct UnreadableFile {
    pub path: PathBuf,
    pub reason: String,
}

impl fmt::Display for UnreadableFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.reason)
    }
}

impl std::error::Error for UnreadableFile {}

/// Read a YAML file as `T`. Fields missing from it take their defaults, as a
/// file written before a field existed has to be readable (ADR 0003: no
/// migrations); an empty file, or one that isn't a map, is unreadable.
pub fn read_yaml<T: DeserializeOwned>(path: &Path) -> Result<T, UnreadableFile> {
    let unreadable = |reason: String| UnreadableFile {
        path: path.to_owned(),
        reason,
    };
    let text = std::fs::read_to_string(path).map_err(|e| unreadable(e.to_string()))?;
    let value: serde_norway::Value =
        serde_norway::from_str(&text).map_err(|e| unreadable(format!("not YAML ({e})")))?;
    match value {
        serde_norway::Value::Null => Err(unreadable("empty".into())),
        serde_norway::Value::Mapping(_) => {
            serde_norway::from_value(value).map_err(|e| unreadable(e.to_string()))
        }
        _ => Err(unreadable("not a map of fields".into())),
    }
}

/// A field that reads as its default when it is `null`, as well as when it is missing.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
