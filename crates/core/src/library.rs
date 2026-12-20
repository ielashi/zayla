//! A Library opened from its folder: what its files say, read once and held
//! in memory, and, for a writer, the lock that keeps every other writer out.
//! Nothing watches the files afterwards, which is why there is one writer.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::files::document::DocumentFile;
use crate::files::user::UserFile;
use crate::files::{self, UnreadableFile};
use crate::lock::{LockError, WriterLock, take_writer_lock};
use crate::naming::{Appearance, Naming, read_naming};

/// A Document in the Library: the hash of its Original, and its record.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// Lowercase hex SHA-256 of the Original's bytes.
    pub hash: String,
    pub file: DocumentFile,
}

/// A user, by the id their file is named after.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub file: UserFile,
}

/// An opened Library.
#[derive(Debug)]
pub struct Library {
    root: PathBuf,
    pub(crate) documents: BTreeMap<String, Document>,
    pub(crate) users: BTreeMap<String, User>,
    /// The search index, opened by the first search (see [`crate::search`]).
    pub(crate) search: Option<crate::search::SearchIndex>,
    pub(crate) naming: Naming,
    /// Each Document's Appearances, worked out from its Enrichment.
    pub(crate) appearances: indexmap::IndexMap<String, Vec<Appearance>>,
    /// The hashes whose record couldn't be read when the Library opened.
    pub(crate) unreadable_documents: Vec<String>,
    _lock: Option<WriterLock>,
}

/// Why a Library couldn't be opened.
#[derive(Debug)]
pub enum OpenError {
    Lock(LockError),
    Unreadable(UnreadableFile),
    Io(io::Error),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::Lock(e) => e.fmt(f),
            OpenError::Unreadable(e) => e.fmt(f),
            OpenError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for OpenError {}

impl From<io::Error> for OpenError {
    fn from(e: io::Error) -> Self {
        OpenError::Io(e)
    }
}

impl Library {
    /// Open the Library at `root`: to read it, or, given `writer` (what is
    /// writing, such as [`crate::lock::SERVER`]), to change it as its one
    /// writer. Dropping the Library lets go of the lock.
    pub fn open(root: impl Into<PathBuf>, writer: Option<&str>) -> Result<Library, OpenError> {
        let root = root.into();
        for dir in ["objects", "derived", "about"] {
            std::fs::create_dir_all(root.join(dir))?;
        }
        let lock = writer
            .map(|by| take_writer_lock(&root, by))
            .transpose()
            .map_err(OpenError::Lock)?;
        let (documents, unreadable_documents) = read_documents(&root)?;
        let users = read_users(&root)?;
        let naming = read_naming(&root).map_err(OpenError::Unreadable)?;
        let mut library = Library {
            root,
            documents,
            users,
            search: None,
            naming,
            appearances: indexmap::IndexMap::new(),
            unreadable_documents,
            _lock: lock,
        };
        library.derive_all_appearances()?;
        Ok(library)
    }

    /// The folder the Library is in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether this is the Library's one writer.
    pub fn is_writer(&self) -> bool {
        self._lock.is_some()
    }

    /// Every user, by id.
    pub fn users(&self) -> impl Iterator<Item = &User> {
        self.users.values()
    }

    /// The user with this id.
    pub fn user(&self, id: &str) -> Option<&User> {
        self.users.get(id)
    }
}

/// Every Document whose record can be read, and the hashes of those whose
/// record can't. One that can't is left out with a warning, so the rest of
/// the Library still opens.
fn read_documents(root: &Path) -> io::Result<(BTreeMap<String, Document>, Vec<String>)> {
    let mut documents = BTreeMap::new();
    let mut unreadable = Vec::new();
    for entry in std::fs::read_dir(root.join("about"))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(hash) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = files::document_path(root, &hash);
        if !path.is_file() {
            continue;
        }
        match files::read_yaml::<DocumentFile>(&path) {
            Ok(file) => {
                documents.insert(hash.clone(), Document { hash, file });
            }
            Err(e) => {
                eprintln!("left out of the Library: {e}");
                unreadable.push(hash);
            }
        }
    }
    unreadable.sort();
    Ok((documents, unreadable))
}

/// Every user. One whose file can't be read stops the Library opening.
fn read_users(root: &Path) -> Result<BTreeMap<String, User>, OpenError> {
    let mut users = BTreeMap::new();
    let entries = match std::fs::read_dir(files::users_dir(root)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(users),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".yaml")) else {
            continue;
        };
        let file = files::read_yaml::<UserFile>(&entry.path()).map_err(OpenError::Unreadable)?;
        users.insert(
            id.to_owned(),
            User {
                id: id.to_owned(),
                file,
            },
        );
    }
    Ok(users)
}
