//! Searching the Library: which Documents a typed query finds, over everything
//! Zayla worked out about them, Transcription included, in Best match order.
//!
//! The search index is a Derived artifact at `derived/search.db`: an SQLite
//! FTS5 table built from the Documents and their Transcription files, holding
//! nothing that isn't already elsewhere, so it is never migrated. The writer
//! keeps it on disk; one missing, unreadable or built by another
//! [`SEARCH_INDEX_VERSION`] is deleted and built again. A Library opened only
//! to read builds a private one in memory and never touches the file.
//!
//! Each entry carries a fingerprint of what it was built from. Before every
//! search, entries whose fingerprint differs from their Document's are built
//! again and entries of Documents that have gone are dropped, so whatever
//! changes a Document (filing, reading, editing, Deleting it, or its files
//! changing while no server ran) is found by what it now says, without the
//! code that changed it having to tell the index.
//!
//! Text is compared folded ([`fold`]): lowercased with accents dropped, on the
//! way in and on the query alike. Offsets in a [`Snippet`] are in UTF-16 code
//! units, as the frontend's JavaScript counts them.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::files;
use crate::library::{Document, Library};

/// The shape of what the index holds, stamped in its `user_version`. Change
/// it whenever what is indexed, or how, changes: every index is then built
/// again the next time it is opened. The TypeScript backend's is the same.
pub const SEARCH_INDEX_VERSION: i64 = 2;

/// How much of the Transcription a snippet shows before and after the match,
/// in UTF-16 code units.
const BEFORE: usize = 30;
const AFTER: usize = 70;

/// Where a Document's weakest term was found: 1 on its card (titles, sender,
/// receiver), 2 elsewhere in what it was read as (people, summaries,
/// keywords, filename), 3 only in its Transcription.
pub type Tier = u8;

/// One Document a search found.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub hash: String,
    pub tier: Tier,
    /// The passage of the Transcription that matched, for a tier-3 hit.
    pub snippet: Option<Snippet>,
}

/// A passage of a Transcription, with every term found in it marked by
/// `[from, to)` offsets in UTF-16 code units, in order and not overlapping.
#[derive(Debug, Clone, PartialEq)]
pub struct Snippet {
    pub text: String,
    pub marks: Vec<[usize; 2]>,
}

/// Why a search couldn't be answered: the index couldn't be read or built.
#[derive(Debug)]
pub struct SearchError(String);

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the search index couldn't be used: {}", self.0)
    }
}

impl std::error::Error for SearchError {}

impl From<rusqlite::Error> for SearchError {
    fn from(e: rusqlite::Error) -> Self {
        SearchError(e.to_string())
    }
}

impl From<std::io::Error> for SearchError {
    fn from(e: std::io::Error) -> Self {
        SearchError(e.to_string())
    }
}

/// The open search index, as a Library holds it once it has searched.
#[derive(Debug)]
pub struct SearchIndex {
    db: Connection,
}

impl Library {
    /// Have the next search build this Document's row again (or drop it,
    /// when the Document has gone). Code that changes what a Document can be
    /// found by calls it, so the change is found even when the fingerprint
    /// can't tell (a Transcription rewritten to the same size within the
    /// same instant).
    pub(crate) fn reindex_for_search(&mut self, hash: &str) {
        if let Some(index) = &self.search {
            // Failing to forget it leaves the fingerprint to find the change.
            let _ = index
                .db
                .execute("DELETE FROM indexed WHERE hash = ?1", [hash]);
        }
    }

    /// The Documents `query` finds, in Best match order: by the tier of each
    /// one's weakest term (every term has to be found somewhere), then newest
    /// first by its date (the Owner's when set), undated last, then the latest
    /// filed first. A query with no terms finds nothing.
    pub fn search(&mut self, query: &str) -> Result<Vec<SearchHit>, SearchError> {
        let terms = terms_of(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.root().to_owned();
        if self.search.is_none() {
            self.search = Some(SearchIndex::open(&root, self.is_writer())?);
        }
        let index = self.search.as_mut().expect("opened just now");
        index.catch_up(&root, &self.documents)?;
        let rows = index.candidates(&terms)?;

        let mut hits: Vec<(&Document, Vec<Tier>)> = rows
            .iter()
            .filter_map(|row| {
                let document = self.documents.get(&row.hash)?;
                let tiers: Option<Vec<Tier>> = terms.iter().map(|t| row.tier_of(t)).collect();
                Some((document, tiers?))
            })
            .collect();
        let weakest = |tiers: &[Tier]| tiers.iter().copied().max().unwrap_or(1);
        hits.sort_by(|(a, at), (b, bt)| {
            weakest(at)
                .cmp(&weakest(bt))
                .then_with(|| newest_first(a, b))
        });
        Ok(hits
            .into_iter()
            .map(|(document, tiers)| {
                let tier = weakest(&tiers);
                // Anchored on the first term only the Transcription holds.
                let anchor = tiers.iter().position(|&t| t == 3).map(|i| &terms[i]);
                let snippet = match anchor {
                    Some(anchor) if tier == 3 => {
                        snippet_of(&read_transcription(&root, &document.hash), &terms, anchor)
                    }
                    _ => None,
                };
                SearchHit {
                    hash: document.hash.clone(),
                    tier,
                    snippet,
                }
            })
            .collect())
    }
}

/// "Newest first", as the gallery's Newest sorts: by date descending with the
/// undated last, then the latest filed first.
fn newest_first(a: &Document, b: &Document) -> std::cmp::Ordering {
    fn dated(d: &Document) -> Option<&str> {
        d.date().filter(|date| !date.is_empty())
    }
    match (dated(a), dated(b)) {
        (Some(x), Some(y)) if x != y => y.cmp(x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        _ => b.file.added_at.cmp(&a.file.added_at),
    }
}

/// An index row, its columns in the order the tiers rank them.
struct Row {
    hash: String,
    card: String,
    reading: String,
    transcription: String,
}

impl Row {
    /// Build `document`'s row.
    fn of(root: &Path, document: &Document) -> Row {
        let f = &document.file;
        let titles = joined(f.texts.values().map(|t| t.title.as_str()));
        let summaries = joined(f.texts.values().map(|t| t.summary.as_str()));
        let people = f.people.as_deref().unwrap_or_default().join(" ");
        let keywords = f.keywords.as_deref().unwrap_or_default().join(" ");
        Row {
            hash: document.hash.clone(),
            card: fold(&joined([
                titles.as_str(),
                &party_text(f.sender.as_ref()),
                &party_text(f.receiver.as_ref()),
            ])),
            reading: fold(&joined([
                people.as_str(),
                &summaries,
                &keywords,
                &f.filename,
            ])),
            transcription: fold(&read_transcription(root, &document.hash)),
        }
    }

    fn tier_of(&self, term: &str) -> Option<Tier> {
        if self.card.contains(term) {
            Some(1)
        } else if self.reading.contains(term) {
            Some(2)
        } else if self.transcription.contains(term) {
            Some(3)
        } else {
            None
        }
    }
}

/// The non-empty parts, joined by spaces.
fn joined<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn party_text(party: Option<&crate::files::document::Party>) -> String {
    party.map_or_else(String::new, |p| {
        joined([p.organization.as_str(), p.person.as_str()])
    })
}

/// A Document's Transcription, or nothing when it has none.
fn read_transcription(root: &Path, hash: &str) -> String {
    std::fs::read(files::transcription_path(root, hash))
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

/// A digest of everything a Document's row is built from: the fields
/// [`Row::of`] reads, and the size and time of its Transcription file, so
/// that working it out reads no Transcription.
fn fingerprint_of(root: &Path, document: &Document) -> String {
    let f = &document.file;
    let transcription = std::fs::metadata(files::transcription_path(root, &document.hash))
        .ok()
        .map(|m| {
            let at = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos());
            (m.len(), at)
        });
    let texts: Vec<(&str, &str)> = f
        .texts
        .values()
        .map(|t| (t.title.as_str(), t.summary.as_str()))
        .collect();
    let described = format!(
        "{:?}",
        (
            texts,
            party_text(f.sender.as_ref()),
            party_text(f.receiver.as_ref()),
            &f.people,
            &f.keywords,
            &f.filename,
            transcription,
        )
    );
    // FNV-1a: the same on every build, as a digest kept on disk must be.
    let digest = described.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{digest:016x}")
}

impl SearchIndex {
    /// The index of the Library at `root`: for its writer the file, as it is
    /// when it is this version's, or else built again; for anyone else a
    /// private one built in memory.
    fn open(root: &Path, writer: bool) -> Result<SearchIndex, SearchError> {
        if !writer {
            let mut index = SearchIndex {
                db: Connection::open_in_memory()?,
            };
            index.create()?;
            return Ok(index);
        }
        let path = files::search_index_path(root);
        if let Some(db) = open_current(&path) {
            db.pragma_update(None, "journal_mode", "WAL")?;
            return Ok(SearchIndex { db });
        }
        for suffix in ["", "-wal", "-shm"] {
            let mut name = path.clone().into_os_string();
            name.push(suffix);
            match std::fs::remove_file(&name) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(&path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        let mut index = SearchIndex { db };
        index.create()?;
        Ok(index)
    }

    /// Create the tables in an empty database and stamp it. Its rows come
    /// from [`SearchIndex::catch_up`], in the same transaction as nothing
    /// else, so a build cut short leaves rows that are simply built again.
    fn create(&mut self) -> Result<(), SearchError> {
        let tx = self.db.transaction()?;
        tx.execute_batch(&format!(
            "CREATE VIRTUAL TABLE search_index USING fts5(
               hash UNINDEXED, card, reading, transcription, tokenize = 'trigram'
             );
             CREATE TABLE indexed (
               hash TEXT PRIMARY KEY, fingerprint TEXT NOT NULL
             ) WITHOUT ROWID;
             PRAGMA user_version = {SEARCH_INDEX_VERSION};"
        ))?;
        tx.commit()?;
        Ok(())
    }

    /// Build again every row whose fingerprint isn't its Document's, and drop
    /// every row whose Document has gone.
    fn catch_up(
        &mut self,
        root: &Path,
        documents: &std::collections::BTreeMap<String, Document>,
    ) -> Result<(), SearchError> {
        let indexed: HashMap<String, String> = self
            .db
            .prepare("SELECT hash, fingerprint FROM indexed")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let stale: Vec<(&Document, String)> = documents
            .values()
            .map(|d| (d, fingerprint_of(root, d)))
            .filter(|(d, print)| indexed.get(&d.hash) != Some(print))
            .collect();
        let gone: Vec<&String> = indexed
            .keys()
            .filter(|hash| !documents.contains_key(*hash))
            .collect();
        if stale.is_empty() && gone.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        for hash in gone {
            delete_row(&tx, hash)?;
        }
        for (document, print) in stale {
            delete_row(&tx, &document.hash)?;
            let row = Row::of(root, document);
            tx.execute(
                "INSERT INTO search_index (hash, card, reading, transcription)
                 VALUES (?1, ?2, ?3, ?4)",
                params![row.hash, row.card, row.reading, row.transcription],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO indexed (hash, fingerprint) VALUES (?1, ?2)",
                params![document.hash, print],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The rows holding every term the trigram index can look up (those of
    /// three characters or more); every row when there is none.
    fn candidates(&self, terms: &[String]) -> Result<Vec<Row>, SearchError> {
        let lookups: Vec<String> = terms
            .iter()
            .filter(|t| t.chars().count() >= 3)
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect();
        let select = "SELECT hash, card, reading, transcription FROM search_index";
        let row = |r: &rusqlite::Row<'_>| {
            Ok(Row {
                hash: r.get(0)?,
                card: r.get(1)?,
                reading: r.get(2)?,
                transcription: r.get(3)?,
            })
        };
        let rows = if lookups.is_empty() {
            self.db
                .prepare(select)?
                .query_map([], row)?
                .collect::<Result<_, _>>()?
        } else {
            self.db
                .prepare(&format!("{select} WHERE search_index MATCH ?1"))?
                .query_map([lookups.join(" AND ")], row)?
                .collect::<Result<_, _>>()?
        };
        Ok(rows)
    }
}

/// The index file at `path` when it opens and is this version's.
fn open_current(path: &Path) -> Option<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).ok()?;
    let tables: Option<i64> = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('search_index', 'indexed')",
            [],
            |r| r.get(0),
        )
        .optional()
        .ok()?;
    (version == SEARCH_INDEX_VERSION && tables == Some(2)).then_some(db)
}

fn delete_row(tx: &rusqlite::Transaction<'_>, hash: &str) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM search_index WHERE hash = ?1", [hash])?;
    tx.execute("DELETE FROM indexed WHERE hash = ?1", [hash])?;
    Ok(())
}

/// Whitespace as JavaScript's `\s` and `trim` know it.
fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// One character folded: decomposed, its combining marks dropped, then
/// lowercased. Folding per character is what lets a match in folded text be
/// traced back to the passage it came from.
fn fold_char(c: char, out: &mut String) {
    for d in std::iter::once(c).nfd().filter(|&d| !is_combining_mark(d)) {
        out.extend(d.to_lowercase());
    }
}

/// Text as search compares it: lowercased, with accents and other combining
/// marks dropped.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        fold_char(c, &mut out);
    }
    out
}

/// A query's terms, folded: whitespace-separated, all of which must match.
fn terms_of(query: &str) -> Vec<String> {
    fold(query)
        .split(is_js_space)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Where `needle` first occurs in `haystack` at or after `from`.
fn find(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|at| at + from)
}

/// The passage of a Transcription around the first place `anchor` is found,
/// with every term inside it marked. Matching runs on folded text and the
/// marks are traced back to the Transcription's own spelling, so "verfugung"
/// marks "Verfügung". Whitespace runs are flattened to one space, since a
/// snippet is one run of text. All offsets are UTF-16 code units.
fn snippet_of(transcription: &str, terms: &[String], anchor: &str) -> Option<Snippet> {
    let text = transcription
        .split(is_js_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let units: Vec<u16> = text.encode_utf16().collect();
    // For each code unit of the folded text, the span of the text it came from.
    let mut folded: Vec<u16> = Vec::with_capacity(units.len());
    let mut from = Vec::with_capacity(units.len());
    let mut to = Vec::with_capacity(units.len());
    let mut i = 0;
    let mut one = String::new();
    for c in text.chars() {
        one.clear();
        fold_char(c, &mut one);
        for u in one.encode_utf16() {
            folded.push(u);
            from.push(i);
            to.push(i + c.len_utf16());
        }
        i += c.len_utf16();
    }

    let anchor: Vec<u16> = anchor.encode_utf16().collect();
    let at = find(&folded, &anchor, 0)?;
    let match_start = from[at];
    let match_end = to[at + anchor.len() - 1];
    let mut start = match_start.saturating_sub(BEFORE);
    let mut end = (match_end + AFTER).min(units.len());
    // Cut at word boundaries, except inside the word holding the match, as a
    // long compound can be, which is cut through rather than dropped.
    if start > 0
        && let Some(space) = find(&units, &[u16::from(b' ')], start)
        && space < match_start
    {
        start = space + 1;
    }
    if end < units.len()
        && let Some(space) = units[..=end].iter().rposition(|&u| u == u16::from(b' '))
        && space >= match_end
    {
        end = space;
    }

    let lead = if start > 0 { "…" } else { "" };
    let shift = lead.encode_utf16().count();
    let mut marks: Vec<[usize; 2]> = Vec::new();
    for term in terms {
        let term: Vec<u16> = term.encode_utf16().collect();
        let mut f = find(&folded, &term, 0);
        while let Some(at) = f {
            let (a, b) = (from[at], to[at + term.len() - 1]);
            if a >= start && b <= end {
                marks.push([a - start + shift, b - start + shift]);
            }
            f = find(&folded, &term, at + 1);
        }
    }
    marks.sort_by(|x, y| x[0].cmp(&y[0]).then(y[1].cmp(&x[1])));
    // Overlapping terms ("nord", "nordhaus") mark one passage, not two.
    let mut merged: Vec<[usize; 2]> = Vec::new();
    for m in marks {
        match merged.last_mut() {
            Some(last) if m[0] < last[1] => last[1] = last[1].max(m[1]),
            _ => merged.push(m),
        }
    }
    let tail = if end < units.len() { "…" } else { "" };
    Some(Snippet {
        text: format!(
            "{lead}{}{tail}",
            String::from_utf16_lossy(&units[start..end])
        ),
        marks: merged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(query: &str) -> Vec<String> {
        terms_of(query)
    }

    #[test]
    fn folding_drops_case_and_accents_but_keeps_eszett() {
        assert_eq!(
            fold("Bergstädt VERFÜGUNG Straße"),
            "bergstadt verfugung straße"
        );
        assert_eq!(
            terms("  Nordvita\u{a0} bergstädt "),
            ["nordvita", "bergstadt"]
        );
    }

    #[test]
    fn a_snippet_marks_terms_as_the_transcription_spells_them_in_utf16() {
        let text = "Grüße 😀 aus der Verfügung in Bergstädt";
        let s = snippet_of(text, &terms("verfugung bergstadt"), "verfugung").unwrap();
        assert_eq!(s.text, text);
        // "😀" is two UTF-16 code units, so offsets after it are one more than in chars.
        assert_eq!(s.marks, vec![[17, 26], [30, 39]]);
    }

    #[test]
    fn a_long_transcription_is_cut_at_words_around_the_match() {
        let filler = "Sehr geehrte Damen und Herren, ".repeat(5);
        let text = format!("{filler}die Nordhaus AG in Bergstädt,\n\nteilt mit: {filler}");
        let s = snippet_of(&text, &terms("nordhaus"), "nordhaus").unwrap();
        assert_eq!(
            s.text,
            "…Damen und Herren, die Nordhaus AG in Bergstädt, teilt mit: Sehr geehrte Damen und Herren, Sehr…"
        );
        assert_eq!(s.marks, vec![[23, 31]]);
    }
}
