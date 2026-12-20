//! What JavaScript does to strings and moments, done the same way here, so
//! that the Rust backend sorts, counts, cuts and writes values as the
//! TypeScript one did: the Library's files and the answers the frontend
//! reads depend on it.

use std::cmp::Ordering;

use chrono::{DateTime, SecondsFormat, Utc};

/// JavaScript's `<` on strings: UTF-16 code unit order.
pub fn cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// JavaScript's `localeCompare` with `sensitivity: "base"`, near enough:
/// case and accents ignored.
pub fn locale_base_cmp(a: &str, b: &str) -> Ordering {
    use unicode_normalization::UnicodeNormalization;
    use unicode_normalization::char::is_combining_mark;
    let fold = |s: &str| -> String {
        s.nfd()
            .filter(|c| !is_combining_mark(*c))
            .collect::<String>()
            .to_lowercase()
    };
    fold(a).cmp(&fold(b))
}

/// A string's length as JavaScript counts it, in UTF-16 code units.
pub fn length(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The first `n` UTF-16 code units of `s`, as JavaScript's `slice(0, n)`
/// counts them, never splitting a character.
pub fn slice(s: &str, n: usize) -> &str {
    let mut units = 0;
    for (at, c) in s.char_indices() {
        units += c.len_utf16();
        if units > n {
            return &s[..at];
        }
    }
    s
}

/// A moment as JavaScript's `toISOString` writes it, as the Library's files
/// hold moments.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A value as JavaScript's `String()` writes it, for saying what was refused.
pub fn string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(_) => "[object Object]".into(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                serde_json::Value::Null => String::new(),
                other => string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        other => other.to_string(),
    }
}
