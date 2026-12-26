//! The Documents themselves: `import`, `list`, `show` and `delete`.

use std::path::{Component, Path, PathBuf};

use zayla_core::files;
use zayla_core::files::document::Status;
use zayla_core::library::Document;

use crate::text::{pad_end, reading_languages, thousands, title_for};
use crate::{Failure, open, usage_failure};

/// `zayla import <file>`: file a Document under its hash.
pub fn import(args: &[String]) -> Result<(), Failure> {
    let src = args
        .first()
        .ok_or_else(|| usage_failure("import needs a file path"))?;
    let mut library = open::to_write("import")?;
    let imported = library
        .import_file(Path::new(src))
        .map_err(|e| Failure(e.to_string()))?;
    let ext = library
        .document(&imported.hash)
        .map_or("", |d| d.file.ext.as_str());
    let path = files::object_path(library.root(), &imported.hash, ext);
    if imported.deduped {
        println!("already imported (deduped)  {}", imported.hash);
    } else {
        println!("imported  {}", imported.hash);
    }
    println!("  → {}", normalized(&path).display());
    Ok(())
}

/// A path as Node's `join` writes it: without `.` steps.
fn normalized(path: &Path) -> PathBuf {
    let kept: PathBuf = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    if kept.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        kept
    }
}

/// `zayla list`: every Document, the latest added first.
pub fn list() -> Result<(), Failure> {
    let library = open::to_read()?;
    let documents = library.list_documents();
    if documents.is_empty() {
        println!("(no documents)");
        return Ok(());
    }
    let languages = reading_languages(&library);
    for d in documents {
        println!(
            "{}  {}  {}  {}",
            d.hash,
            pad_end(d.file.status.as_str(), 10),
            d.file.added_at,
            title_for(d, &languages)
        );
    }
    Ok(())
}

/// `zayla show <hash-or-prefix>`: one Document's whole record.
pub fn show(args: &[String]) -> Result<(), Failure> {
    let reference = args
        .first()
        .ok_or_else(|| usage_failure("show needs a hash"))?;
    let library = open::to_read()?;
    let matches = library.find_documents_by_prefix(reference);
    let languages = reading_languages(&library);
    match matches.as_slice() {
        [] => Err(Failure(format!("no document matching: {reference}"))),
        [only] => {
            print_document(only, &languages, library.has_transcription(only));
            Ok(())
        }
        many => {
            let mut message = format!(
                "ambiguous prefix '{reference}' matches {} documents:",
                many.len()
            );
            for m in many {
                message.push_str(&format!(
                    "\n  {}  {}",
                    &m.hash[..16.min(m.hash.len())],
                    title_for(m, &languages)
                ));
            }
            Err(Failure(message))
        }
    }
}

fn print_document(d: &Document, languages: &[String], has_text: bool) {
    let row = |key: &str, value: &str| println!("  {}{value}", pad_end(key, 11));
    let list = |items: &Option<Vec<String>>| match items {
        Some(items) if !items.is_empty() => items.join(", "),
        _ => "—".to_owned(),
    };
    let file = &d.file;
    let short = &d.hash[..12.min(d.hash.len())];

    println!("{}", title_for(d, languages));
    row("hash", &d.hash);
    row(
        "file",
        &format!(
            "{}  ({}, {} bytes)",
            file.filename,
            file.mime,
            thousands(file.bytes)
        ),
    );
    row("status", file.status.as_str());
    row("added", &file.added_at);

    match file.status {
        Status::Enriched => {
            println!();
            row("date", d.date().unwrap_or("—"));
            row("languages", &list(&file.languages));
            row("people", &list(&file.people));
            row("keywords", &list(&file.keywords));
            let summary = d
                .shown_text(languages)
                .map(|t| t.summary.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("—");
            row("summary", summary);
            let written: Vec<String> = file.texts.keys().cloned().collect();
            row("written in", &list(&Some(written)));
            println!();
            let e = file.enrichment.clone().unwrap_or_default();
            let or_unknown = |v: Option<String>| v.unwrap_or_else(|| "?".into());
            row(
                "via",
                &format!(
                    "{} at {}  (text: {}, at {})",
                    or_unknown(e.model),
                    or_unknown(e.base_url.or(e.provider)),
                    or_unknown(e.text_source),
                    or_unknown(e.enriched_at)
                ),
            );
            if !has_text {
                println!(
                    "\n  (its text hasn't been read yet — run: zayla enrich {} --only text)",
                    d.hash
                );
            }
        }
        _ if has_text => println!(
            "\n  (its text was read, but not its details — run: zayla enrich {} --only details)",
            d.hash
        ),
        Status::NeedsOcr => println!(
            "\n  (flagged for a vision pass before the pipeline went vision-only — re-run: zayla enrich {short})"
        ),
        _ => println!("\n  (not enriched yet — run: zayla enrich {short})"),
    }
}

/// `zayla delete <hash>`: remove a Document, by its whole hash.
pub fn delete(args: &[String]) -> Result<(), Failure> {
    let hash = args
        .first()
        .ok_or_else(|| usage_failure("delete needs a hash"))?;
    let mut library = open::to_write("delete")?;
    let deleted = library
        .delete_document(hash)
        .map_err(|e| Failure(e.to_string()))?;
    println!("deleted   {}", deleted.hash);
    println!("  → {}", deleted.filename);
    Ok(())
}
