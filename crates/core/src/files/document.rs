//! `about/<hash>/document.yaml`: a Document's record. Its fields are in the
//! order the TypeScript backend writes them, and a field that is missing
//! reads as its default.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// A Document's record as its file holds it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocumentFile {
    /// The name the Original was added under, without its folder.
    pub filename: String,
    /// The Original's extension, lowercase and without the dot; may be empty.
    pub ext: String,
    #[serde(default = "octet_stream")]
    pub mime: String,
    pub bytes: u64,
    /// `imported`, `enriched`, or the legacy `needs_ocr`.
    #[serde(default = "imported")]
    pub status: String,
    /// When it was added, ISO-8601 in UTC.
    pub added_at: String,
    /// Its title and summary by uppercase language code, in the order written.
    #[serde(
        skip_serializing_if = "IndexMap::is_empty",
        deserialize_with = "super::null_as_default"
    )]
    pub texts: IndexMap<String, WrittenText>,
    /// The date its Enrichment read, `yyyy-mm-dd`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// The languages it is written in, by uppercase code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub languages: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<Party>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receiver: Option<Party>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadlines: Option<Vec<Deadline>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrichment: Option<Enrichment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcription: Option<TranscriptionProvenance>,
    /// What the owner set by hand; `owner: { date: null }` says "no date".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<OwnerFields>,
}

fn octet_stream() -> String {
    "application/octet-stream".into()
}

fn imported() -> String {
    "imported".into()
}

/// A title and summary in one language.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WrittenText {
    pub title: String,
    pub summary: String,
}

/// Who sent or received a Document; an absent part is empty.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Party {
    pub organization: String,
    pub person: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Deadline {
    pub label: String,
    pub date: String,
}

/// Which model read a Document, the address it was sent to, and when.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Enrichment {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enriched_at: Option<String>,
    /// The legacy name of the backend that read it; only ever read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// Where a Document's Transcription came from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscriptionProvenance {
    pub model: String,
    pub base_url: String,
    pub truncated: Option<bool>,
    pub finish_reason: Option<String>,
    /// Its length in UTF-16 code units, as JavaScript counts it.
    pub chars: u64,
    pub created_at: String,
}

/// What the owner of a Library set on a Document by hand.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnerFields {
    /// Their date, `yyyy-mm-dd`, or none for "this Document has no date".
    pub date: Option<String>,
}
