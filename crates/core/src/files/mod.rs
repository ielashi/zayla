//! The Library's files (ADR 0003): where each lives under the Library's root,
//! and how its YAML is read. Each kind of file has its own submodule with its
//! serde type, whose field order is the order the TypeScript backend writes.

use std::fmt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, fchown, lchown};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

pub mod document;
pub mod naming;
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

/// Who may open a file Zayla writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// Whoever the umask allows, as for most of the Library: people browse
    /// and sync it as plain files.
    Umask,
    /// Its owner alone, as for the credentials in a user file.
    OwnerOnly,
}

/// Write `bytes` to `path` whole: to a file beside it, synced, then moved into
/// place, so a reader never sees half a file and a crash leaves the old one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_whole(path, bytes, Access::Umask)
}

/// As [`write_atomic`]. With [`Access::OwnerOnly`], the file beside it is
/// closed to others before anything is in it, and a folder made for it is too.
pub(crate) fn write_whole(path: &Path, bytes: &[u8], access: Access) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        create_dir(dir, access)?;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let beside = path.with_file_name(format!(
        "{name}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let written = create_file(&beside, access)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&beside, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
}

/// Create a file that isn't there yet, open to `access` from its first moment.
fn create_file(path: &Path, access: Access) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    if access == Access::OwnerOnly {
        options.mode(0o600);
    }
    let file = options.open(path)?;
    if access == Access::OwnerOnly
        && let Some(dir) = path.parent()
    {
        // Only root may give a file away; anyone else keeps it as theirs.
        let (uid, gid) = keeper(dir)?;
        if file.metadata()?.uid() != uid {
            let _ = fchown(&file, Some(uid), Some(gid));
        }
    }
    Ok(file)
}

/// The account, and its group, that a file open to its owner alone has to
/// belong to in `dir`: the folder's owner or, where root made the folder, the
/// owner of the one it is in. A command run as root would otherwise leave
/// files the account Zayla's server runs as can't open.
fn keeper(dir: &Path) -> std::io::Result<(u32, u32)> {
    let mut owner = std::fs::metadata(dir)?;
    if owner.uid() == 0
        && let Some(above) = dir.parent()
    {
        owner = std::fs::metadata(above)?;
    }
    Ok((owner.uid(), owner.gid()))
}

/// Make sure the folder `dir` is there. `access` is for `dir` itself, when it
/// is made here; the folders above it are the Library's, as the umask has them.
fn create_dir(dir: &Path, access: Access) -> std::io::Result<()> {
    if access == Access::Umask || dir.is_dir() {
        return std::fs::create_dir_all(dir);
    }
    if let Some(above) = dir.parent() {
        std::fs::create_dir_all(above)?;
    }
    std::fs::DirBuilder::new().mode(0o700).create(dir)?;
    let (uid, gid) = keeper(dir)?;
    if std::fs::metadata(dir)?.uid() != uid {
        let _ = lchown(dir, Some(uid), Some(gid));
    }
    Ok(())
}

/// Write `value` to `path` as YAML, whole (see [`write_atomic`]).
pub fn write_yaml<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    write_yaml_for(path, value, Access::Umask)
}

/// As [`write_yaml`], open to `access`.
fn write_yaml_for<T: Serialize>(path: &Path, value: &T, access: Access) -> std::io::Result<()> {
    let text = serde_norway::to_string(value).map_err(std::io::Error::other)?;
    write_whole(path, text.as_bytes(), access)
}

/// A field that reads as its default when it is `null`, as well as when it is missing.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn an_owner_only_file_is_closed_to_others_before_anything_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = create_file(&dir.path().join("f"), Access::OwnerOnly).unwrap();
        let metadata = file.metadata().unwrap();
        assert_eq!(metadata.len(), 0);
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
}
