//! How the commands lay out what they print, as the TypeScript CLI did:
//! padding counts UTF-16 code units, as JavaScript's `padEnd` does.

use zayla_core::Library;
use zayla_core::library::Document;
use zayla_core::reading_languages::DEFAULT_READING_LANGUAGES;

fn width(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The widest of these texts, as [`pad_end`] measures them.
pub fn widest<'a>(texts: impl IntoIterator<Item = &'a str>) -> usize {
    texts.into_iter().map(width).max().unwrap_or(0)
}

/// `text` with spaces after it up to `to` wide.
pub fn pad_end(text: &str, to: usize) -> String {
    format!("{text}{}", " ".repeat(to.saturating_sub(width(text))))
}

/// `text` with spaces before it up to `to` wide.
pub fn pad_start(text: &str, to: usize) -> String {
    format!("{}{text}", " ".repeat(to.saturating_sub(width(text))))
}

/// A count with thousands separators, as `toLocaleString()` writes it in English.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The Reading languages the CLI reads and shows in. It runs as nobody in
/// particular, so it takes the only user's; with none, or several, none of
/// theirs is presumed and it reads in the default.
pub fn reading_languages(library: &Library) -> Vec<String> {
    let mut users = library.users();
    match (users.next(), users.next()) {
        (Some(only), None) => only.reading_languages(),
        _ => DEFAULT_READING_LANGUAGES
            .iter()
            .map(|&l| l.to_owned())
            .collect(),
    }
}

/// What a Document is called, in these Reading languages: its filename until it has a title.
pub fn title_for<'a>(document: &'a Document, languages: &[String]) -> &'a str {
    document
        .shown_text(languages)
        .map(|t| t.title.as_str())
        .filter(|t| !t.is_empty())
        .unwrap_or(&document.file.filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_grouped_by_thousands() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
