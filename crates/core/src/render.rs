//! Rendering PDFs, behind a small interface so that the renderer can be replaced
//! without touching anything else. What is rendered is a Derived artifact,
//! kept under `derived/<hash>/` and always safe to delete: drawn once, served
//! from there afterwards, and drawn again when it has gone.

use std::io;
use std::path::{Path, PathBuf};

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

/// The renderer over MuPDF, built into the binary.
#[derive(Debug, Clone, Copy, Default)]
pub struct MuPdf;

/// How good a JPEG is drawn, out of 100: libjpeg's default, which poppler
/// drew with before.
const JPEG_QUALITY: u8 = 75;

impl MuPdf {
    /// Draw page `n` (from 1) of `pdf` as a JPEG at `jpeg`, scaled by what
    /// `scale` makes of the page's width and height in points.
    fn draw(
        pdf: &Path,
        n: u32,
        jpeg: &Path,
        scale: impl FnOnce(f32, f32) -> f32,
    ) -> io::Result<()> {
        let failed = |e: mupdf::Error| {
            io::Error::other(format!("MuPDF couldn't draw {}: {e}", pdf.display()))
        };
        let index = n
            .checked_sub(1)
            .and_then(|i| i32::try_from(i).ok())
            .ok_or_else(|| io::Error::other(format!("no page {n}")))?;
        let document = open(pdf)?;
        if index >= document.page_count().map_err(failed)? {
            return Err(io::Error::other(format!(
                "{} has no page {n}",
                pdf.display()
            )));
        }
        let page = document.load_page(index).map_err(failed)?;
        let bounds = page.bounds().map_err(failed)?;
        let s = scale(bounds.width(), bounds.height());
        let pixmap = page
            .to_pixmap(
                &mupdf::Matrix::new_scale(s, s),
                &mupdf::Colorspace::device_rgb(),
                false,
                true,
            )
            .map_err(failed)?;
        let (width, height) = (pixmap.width(), pixmap.height());
        let too_big = || io::Error::other(format!("page {n} is too big to draw"));
        let row = width as usize * usize::from(pixmap.n());
        let stride = usize::try_from(pixmap.stride()).map_err(|_| too_big())?;
        let mut rgb: Vec<u8> = Vec::with_capacity(row * height as usize);
        for line in pixmap.samples().chunks(stride).take(height as usize) {
            rgb.extend_from_slice(&line[..row]);
        }
        jpeg_encoder::Encoder::new_file(jpeg, JPEG_QUALITY)
            .map_err(io::Error::other)?
            .encode(
                &rgb,
                u16::try_from(width).map_err(|_| too_big())?,
                u16::try_from(height).map_err(|_| too_big())?,
                jpeg_encoder::ColorType::Rgb,
            )
            .map_err(io::Error::other)
    }
}

/// The PDF at `pdf`, opened as one whatever its name ends in.
fn open(pdf: &Path) -> io::Result<mupdf::Document> {
    let bytes = std::fs::read(pdf)?;
    mupdf::Document::from_bytes(&bytes, "application/pdf")
        .map_err(|e| io::Error::other(format!("MuPDF couldn't open {}: {e}", pdf.display())))
}

impl Renderer for MuPdf {
    fn page_count(&self, pdf: &Path) -> Option<u32> {
        let n = open(pdf).ok()?.page_count().ok()?;
        u32::try_from(n).ok().filter(|&n| n > 0)
    }

    fn thumbnail(&self, pdf: &Path, jpeg: &Path) -> io::Result<()> {
        MuPdf::draw(pdf, 1, jpeg, |w, h| THUMBNAIL_SIZE as f32 / w.max(h))
    }

    fn page(&self, pdf: &Path, n: u32, jpeg: &Path) -> io::Result<()> {
        MuPdf::draw(pdf, n, jpeg, |w, _| PAGE_WIDTH as f32 / w)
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
    fn what_mupdf_cannot_draw_is_not_drawn() {
        let root = tempfile::tempdir().unwrap();
        let pdf = document("application/pdf");
        std::fs::create_dir_all(root.path().join("objects")).unwrap();
        std::fs::write(original(root.path(), &pdf), "%PDF-1.4 nothing").unwrap();
        assert_eq!(page_count(root.path(), &pdf, &MuPdf), None);
        assert_eq!(thumbnail(root.path(), &pdf, &MuPdf), None);
        assert_eq!(page(root.path(), &pdf, 1, &MuPdf), None);
        let derived = files::derived_dir(root.path(), &pdf.hash);
        assert_eq!(std::fs::read_dir(derived).unwrap().count(), 0);
    }

    /// A valid PDF of `pages` blank US-letter pages (612 × 792 points), as
    /// the parity harness writes them.
    fn pdf_of(pages: usize) -> String {
        let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", i + 3)).collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!(
                "<< /Type /Pages /Kids [{}] /Count {pages} >>",
                kids.join(" ")
            ),
        ];
        objects.extend(
            kids.iter()
                .map(|_| "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_owned()),
        );
        let mut body = String::from("%PDF-1.4\n");
        let mut offsets = vec![];
        for (i, o) in objects.iter().enumerate() {
            offsets.push(body.len());
            body += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let xref = body.len();
        body += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for o in offsets {
            body += &format!("{o:010} 00000 n \n");
        }
        body += &format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        );
        body
    }

    /// A JPEG's width and height, from its start-of-frame marker; none when
    /// it isn't a JPEG.
    fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
        if !bytes.starts_with(&[0xff, 0xd8]) {
            return None;
        }
        let mut at = 2;
        while at + 9 < bytes.len() {
            let (marker, len) = (
                bytes[at + 1],
                u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]),
            );
            if matches!(marker, 0xc0..=0xc3) {
                let h = u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]);
                let w = u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]);
                return Some((w.into(), h.into()));
            }
            at += 2 + usize::from(len);
        }
        None
    }

    #[test]
    fn mupdf_counts_pages_and_draws_jpegs_at_zaylas_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("three.pdf");
        std::fs::write(&pdf, pdf_of(3)).unwrap();
        assert_eq!(MuPdf.page_count(&pdf), Some(3));

        let thumb = dir.path().join("thumb.jpg");
        MuPdf.thumbnail(&pdf, &thumb).unwrap();
        // 480 on the long side: 612 × 792 points scale to 371 × 480.
        assert_eq!(jpeg_size(&std::fs::read(&thumb).unwrap()), Some((371, 480)));

        let third = dir.path().join("page-3.jpg");
        MuPdf.page(&pdf, 3, &third).unwrap();
        assert_eq!(
            jpeg_size(&std::fs::read(&third).unwrap()),
            Some((1600, 2071))
        );

        assert!(MuPdf.page(&pdf, 4, &dir.path().join("page-4.jpg")).is_err());
    }
}
