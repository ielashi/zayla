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

/// How wide a page image is, in pixels, unless that makes it larger than
/// [`MAX_PIXELS`].
pub const PAGE_WIDTH: u32 = 1600;

/// How many pixels a drawing may have, which bounds the memory it takes: 3
/// bytes each, twice over while it is encoded. At [`PAGE_WIDTH`] it is a page
/// 6250 tall, where A4 is 2263 and US legal 2636. A larger page is drawn
/// smaller.
const MAX_PIXELS: u32 = 10_000_000;

/// How long a side of a drawing may be, in pixels: the most a JPEG can say.
const MAX_SIDE: u32 = u16::MAX as u32;

/// What Zayla needs from a PDF renderer.
pub trait Renderer: Send + Sync {
    /// How many pages the PDF at `pdf` has; none when it can't be read.
    fn page_count(&self, pdf: &Path) -> Option<u32>;

    /// Draw the first page of `pdf` as a JPEG at `jpeg`, [`THUMBNAIL_SIZE`]
    /// pixels on its long side. Fails for a page so narrow that it would be
    /// less than a pixel across.
    fn thumbnail(&self, pdf: &Path, jpeg: &Path) -> io::Result<()>;

    /// Draw page `n` (from 1) of `pdf` as a JPEG at `jpeg`, [`PAGE_WIDTH`]
    /// pixels wide, or smaller when it would be too large to draw so. Fails
    /// for a page that would then be less than a pixel across.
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
    /// `scale` makes of the page's width and height in points, or by less
    /// where [`scale_to_fit`] says so.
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
        // Settled before MuPDF allocates anything.
        let s = scale_to_fit(bounds, scale(bounds.width(), bounds.height()))
            .ok_or_else(|| io::Error::other(format!("page {n} has no size it can be drawn at")))?;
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

/// The scale to draw a page of these `bounds` at: `wanted`, or the smaller one
/// that keeps the drawing within [`MAX_PIXELS`] and [`MAX_SIDE`]. None when the
/// bounds aren't a size, or when a side would be less than a pixel.
fn scale_to_fit(bounds: mupdf::Rect, wanted: f32) -> Option<f32> {
    // MuPDF doesn't scale what it takes for an infinite page.
    if bounds == mupdf::Rect::INF {
        return None;
    }
    let (w, h) = (f64::from(bounds.width()), f64::from(bounds.height()));
    let usable = |x: f64| x.is_finite() && x > 0.0;
    if !usable(w) || !usable(h) || !usable(wanted.into()) {
        return None;
    }
    let scale = if fits(bounds, wanted) {
        wanted
    } else {
        // Rounding outwards adds less than 2 pixels to a side, so this is the
        // s where (w·s + 2)(h·s + 2) = MAX_PIXELS, or where the longer side
        // is MAX_SIDE if that is smaller.
        let room = f64::from(MAX_PIXELS) - 4.0;
        let by_area = room / (w + h + ((w + h).powi(2) + w * h * room).sqrt());
        let by_side = f64::from(MAX_SIDE - 2) / w.max(h);
        by_area.min(by_side) as f32
    };
    let shortest = w.min(h) * f64::from(scale);
    (shortest >= 1.0 && fits(bounds, scale)).then_some(scale)
}

/// Whether a page of these `bounds` drawn at `scale` is within [`MAX_PIXELS`]
/// and [`MAX_SIDE`], counting the pixels as MuPDF's `fz_round_rect` does:
/// outwards to whole ones, but for a thousandth.
fn fits(bounds: mupdf::Rect, scale: f32) -> bool {
    let side = |from: f32, to: f32| {
        f64::from((to * scale - 0.001).ceil()) - f64::from((from * scale + 0.001).floor())
    };
    let (width, height) = (side(bounds.x0, bounds.x1), side(bounds.y0, bounds.y1));
    width.max(height) <= f64::from(MAX_SIDE) && width * height <= f64::from(MAX_PIXELS)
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
        pdf_with(pages, "/MediaBox [0 0 612 792]")
    }

    /// A valid PDF of `pages` blank pages, each with the entries `page` gives.
    fn pdf_with(pages: usize, page: &str) -> String {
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
                .map(|_| format!("<< /Type /Page /Parent 2 0 R {page} >>")),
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

    /// The size of what `draw` draws of a one-page PDF whose page has the
    /// entries `page` gives; none when it can't be drawn.
    fn size_drawn(
        page: &str,
        draw: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> Option<(u32, u32)> {
        let dir = tempfile::tempdir().unwrap();
        let (pdf, jpeg) = (dir.path().join("one.pdf"), dir.path().join("one.jpg"));
        std::fs::write(&pdf, pdf_with(1, page)).unwrap();
        draw(&pdf, &jpeg).ok()?;
        jpeg_size(&std::fs::read(&jpeg).unwrap())
    }

    #[test]
    fn a_narrow_tall_page_is_drawn_smaller_and_whole() {
        // 1600 wide, it would be 16000 tall: 25.6 million pixels.
        let page = "/MediaBox [0 0 100 1000]";
        assert_eq!(
            size_drawn(page, |pdf, jpeg| MuPdf.page(pdf, 1, jpeg)),
            Some((999, 9990))
        );
        assert_eq!(
            size_drawn(page, |pdf, jpeg| MuPdf.thumbnail(pdf, jpeg)),
            Some((48, 480))
        );
        // The same page lying on its side, turned upright by /Rotate.
        assert_eq!(
            size_drawn("/MediaBox [0 0 1000 100] /Rotate 90", |pdf, jpeg| {
                MuPdf.page(pdf, 1, jpeg)
            }),
            Some((999, 9990))
        );
    }

    #[test]
    fn a_page_with_no_size_to_draw_at_is_an_error() {
        // Too narrow for a thumbnail to be a pixel wide.
        assert_eq!(
            size_drawn("/MediaBox [0 0 1 1000]", |pdf, jpeg| MuPdf
                .thumbnail(pdf, jpeg)),
            None
        );
        for page in [
            // What MuPDF takes for an infinite page.
            "/MediaBox [-2147483648 -2147483648 2147483520 2147483520]",
            "/MediaBox [0 0 612 792] /UserUnit 0",
        ] {
            assert_eq!(
                size_drawn(page, |pdf, jpeg| MuPdf.page(pdf, 1, jpeg)),
                None,
                "{page}"
            );
            assert_eq!(
                size_drawn(page, |pdf, jpeg| MuPdf.thumbnail(pdf, jpeg)),
                None,
                "{page}"
            );
        }
    }

    /// A page of this size in points, its corner at the origin.
    fn sized(width: f32, height: f32) -> mupdf::Rect {
        mupdf::Rect::new(0.0, 0.0, width, height)
    }

    #[test]
    fn ordinary_pages_keep_the_scale_asked_for() {
        for (name, w, h) in [
            ("A4", 595.276, 841.89),
            ("A4 landscape", 841.89, 595.276),
            ("A3", 841.89, 1190.551),
            ("Letter", 612.0, 792.0),
            ("Legal", 612.0, 1008.0),
            ("Tabloid", 792.0, 1224.0),
        ] {
            let wanted = PAGE_WIDTH as f32 / w;
            assert_eq!(scale_to_fit(sized(w, h), wanted), Some(wanted), "{name}");
        }
    }

    #[test]
    fn a_page_too_large_is_scaled_to_just_within_the_bounds() {
        for (w, h) in [
            (100.0, 1000.0),
            (10.0, 1000.0),
            (1.0, 14_400.0),
            (3.7, 9_999.9),
            (0.001, 1.0),
            (1e-30, 1e-27),
            (1e15, 1e18),
        ] {
            let wanted = PAGE_WIDTH as f32 / w;
            let scale = scale_to_fit(sized(w, h), wanted).unwrap();
            let (width, height) = ((w * scale).ceil(), (h * scale).ceil());
            assert!(scale < wanted, "{w} × {h}");
            assert!(height <= 65_535.0, "{w} × {h}: {height} tall");
            assert!(width * height <= 10_000_000.0, "{w} × {h}");
            // And no smaller than it has to be.
            assert!(
                height > 65_500.0 || width * height > 9_900_000.0,
                "{w} × {h}: {width} × {height}"
            );
        }
    }

    #[test]
    fn a_page_that_straddles_pixels_counts_all_it_touches() {
        // 2000 × 5000 is exactly the budget; off the grid it covers one more
        // pixel each way.
        assert_eq!(scale_to_fit(sized(2000.0, 5000.0), 1.0), Some(1.0));
        let off = mupdf::Rect::new(0.5, 0.5, 2000.5, 5000.5);
        assert!(scale_to_fit(off, 1.0).unwrap() < 1.0);
    }

    #[test]
    fn bounds_that_are_no_size_have_no_scale() {
        let (nan, inf) = (f32::NAN, f32::INFINITY);
        for bounds in [
            sized(0.0, 100.0),
            sized(100.0, 0.0),
            sized(-100.0, 100.0),
            sized(nan, 100.0),
            sized(100.0, nan),
            sized(100.0, inf),
            mupdf::Rect::new(-inf, 0.0, 100.0, 100.0),
            mupdf::Rect::INF,
        ] {
            assert_eq!(scale_to_fit(bounds, 1.0), None, "{bounds:?}");
        }
        for wanted in [0.0, -1.0, nan, inf] {
            assert_eq!(scale_to_fit(sized(100.0, 100.0), wanted), None);
        }
        // Within the bounds only at less than a pixel wide.
        assert_eq!(scale_to_fit(sized(1.0, 100_000.0), 1600.0), None);
    }
}
