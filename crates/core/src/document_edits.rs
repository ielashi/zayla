//! What the owner sets on a Document by hand, which no reading replaces: the
//! Owner's date.

use std::io;

use crate::files::document::OwnerFields;
use crate::files::{self};
use crate::library::Library;

/// Whether `value` is `yyyy-mm-dd` naming a real day, as JavaScript's
/// `Date.UTC` would read it (so a year below 100 is not one).
pub fn is_calendar_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    let shaped = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if !shaped {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        value[0..4].parse::<i32>(),
        value[5..7].parse::<u32>(),
        value[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    year >= 100 && chrono::NaiveDate::from_ymd_opt(year, month, day).is_some()
}

impl Library {
    /// Set what the owner says about a Document, by its full hash: their date
    /// (`date: None` for "no date"), or none to go back to the date its
    /// Enrichment read. False when no Document has that hash.
    pub fn set_owner(&mut self, hash: &str, owner: Option<OwnerFields>) -> io::Result<bool> {
        let Some(document) = self.documents.get(hash) else {
            return Ok(false);
        };
        let mut file = document.file.clone();
        file.owner = owner;
        files::write_yaml(&files::document_path(self.root(), hash), &file)?;
        if let Some(document) = self.documents.get_mut(hash) {
            document.file = file;
        }
        self.reindex_for_search(hash);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_calendar_date_is_a_real_day_written_yyyy_mm_dd() {
        assert!(is_calendar_date("2026-03-04"));
        assert!(is_calendar_date("2024-02-29"));
        assert!(!is_calendar_date("2026-02-30"));
        assert!(!is_calendar_date("2026-03"));
        assert!(!is_calendar_date("last Tuesday"));
        assert!(!is_calendar_date("2026-3-04"));
    }
}
