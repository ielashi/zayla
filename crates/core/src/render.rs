//! Rendering PDFs, behind a small interface so that poppler can be replaced
//! without touching anything else. What is rendered is a Derived artifact,
//! kept under `derived/<hash>/` and always safe to delete.

use std::path::Path;
use std::process::Command;

use crate::files;
use crate::library::Document;

/// What Zayla needs from a PDF renderer. Thumbnails and page images join
/// the page count here.
pub trait Renderer: Send + Sync {
    /// How many pages the PDF at `pdf` has; none when it can't be read.
    fn page_count(&self, pdf: &Path) -> Option<u32>;
}

/// The renderer that shells out to poppler's tools.
#[derive(Debug, Clone, Copy, Default)]
pub struct Poppler;

impl Renderer for Poppler {
    fn page_count(&self, pdf: &Path) -> Option<u32> {
        let out = Command::new("pdfinfo").arg(pdf).output().ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("Pages:"))
            .and_then(as_count)
    }
}

/// A page count read back, or none when it isn't one.
fn as_count(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|&n| n > 0)
}

/// How many pages a Document of the Library at `root` has: an image one, a
/// PDF as many as the renderer finds, and anything else, or a PDF it can't
/// read, none known. A PDF's count is kept in `derived/<hash>/pages.txt`, so
/// it is counted once. It takes no [`crate::Library`], so that the renderer
/// can run without holding one.
pub fn page_count(root: &Path, document: &Document, renderer: &dyn Renderer) -> Option<u32> {
    let mime = document.file.mime.as_str();
    if mime.starts_with("image/") {
        return Some(1);
    }
    if mime != "application/pdf" {
        return None;
    }
    let path = files::page_count_path(root, &document.hash);
    if let Some(n) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| as_count(&t))
    {
        return Some(n);
    }
    let n = renderer.page_count(&files::object_path(
        root,
        &document.hash,
        &document.file.ext,
    ))?;
    // Written beside and moved into place, so a half-written count is never read.
    let beside = path.with_file_name(format!("pages.txt.{}", uuid::Uuid::new_v4()));
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&beside, format!("{n}\n")))
        .and_then(|()| std::fs::rename(&beside, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    Some(n)
}
