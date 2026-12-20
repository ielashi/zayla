//! Reading languages: which languages each user wants their Library in, and
//! which of a Document's titles they are shown.

use crate::files::document::WrittenText;
use crate::library::{Document, User};

/// The languages a user who hasn't chosen reads in.
pub const DEFAULT_READING_LANGUAGES: &[&str] = &["EN"];

impl User {
    /// Their Reading languages, in order of preference.
    pub fn reading_languages(&self) -> Vec<String> {
        if self.file.reading_languages.is_empty() {
            DEFAULT_READING_LANGUAGES
                .iter()
                .map(|&code| code.to_owned())
                .collect()
        } else {
            self.file.reading_languages.clone()
        }
    }
}

impl Document {
    /// The title and summary a user reading in `languages` is shown: in the
    /// Document's own language, when that is one of theirs and was written;
    /// else in the first of theirs that was; else in whatever language it has
    /// a title in. None before it is read.
    pub fn shown_text(&self, languages: &[String]) -> Option<&WrittenText> {
        let texts = &self.file.texts;
        let titled = |code: &str| texts.get(code).filter(|t| !t.title.is_empty());
        let own = self
            .file
            .languages
            .iter()
            .flatten()
            .find(|code| languages.contains(code) && titled(code).is_some());
        own.and_then(|code| titled(code))
            .or_else(|| languages.iter().find_map(|code| titled(code)))
            .or_else(|| texts.values().find(|t| !t.title.is_empty()))
    }
}
