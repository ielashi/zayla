//! `naming.yaml`: every Person and Organization with the name it is shown
//! under and the spellings it has been seen as, every Merge with the names it
//! chose, replaced and adopted, and the id the next new name takes. Fields
//! are in the order the TypeScript backend writes them.

use serde::{Deserialize, Deserializer, Serialize};

/// The naming as its file holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NamingFile {
    pub next_id: u64,
    #[serde(deserialize_with = "super::null_as_default")]
    pub people: Vec<EntityFile>,
    #[serde(deserialize_with = "super::null_as_default")]
    pub organizations: Vec<EntityFile>,
    #[serde(deserialize_with = "super::null_as_default")]
    pub merges: Vec<MergeFile>,
}

impl Default for NamingFile {
    fn default() -> Self {
        NamingFile {
            next_id: 1,
            people: Vec::new(),
            organizations: Vec::new(),
            merges: Vec::new(),
        }
    }
}

/// One Person or Organization, by its stable id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EntityFile {
    pub id: u64,
    /// The name it is shown under. Read as text whatever it is written as.
    #[serde(deserialize_with = "scalar_text")]
    pub name: String,
    /// Every spelling it answers to, in the order learned.
    #[serde(deserialize_with = "scalar_texts")]
    pub variants: Vec<String>,
}

/// One Merge: `absorbed` answers to `survivor`. The names are left out when
/// the owner chose none (ADR 0002).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeFile {
    pub absorbed: u64,
    pub survivor: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adopted_name: Option<String>,
}

/// A YAML scalar as the text JavaScript's `String()` makes of it.
fn text_of(value: serde_norway::Value) -> String {
    match value {
        serde_norway::Value::String(s) => s,
        serde_norway::Value::Number(n) => n.to_string(),
        serde_norway::Value::Bool(b) => b.to_string(),
        serde_norway::Value::Null => "null".into(),
        other => serde_norway::to_string(&other)
            .unwrap_or_default()
            .trim_end()
            .to_owned(),
    }
}

fn scalar_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(text_of(serde_norway::Value::deserialize(deserializer)?))
}

fn scalar_texts<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let values = Option::<Vec<serde_norway::Value>>::deserialize(deserializer)?;
    Ok(values
        .unwrap_or_default()
        .into_iter()
        .map(text_of)
        .collect())
}
