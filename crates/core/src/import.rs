//! Adding a Document, identified by its content, and Deleting one.

use std::fmt;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::files::document::{DocumentFile, Status};
use crate::files::{self};
use crate::library::{Document, Library};

/// What adding a file did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub hash: String,
    /// The Library had it already, under the name it was first added as.
    pub deduped: bool,
}

/// Why a file wasn't added.
#[derive(Debug)]
pub enum ImportError {
    NotFound(String),
    NotAFile(String),
    /// A web page, SVG or XML, by the file's name.
    RefusedType(String),
    Io(io::Error),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::NotFound(path) => write!(f, "file not found: {path}"),
            ImportError::NotAFile(path) => write!(f, "not a file: {path}"),
            ImportError::RefusedType(name) => {
                write!(f, "{name}: web pages, SVG and XML can't be added")
            }
            ImportError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<io::Error> for ImportError {
    fn from(e: io::Error) -> Self {
        ImportError::Io(e)
    }
}

/// No Document has this hash.
#[derive(Debug)]
pub enum DeleteError {
    NoDocument(String),
    Io(io::Error),
}

impl fmt::Display for DeleteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeleteError::NoDocument(hash) => write!(f, "no document with hash: {hash}"),
            DeleteError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for DeleteError {}

/// What Deleting removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub hash: String,
    pub filename: String,
}

/// Lowercase hex SHA-256 of a file's bytes.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// A file's type: by its magic bytes for the formats the Library reads, else
/// by its extension as Bun names it, else `application/octet-stream`.
pub fn sniff_mime(path: &Path) -> io::Result<String> {
    let mut head = Vec::with_capacity(12);
    std::fs::File::open(path)?.take(12).read_to_end(&mut head)?;
    let magic = match head.as_slice() {
        [0x25, 0x50, 0x44, 0x46, ..] => Some("application/pdf"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [0x89, 0x50, 0x4e, 0x47, ..] => Some("image/png"),
        [0x47, 0x49, 0x46, ..] => Some("image/gif"),
        _ => None,
    };
    if let Some(mime) = magic {
        return Ok(mime.to_owned());
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    Ok(match mime_guess::from_ext(ext).first() {
        None => "application/octet-stream".to_owned(),
        Some(guess) => {
            let mime = guess.essence_str().to_owned();
            // Bun's names for these carry a charset.
            match mime.as_str() {
                "text/plain"
                | "text/html"
                | "text/css"
                | "application/json"
                | "text/javascript"
                | "application/javascript" => {
                    format!("{mime};charset=utf-8")
                }
                _ => mime,
            }
        }
    })
}

/// Whether a browser would treat this type as a page of its own: HTML, and
/// everything XML, SVG included.
pub fn is_page_type(mime: &str) -> bool {
    let essence = mime.split(';').next().unwrap_or("").trim().to_lowercase();
    essence == "text/html" || essence.ends_with("/xml") || essence.ends_with("+xml")
}

/// Copy `src` into `dest` whole or not at all, unless it is there already.
fn put_object(src: &Path, dest: &Path) -> io::Result<()> {
    if dest.exists() {
        return Ok(());
    }
    files::write_atomic(dest, &std::fs::read(src)?)
}

fn remove_if_there(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl Library {
    /// Add the file at `src`, identified by its content: the same content
    /// added twice is one Document, under the name it was first added as.
    /// The Original is stored first and `document.yaml` last, so a crash in
    /// between leaves an Original that adding the file again completes.
    pub fn import_file(&mut self, src: &Path) -> Result<Imported, ImportError> {
        let shown = src.display().to_string();
        let info = std::fs::metadata(src).map_err(|_| ImportError::NotFound(shown.clone()))?;
        if !info.is_file() {
            return Err(ImportError::NotAFile(shown));
        }
        let filename = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = src
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let mime = sniff_mime(src)?;
        if is_page_type(&mime) {
            return Err(ImportError::RefusedType(filename));
        }
        let hash = sha256_file(src)?;
        for dir in ["objects", "derived", "about"] {
            std::fs::create_dir_all(self.root().join(dir))?;
        }

        if let Some(existing) = self.documents.get(&hash) {
            // The Original can vanish out of band: store it again.
            let dest = files::object_path(self.root(), &hash, &existing.file.ext);
            put_object(src, &dest)?;
            return Ok(Imported {
                hash,
                deduped: true,
            });
        }

        put_object(src, &files::object_path(self.root(), &hash, &ext))?;
        // A Transcription left by an interrupted Delete belongs to no reading
        // of this Document.
        remove_if_there(std::fs::remove_file(files::transcription_path(
            self.root(),
            &hash,
        )))?;
        let file = DocumentFile {
            filename,
            ext,
            mime,
            bytes: info.len(),
            status: Status::Imported,
            added_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ..DocumentFile::default()
        };
        files::write_yaml(&files::document_path(self.root(), &hash), &file)?;
        self.documents.insert(
            hash.clone(),
            Document {
                hash: hash.clone(),
                file,
            },
        );
        self.record_appearances(&hash)?;
        self.reindex_for_search(&hash);
        Ok(Imported {
            hash,
            deduped: false,
        })
    }

    /// Delete a Document, by its full hash: its `document.yaml` first, which
    /// takes it out of the Library, then its Original, its Derived artifacts
    /// and everything else known about it. Its names stay in the naming.
    pub fn delete_document(&mut self, hash: &str) -> Result<Deleted, DeleteError> {
        let Some(existing) = self.documents.get(hash).cloned() else {
            return Err(DeleteError::NoDocument(hash.to_owned()));
        };
        let root = self.root().to_owned();
        remove_if_there(std::fs::remove_file(files::document_path(&root, hash)))
            .map_err(DeleteError::Io)?;
        self.documents.remove(hash);
        self.drop_appearances(hash);
        self.reindex_for_search(hash);
        let removed = remove_if_there(std::fs::remove_file(files::object_path(
            &root,
            hash,
            &existing.file.ext,
        )))
        .and_then(|()| remove_if_there(std::fs::remove_dir_all(files::derived_dir(&root, hash))))
        .and_then(|()| remove_if_there(std::fs::remove_dir_all(files::about_dir(&root, hash))));
        removed.map_err(DeleteError::Io)?;
        Ok(Deleted {
            hash: existing.hash,
            filename: existing.file.filename,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_added_twice_is_one_document_and_delete_removes_every_trace() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("lib"), Some("test")).unwrap();
        let src = dir.path().join("scan.TXT");
        std::fs::write(&src, b"%PDF-1.4 a letter").unwrap();

        let first = library.import_file(&src).unwrap();
        assert!(!first.deduped);
        let doc = library.document(&first.hash).unwrap();
        assert_eq!(
            (
                doc.file.filename.as_str(),
                doc.file.ext.as_str(),
                doc.file.mime.as_str()
            ),
            ("scan.TXT", "txt", "application/pdf")
        );

        let copy = dir.path().join("copy.pdf");
        std::fs::copy(&src, &copy).unwrap();
        let again = library.import_file(&copy).unwrap();
        assert_eq!(
            again,
            Imported {
                hash: first.hash.clone(),
                deduped: true
            }
        );
        assert_eq!(library.list_documents().len(), 1);

        let deleted = library.delete_document(&first.hash).unwrap();
        assert_eq!(deleted.filename, "scan.TXT");
        assert!(library.document(&first.hash).is_none());
        assert!(!files::about_dir(library.root(), &first.hash).exists());
        assert!(!files::object_path(library.root(), &first.hash, "txt").exists());
        assert!(matches!(
            library.delete_document(&first.hash),
            Err(DeleteError::NoDocument(_))
        ));
    }

    #[test]
    fn pages_and_xml_are_refused_and_unknown_types_are_octet_streams() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path().join("lib"), Some("test")).unwrap();
        let svg = dir.path().join("logo.svg");
        std::fs::write(&svg, "<svg/>").unwrap();
        assert_eq!(
            library.import_file(&svg).unwrap_err().to_string(),
            "logo.svg: web pages, SVG and XML can't be added"
        );
        let notes = dir.path().join("notes");
        std::fs::write(&notes, "just words").unwrap();
        assert_eq!(sniff_mime(&notes).unwrap(), "application/octet-stream");
        assert_eq!(
            library
                .import_file(&dir.path().join("missing"))
                .unwrap_err()
                .to_string(),
            format!("file not found: {}", dir.path().join("missing").display())
        );
    }
}
