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
    pub(crate) root: PathBuf,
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
    ///
    /// A writer also brings user files up to date: closed to other accounts,
    /// and holding sessions' tokens only as hashes. Where that can't be done
    /// it warns and carries on.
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
        let (users, in_clear) = read_users(&root)?;
        if lock.is_some()
            && let Err(e) = protect_users(&root, &users, &in_clear)
        {
            eprintln!("user files are not fully protected from other accounts: {e}");
        }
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

/// Close user files to other accounts, and rewrite those of the users
/// `in_clear`, whose files hold sessions' tokens. As much is done as can be;
/// the first thing that can't is the error. Sessions sign in regardless, and
/// their tokens go the next time the file is written.
fn protect_users(
    root: &Path,
    users: &BTreeMap<String, User>,
    in_clear: &[String],
) -> io::Result<()> {
    let mut done = files::user::close_to_others(root);
    for user in in_clear.iter().filter_map(|id| users.get(id)) {
        done = done.and(files::user::write_user(root, &user.id, &user.file));
    }
    done
}

/// Every user, and the ids of those whose file holds sessions' tokens in
/// clear. One whose file can't be read stops the Library opening.
fn read_users(root: &Path) -> Result<(BTreeMap<String, User>, Vec<String>), OpenError> {
    let mut users = BTreeMap::new();
    let mut in_clear = Vec::new();
    let entries = match std::fs::read_dir(files::users_dir(root)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((users, in_clear)),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".yaml")) else {
            continue;
        };
        let (file, has_token) =
            files::user::read_user(&entry.path()).map_err(OpenError::Unreadable)?;
        if has_token {
            in_clear.push(id.to_owned());
        }
        users.insert(
            id.to_owned(),
            User {
                id: id.to_owned(),
                file,
            },
        );
    }
    Ok((users, in_clear))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A Library as older versions left it: user files anyone may read, and
    /// the temporary copy of one that a crash left behind.
    fn open_to_all() -> (tempfile::TempDir, [PathBuf; 4]) {
        let dir = tempfile::tempdir().unwrap();
        let users = files::users_dir(dir.path());
        let (user, left) = (users.join("u1.yaml"), users.join("u1.yaml.7.x.tmp"));
        let naming = files::naming_path(dir.path());
        std::fs::create_dir(&users).unwrap();
        for file in [&user, &left] {
            std::fs::write(file, "username: owner\n").unwrap();
            set_mode(file, 0o644);
        }
        std::fs::write(&naming, "next_id: 1\n").unwrap();
        set_mode(&naming, 0o644);
        set_mode(&users, 0o755);
        (dir, [users, user, left, naming])
    }

    #[test]
    fn a_writer_closes_user_files_to_other_accounts_and_leaves_other_files_alone() {
        let (dir, [users, user, left, naming]) = open_to_all();

        let library = Library::open(dir.path(), Some("test")).unwrap();

        assert_eq!(library.users().count(), 1);
        assert_eq!(mode(&users), 0o700);
        assert_eq!(mode(&user), 0o600);
        assert_eq!(mode(&left), 0o600);
        assert_eq!(mode(&naming), 0o644);
    }

    #[test]
    fn what_a_link_in_users_leads_to_is_left_alone() {
        let (dir, [users, .., naming]) = open_to_all();
        std::os::unix::fs::symlink(&naming, users.join("n.yaml.bak")).unwrap();

        Library::open(dir.path(), Some("test")).unwrap();

        assert_eq!(mode(&naming), 0o644);
        assert_eq!(mode(&users.join("u1.yaml")), 0o600);
    }

    #[test]
    fn a_reader_changes_no_modes() {
        let (dir, [users, user, ..]) = open_to_all();

        Library::open(dir.path(), None).unwrap();

        assert_eq!(mode(&users), 0o755);
        assert_eq!(mode(&user), 0o644);
    }

    #[test]
    fn a_new_user_file_and_its_folder_are_their_owners_only_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path(), Some("test")).unwrap();
        let user = library.create_user(UserFile::default()).unwrap();
        let users = files::users_dir(dir.path());
        let path = users.join(format!("{}.yaml", user.id));
        assert_eq!(mode(&users), 0o700);
        assert_eq!(mode(&path), 0o600);

        // Each write replaces the file, so none may widen it, reformat's included.
        library
            .change_user(&user.id, |f| f.username = "o".into())
            .unwrap();
        assert_eq!(mode(&path), 0o600);
        std::fs::write(&path, "username:   o\n").unwrap();
        assert_eq!(library.reformat().unwrap().rewritten, 1);
        assert_eq!(mode(&path), 0o600);
    }
}
