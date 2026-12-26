//! Finding and listing the Library's Documents.

use std::path::{Path, PathBuf};

use crate::files;
use crate::library::{Document, Library};

impl Library {
    /// Every Document, the latest filed first.
    pub fn list_documents(&self) -> Vec<&Document> {
        let mut documents: Vec<&Document> = self.documents.values().collect();
        documents.sort_by(|a, b| b.file.added_at.cmp(&a.file.added_at));
        documents
    }

    /// The Document with exactly this hash.
    pub fn document(&self, hash: &str) -> Option<&Document> {
        self.documents.get(hash)
    }

    /// The Documents whose hash starts with `prefix` (a full hash, or the
    /// short id `list` prints), by hash. More than one means the prefix is
    /// ambiguous.
    pub fn find_documents_by_prefix(&self, prefix: &str) -> Vec<&Document> {
        self.documents
            .range(prefix.to_owned()..)
            .take_while(|(hash, _)| hash.starts_with(prefix))
            .map(|(_, d)| d)
            .collect()
    }

    /// The one Document a prefix names, if it names exactly one.
    pub fn find_document(&self, prefix: &str) -> Option<&Document> {
        match self.find_documents_by_prefix(prefix).as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    /// Where a Document's Original is.
    pub fn original_path(&self, document: &Document) -> PathBuf {
        files::object_path(self.root(), &document.hash, &document.file.ext)
    }

    /// Whether a Document has a Transcription; see [`has_transcription`].
    pub fn has_transcription(&self, document: &Document) -> bool {
        has_transcription(self.root(), &document.hash)
    }
}

/// Whether a Document of the Library at `root` has a Transcription. One that
/// is there but empty is a Document read and found to have no words; none at
/// all is one whose text is still to be read.
pub fn has_transcription(root: &Path, hash: &str) -> bool {
    files::transcription_path(root, hash).is_file()
}

impl Document {
    /// Its date: the owner's when they set one (even "no date"), else the one
    /// its Enrichment read.
    pub fn date(&self) -> Option<&str> {
        match &self.file.owner {
            Some(owner) => owner.date.as_deref(),
            None => self.file.date.as_deref(),
        }
    }

    /// The model that read its details, or the legacy name of the backend that did.
    pub fn read_by(&self) -> Option<&str> {
        let enrichment = self.file.enrichment.as_ref()?;
        enrichment
            .model
            .as_deref()
            .or(enrichment.provider.as_deref())
    }
}
