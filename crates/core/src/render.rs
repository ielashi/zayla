//! Rendering PDFs, behind a small interface so that poppler can be replaced
//! without touching anything else. What is rendered is a Derived artifact,
//! kept under `derived/<hash>/` and always safe to delete: drawn once, served
//! from there afterwards, and drawn again when it has gone.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::files;
use crate::library::Document;

/// How wide (and tall) a thumbnail is on its long side, in pixels.
pub const THUMBNAIL_SIZE: u32 = 480;

/// How wide a page image is, in pixels.
pub const PAGE_WIDTH: u32 = 1600;

/// What Zayla needs from a PDF renderer.
pub trait Renderer: Send + Sync {
    /// How many pages the PDF at `pdf` has; none when it can't be read.
    fn page_count(&self, pdf: &Path) -> Option<u32>;

    /// Draw the first page of `pdf` as a JPEG at `jpeg`, [`THUMBNAIL_SIZE`]
    /// pixels on its long side.
    fn thumbnail(&self, pdf: &Path, jpeg: &Path) -> io::Result<()>;

    /// Draw page `n` (from 1) of `pdf` as a JPEG at `jpeg`, [`PAGE_WIDTH`]
    /// pixels wide.
    fn page(&self, pdf: &Path, n: u32, jpeg: &Path) -> io::Result<()>;
}

/// The renderer that shells out to poppler's tools.
#[derive(Debug, Clone, Copy, Default)]
pub struct Poppler;

impl Poppler {
    /// Run `pdftoppm` with `args`, writing the JPEG at `jpeg`. It is given
    /// the path without `.jpg`, which it adds itself.
    fn pdftoppm(args: &[String], pdf: &Path, jpeg: &Path) -> io::Result<()> {
        let out = Command::new("pdftoppm")
            .args(["-jpeg", "-singlefile"])
            .args(args)
            .arg(pdf)
            .arg(jpeg.with_extension(""))
            .output()?;
        if out.status.success() && jpeg.is_file() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "pdftoppm couldn't draw {}: {}",
                pdf.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            )))
        }
    }
}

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

    fn thumbnail(&self, pdf: &Path, jpeg: &Path) -> io::Result<()> {
        let args = ["-scale-to".into(), THUMBNAIL_SIZE.to_string()];
        Poppler::pdftoppm(&args, pdf, jpeg)
    }

    fn page(&self, pdf: &Path, n: u32, jpeg: &Path) -> io::Result<()> {
        let args = [
            "-f".into(),
            n.to_string(),
            "-l".into(),
            n.to_string(),
            "-scale-to-x".into(),
            PAGE_WIDTH.to_string(),
            "-scale-to-y".into(),
            "-1".into(),
        ];
        Poppler::pdftoppm(&args, pdf, jpeg)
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
/// can run without holding one; nor do the other functions here.
pub fn page_count(root: &Path, document: &Document, renderer: &dyn Renderer) -> Option<u32> {
    let mime = document.file.mime.as_str();
    if mime.starts_with("image/") {
        return Some(1);
    }
    if !is_pdf(document) {
        return None;
    }
    let path = files::page_count_path(root, &document.hash);
    if let Some(n) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| as_count(&t))
    {
        return Some(n);
    }
    let n = renderer.page_count(&original(root, document))?;
    let _ = put_in_place(&path, |beside| std::fs::write(beside, format!("{n}\n")));
    Some(n)
}

/// A PDF's thumbnail: the JPEG at `derived/<hash>/thumb.jpg`, drawn the first
/// time it is asked for. None for a Document that isn't a PDF, or one the
/// renderer can't draw.
pub fn thumbnail(root: &Path, document: &Document, renderer: &dyn Renderer) -> Option<PathBuf> {
    let path = files::thumbnail_path(root, &document.hash);
    drawn(document, &path, |beside| {
        renderer.thumbnail(&original(root, document), beside)
    })
}

/// Page `n` (from 1) of a PDF: the JPEG at `derived/<hash>/page-<n>.jpg`,
/// drawn the first time it is asked for. None for a Document that isn't a
/// PDF, or a page the renderer can't draw. Whether the PDF has that many
/// pages is [`page_count`]'s to say.
pub fn page(root: &Path, document: &Document, n: u32, renderer: &dyn Renderer) -> Option<PathBuf> {
    let path = files::page_path(root, &document.hash, n);
    drawn(document, &path, |beside| {
        renderer.page(&original(root, document), n, beside)
    })
}

fn is_pdf(document: &Document) -> bool {
    document.file.mime == "application/pdf"
}

fn original(root: &Path, document: &Document) -> PathBuf {
    files::object_path(root, &document.hash, &document.file.ext)
}

/// The drawing at `path`, drawn by `draw` unless it already was.
fn drawn(
    document: &Document,
    path: &Path,
    draw: impl FnOnce(&Path) -> io::Result<()>,
) -> Option<PathBuf> {
    if !is_pdf(document) {
        return None;
    }
    if path.is_file() {
        return Some(path.to_owned());
    }
    put_in_place(path, draw).ok()?;
    Some(path.to_owned())
}

/// Write a file at `path` by having `write` write it beside it, then moving
/// it into place, so that a half-written file is never read.
fn put_in_place(path: &Path, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("drawn");
    let beside = path.with_file_name(match name.rsplit_once('.') {
        // Keeping the extension last, as some tools insist on adding it.
        Some((stem, ext)) => format!("{stem}.{}.{ext}", uuid::Uuid::new_v4()),
        None => format!("{name}.{}", uuid::Uuid::new_v4()),
    });
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| write(&beside))
        .and_then(|()| std::fs::rename(&beside, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::files::document::DocumentFile;

    /// A renderer that writes what it was asked to draw, and counts how often.
    #[derive(Default)]
    struct Counting {
        drawn: AtomicU32,
    }

    impl Renderer for Counting {
        fn page_count(&self, _: &Path) -> Option<u32> {
            Some(2)
        }
        fn thumbnail(&self, _: &Path, jpeg: &Path) -> io::Result<()> {
            self.drawn.fetch_add(1, Ordering::SeqCst);
            std::fs::write(jpeg, "thumb")
        }
        fn page(&self, _: &Path, n: u32, jpeg: &Path) -> io::Result<()> {
            self.drawn.fetch_add(1, Ordering::SeqCst);
            std::fs::write(jpeg, format!("page {n}"))
        }
    }

    fn document(mime: &str) -> Document {
        Document {
            hash: "ab".repeat(32),
            file: DocumentFile {
                mime: mime.into(),
                ext: "pdf".into(),
                ..DocumentFile::default()
            },
        }
    }

    #[test]
    fn a_drawing_is_made_once_and_again_when_derived_is_deleted() {
        let root = tempfile::tempdir().unwrap();
        let renderer = Counting::default();
        let pdf = document("application/pdf");

        let first = page(root.path(), &pdf, 2, &renderer).unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "page 2");
        page(root.path(), &pdf, 2, &renderer).unwrap();
        thumbnail(root.path(), &pdf, &renderer).unwrap();
        thumbnail(root.path(), &pdf, &renderer).unwrap();
        assert_eq!(renderer.drawn.load(Ordering::SeqCst), 2);

        std::fs::remove_dir_all(root.path().join("derived")).unwrap();
        page(root.path(), &pdf, 2, &renderer).unwrap();
        assert_eq!(renderer.drawn.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn only_a_pdf_is_drawn() {
        let root = tempfile::tempdir().unwrap();
        let renderer = Counting::default();
        assert_eq!(
            thumbnail(root.path(), &document("image/png"), &renderer),
            None
        );
        assert_eq!(
            page(root.path(), &document("text/plain"), 1, &renderer),
            None
        );
        assert_eq!(renderer.drawn.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn what_poppler_cannot_draw_is_not_drawn() {
        let root = tempfile::tempdir().unwrap();
        let pdf = document("application/pdf");
        std::fs::create_dir_all(root.path().join("objects")).unwrap();
        std::fs::write(original(root.path(), &pdf), "%PDF-1.4 nothing").unwrap();
        assert_eq!(thumbnail(root.path(), &pdf, &Poppler), None);
        let derived = files::derived_dir(root.path(), &pdf.hash);
        assert_eq!(std::fs::read_dir(derived).unwrap().count(), 0);
    }
}
