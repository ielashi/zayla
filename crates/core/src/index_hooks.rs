//! Where what changes the archive tells what is derived from it, such as the
//! search index, that a Document changed. Adding, editing and Deleting call
//! these; an index keeps itself up to date by filling them in.

use crate::library::Library;

impl Library {
    /// A Document was filed, or its record changed (its Owner's date, its
    /// Enrichment). It is in `self.documents` with its new record.
    pub(crate) fn document_changed(&mut self, hash: &str) {
        self.reindex_for_search(hash);
    }

    /// A Document left the Library. It is no longer in `self.documents`.
    pub(crate) fn document_removed(&mut self, hash: &str) {
        self.reindex_for_search(hash);
    }
}
