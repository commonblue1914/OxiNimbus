//! Drawing one secure-view page: a PDF page or a picture, scaled to fit,
//! with the viewer's watermark tiled across it, encoded as PNG.
//!
//! **Runs inside the helper process only** (`child.rs`). The input is a
//! file anyone may have uploaded, and a PDF is a program: nothing here is
//! called from the server process, so a crash, a runaway loop or a memory
//! bomb in a decoder takes down only the helper, under the limits it set
//! for itself. Unit tests call it directly.
//!
//! Pictures go through the same bounded decoder as thumbnails
//! (`image_decode::decode_bounded`, 50 megapixels) and are turned the way
//! their EXIF data says. PDF pages are drawn by hayro (pure Rust, no unsafe
//! code) on a white background.
//!
//! Design: `docs/architecture/secure-view.md`.

use std::io::Cursor;

use ab_glyph::{Font, FontRef, GlyphId, PxScale, ScaleFont, point};
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, ImageEncoder, RgbImage, RgbaImage};

use crate::application::ports::secure_view_ports::ViewKind;
use crate::infrastructure::services::exif_service::orient_from_exif;
use crate::infrastructure::services::image_decode::decode_bounded;

/// DejaVu Sans Bold, licence beside it (`fonts/LICENSE-DejaVu.txt`).
static WATERMARK_FONT: &[u8] = include_bytes!("fonts/DejaVuSans-Bold.ttf");

/// At most this many watermark lines, each cut to [`MAX_LINE_CHARS`].
pub const MAX_LINES: usize = 4;
pub const MAX_LINE_CHARS: usize = 120;

/// Smallest and largest side a page may be drawn at.
pub const MIN_SIDE: u32 = 256;
pub const MAX_SIDE: u32 = 4096;

/// Why a page could not be drawn. Its text is shown to the person who
/// asked, so it names the file's problem and never a path or a stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CannotDraw(pub String);

impl CannotDraw {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// How many pages `content` has: the PDF's page count, or 1 for a picture
/// that can be read.
pub fn page_count(kind: ViewKind, content: Vec<u8>) -> Result<u32, CannotDraw> {
    match kind {
        ViewKind::Pdf => {
            let pdf = open_pdf(content)?;
            let n = pdf.pages().len();
            if n == 0 {
                return Err(CannotDraw::new("the PDF has no pages"));
            }
            u32::try_from(n).map_err(|_| CannotDraw::new("the PDF has too many pages"))
        }
        ViewKind::Image => {
            // Reading the header is enough to know it is one picture, but
            // a picture that cannot be drawn should be refused here, not on
            // the first page: decode it.
            decode_picture(&content)?;
            Ok(1)
        }
    }
}

/// Page `page` (1-based) of `content`, its longest side at most `max_side`
/// pixels, with `watermark` drawn across all of it, as PNG. A watermark
/// with no text is refused: a secure view is never drawn without one.
pub fn render_page(
    kind: ViewKind,
    content: Vec<u8>,
    page: u32,
    max_side: u32,
    watermark: &[String],
) -> Result<Vec<u8>, CannotDraw> {
    let lines = clean_watermark(watermark);
    if lines.is_empty() {
        return Err(CannotDraw::new("no watermark to draw"));
    }
    let max_side = max_side.clamp(MIN_SIDE, MAX_SIDE);
    let mut picture = match kind {
        ViewKind::Pdf => draw_pdf_page(content, page, max_side)?,
        ViewKind::Image => {
            if page != 1 {
                return Err(CannotDraw::new("a picture has one page"));
            }
            fit_picture(decode_picture(&content)?, max_side)
        }
    };
    draw_watermark(&mut picture, &lines);
    encode_png(picture)
}

fn open_pdf(content: Vec<u8>) -> Result<hayro::hayro_syntax::Pdf, CannotDraw> {
    use hayro::hayro_syntax::{LoadPdfError, Pdf};
    Pdf::new(content).map_err(|e| match e {
        LoadPdfError::Decryption(_) => CannotDraw::new("the PDF is password-protected"),
        LoadPdfError::Invalid => CannotDraw::new("the file is not a PDF that can be read"),
    })
}

fn draw_pdf_page(content: Vec<u8>, page: u32, max_side: u32) -> Result<RgbImage, CannotDraw> {
    use hayro::hayro_interpret::InterpreterSettings;
    use hayro::vello_cpu::color::palette::css::WHITE;
    use hayro::{PixmapSettings, RenderCache, RenderSettings};

    let pdf = open_pdf(content)?;
    let pages = pdf.pages();
    let index = usize::try_from(page.saturating_sub(1)).unwrap_or(usize::MAX);
    if page == 0 || index >= pages.len() {
        return Err(CannotDraw::new(format!(
            "page {page} does not exist; the PDF has {} pages",
            pages.len()
        )));
    }
    let pdf_page = &pages[index];
    let (width, height) = pdf_page.render_dimensions();
    let longest = width.max(height);
    if !(width.is_finite() && height.is_finite()) || width <= 0.0 || height <= 0.0 {
        return Err(CannotDraw::new("the page has no size"));
    }
    // Scaled so the longest side is `max_side`: a small page is drawn
    // bigger (it is vector art), a poster smaller.
    let scale = max_side as f32 / longest;
    let pixmap = hayro::render(
        pdf_page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    let (w, h) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
    if w == 0 || h == 0 {
        return Err(CannotDraw::new("the page has no size"));
    }
    // Premultiplied RGBA; the background is opaque white, so every pixel
    // is opaque and premultiplied equals plain RGBA.
    let rgba = RgbaImage::from_raw(w, h, pixmap.data_as_u8_slice().to_vec())
        .ok_or_else(|| CannotDraw::new("the page could not be drawn"))?;
    Ok(DynamicImage::ImageRgba8(rgba).to_rgb8())
}

fn decode_picture(content: &[u8]) -> Result<DynamicImage, CannotDraw> {
    let picture = decode_bounded(content).map_err(|e| CannotDraw::new(e.to_string()))?;
    Ok(orient_from_exif(content, picture))
}

/// Shrunk to fit `max_side` (never enlarged: a small picture stays small),
/// and laid on white, so a transparent picture cannot hide the watermark.
fn fit_picture(picture: DynamicImage, max_side: u32) -> RgbImage {
    let picture = if picture.width() > max_side || picture.height() > max_side {
        picture.resize(max_side, max_side, FilterType::Triangle)
    } else {
        picture
    };
    let rgba = picture.to_rgba8();
    let mut out = RgbImage::new(rgba.width(), rgba.height());
    for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
        let a = u16::from(src.0[3]);
        for c in 0..3 {
            let v = (u16::from(src.0[c]) * a + 255 * (255 - a)) / 255;
            dst.0[c] = v as u8;
        }
    }
    out
}

/// Lines safe to draw: no control characters, none empty, at most
/// [`MAX_LINES`] of at most [`MAX_LINE_CHARS`] characters.
pub fn clean_watermark(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|l| {
            l.chars()
                .filter(|c| !c.is_control())
                .take(MAX_LINE_CHARS)
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .take(MAX_LINES)
        .collect()
}

/// The watermark text drawn once, as coverage (0.0–1.0) per pixel.
struct TextBlock {
    width: usize,
    height: usize,
    coverage: Vec<f32>,
}

fn lay_out(lines: &[String], size: f32) -> TextBlock {
    let font = FontRef::try_from_slice(WATERMARK_FONT).expect("the bundled font parses");
    let font = font.as_scaled(PxScale::from(size));
    let glyph = |c: char| {
        let id = font.glyph_id(c);
        // A character the font does not have is drawn as '?', so a name
        // in another script still leaves a visible mark.
        if id == GlyphId(0) {
            font.glyph_id('?')
        } else {
            id
        }
    };
    let line_height = (font.height() + font.line_gap()).ceil().max(1.0);
    let line_width = |line: &str| {
        let mut x = 0.0f32;
        let mut previous: Option<GlyphId> = None;
        for c in line.chars() {
            let id = glyph(c);
            if let Some(p) = previous {
                x += font.kern(p, id);
            }
            x += font.h_advance(id);
            previous = Some(id);
        }
        x
    };
    let width = lines
        .iter()
        .map(|l| line_width(l))
        .fold(1.0f32, f32::max)
        .ceil() as usize;
    let height = (line_height * lines.len() as f32).ceil() as usize;
    let mut coverage = vec![0.0f32; width * height];
    for (row, line) in lines.iter().enumerate() {
        let baseline = row as f32 * line_height + font.ascent();
        // Centred in the block.
        let mut x = (width as f32 - line_width(line)) / 2.0;
        let mut previous: Option<GlyphId> = None;
        for c in line.chars() {
            let id = glyph(c);
            if let Some(p) = previous {
                x += font.kern(p, id);
            }
            let positioned = id.with_scale_and_position(font.scale(), point(x, baseline));
            if let Some(outline) = font.outline_glyph(positioned) {
                let bounds = outline.px_bounds();
                outline.draw(|gx, gy, c| {
                    let px = bounds.min.x as i64 + i64::from(gx);
                    let py = bounds.min.y as i64 + i64::from(gy);
                    if px >= 0 && py >= 0 && (px as usize) < width && (py as usize) < height {
                        let cell = &mut coverage[py as usize * width + px as usize];
                        *cell = cell.max(c);
                    }
                });
            }
            x += font.h_advance(id);
            previous = Some(id);
        }
    }
    TextBlock {
        width,
        height,
        coverage,
    }
}

/// The watermark: the text block repeated across the whole page in rows
/// slanted 30°, each row offset by half a block, in mid grey at about a
/// third opacity, so it reads on white paper and on a dark photo alike.
/// Every part of the page is under some copy of it: a crop keeps one.
pub fn draw_watermark(picture: &mut RgbImage, lines: &[String]) {
    let (w, h) = picture.dimensions();
    if w == 0 || h == 0 || lines.is_empty() {
        return;
    }
    let size = (w.min(h) as f32 / 32.0).clamp(11.0, 42.0);
    let block = lay_out(lines, size);
    let gap = size * 2.5;
    let tile_w = block.width as f32 + gap;
    let tile_h = block.height as f32 + gap;
    let (sin, cos) = (-30.0f32).to_radians().sin_cos();
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    const INK: f32 = 128.0;
    const OPACITY: f32 = 0.34;
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        let (dx, dy) = (x as f32 - cx, y as f32 - cy);
        // Into the text's own frame: undo the slant.
        let u = dx * cos + dy * sin;
        let v = -dx * sin + dy * cos;
        let row = (v / tile_h).floor();
        let shift = if (row as i64).rem_euclid(2) == 1 {
            tile_w / 2.0
        } else {
            0.0
        };
        let tu = (u + shift).rem_euclid(tile_w);
        let tv = v.rem_euclid(tile_h);
        if tu >= block.width as f32 || tv >= block.height as f32 {
            continue;
        }
        let c = block.coverage[tv as usize * block.width + tu as usize];
        if c <= 0.0 {
            continue;
        }
        let a = OPACITY * c.min(1.0);
        for channel in pixel.0.iter_mut() {
            *channel = (f32::from(*channel) * (1.0 - a) + INK * a).round() as u8;
        }
    }
}

fn encode_png(picture: RgbImage) -> Result<Vec<u8>, CannotDraw> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(
        Cursor::new(&mut out),
        CompressionType::Fast,
        PngFilter::Adaptive,
    )
    .write_image(
        picture.as_raw(),
        picture.width(),
        picture.height(),
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| CannotDraw::new(format!("the page could not be encoded: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn mark() -> Vec<String> {
        vec![
            "Ada Example · ada@example.test".to_string(),
            "2026-12-23 18:00 UTC".to_string(),
        ]
    }

    fn decode(png: &[u8]) -> RgbImage {
        image::load_from_memory(png).unwrap().to_rgb8()
    }

    // `secure-view-2p.pdf`: two pages (portrait, landscape) of Helvetica
    // text and a black box. The text and the box must be drawn (black is
    // darker than any watermark pixel), at the requested size.
    #[test]
    fn a_pdf_page_is_drawn_to_the_requested_size() {
        let pdf = fixture("secure-view-2p.pdf");
        assert_eq!(page_count(ViewKind::Pdf, pdf.clone()).unwrap(), 2);
        let png = render_page(ViewKind::Pdf, pdf, 2, 800, &mark()).unwrap();
        let picture = decode(&png);
        assert_eq!((picture.width(), picture.height()), (800, 565));
        assert!(picture.pixels().any(|p| p.0.iter().all(|c| *c < 40)));
    }

    #[test]
    fn a_missing_page_or_a_broken_pdf_is_refused_not_a_crash() {
        let pdf = fixture("doc-date.pdf");
        assert!(render_page(ViewKind::Pdf, pdf.clone(), 2, 800, &mark()).is_err());
        assert!(render_page(ViewKind::Pdf, pdf, 0, 800, &mark()).is_err());
        assert!(page_count(ViewKind::Pdf, b"not a pdf".to_vec()).is_err());
        let truncated = fixture("doc-date.pdf")[..40].to_vec();
        assert!(page_count(ViewKind::Pdf, truncated).is_err());
        // A page whose drawing instructions are garbage is drawn as far as
        // they go (blank here), as a PDF reader does; it is not an error.
        let broken = fixture("broken.pdf");
        assert_eq!(page_count(ViewKind::Pdf, broken.clone()).unwrap(), 1);
        assert!(render_page(ViewKind::Pdf, broken, 1, 400, &mark()).is_ok());
        assert!(page_count(ViewKind::Image, b"not a picture".to_vec()).is_err());
    }

    // The watermark is the point of a secure view: the same page drawn
    // with and without it must differ, and drawing without one is refused.
    #[test]
    fn the_watermark_is_drawn_and_never_left_out() {
        let content = fixture("blue-image.png");
        let mut bare = fit_picture(decode_picture(&content).unwrap(), 1024);
        let before = bare.clone();
        draw_watermark(&mut bare, &mark());
        let changed = bare
            .pixels()
            .zip(before.pixels())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed > (bare.width() * bare.height() / 50) as usize,
            "only {changed} pixels changed"
        );
        assert!(render_page(ViewKind::Image, content.clone(), 1, 1024, &[]).is_err());
        assert!(render_page(ViewKind::Image, content, 1, 1024, &["\u{7}  ".to_string()]).is_err());
    }

    #[test]
    fn a_picture_is_never_enlarged_and_has_one_page() {
        let content = fixture("blue-image.png");
        let original = image::load_from_memory(&content).unwrap();
        let png = render_page(ViewKind::Image, content.clone(), 1, MAX_SIDE, &mark()).unwrap();
        let drawn = decode(&png);
        assert_eq!(
            (drawn.width(), drawn.height()),
            (original.width(), original.height())
        );
        assert!(render_page(ViewKind::Image, content, 2, 1024, &mark()).is_err());
    }

    #[test]
    fn watermark_lines_are_cleaned_and_bounded() {
        let long = "x".repeat(500);
        let lines = clean_watermark(&[
            "  a\u{0}b\n ".to_string(),
            String::new(),
            long,
            "c".into(),
            "d".into(),
            "e".into(),
        ]);
        assert_eq!(lines[0], "ab");
        assert_eq!(lines[1].chars().count(), MAX_LINE_CHARS);
        assert_eq!(lines.len(), MAX_LINES);
    }

    // A name in a script the font lacks still leaves a mark ('?').
    #[test]
    fn characters_the_font_lacks_still_mark_the_page() {
        let mut page = RgbImage::from_pixel(400, 400, image::Rgb([255, 255, 255]));
        draw_watermark(&mut page, &["山田太郎".to_string()]);
        assert!(page.pixels().any(|p| p.0 != [255, 255, 255]));
    }
}
