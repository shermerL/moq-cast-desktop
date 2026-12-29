//! The renderer owns an immutable copy of the selected file for the life of the deck.
use super::page_text::{PDFDocument, PageText};
use objc2::rc::Retained;
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo, CGPDFBox,
    CGPDFDocument, CGPDFPage, CGRectApplyAffineTransform, kCGColorSpaceSRGB,
};
use std::io::Read;
use std::path::Path;

const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Error {
    Invalid,
    TooLarge,
    Locked,
    Render,
    Worker,
}

pub(super) struct Document {
    pdf: CFRetained<CGPDFDocument>,
    text: Option<Retained<PDFDocument>>,
    pub(super) count: usize,
}

pub(super) struct Pixels {
    pub(super) size: [usize; 2],
    pub(super) rgba: Vec<u8>,
    pub(super) text: Option<PageText>,
}

impl Document {
    pub(super) fn open(path: &Path) -> Result<Self, Error> {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            return Err(Error::Invalid);
        }
        let file = std::fs::File::open(path).map_err(|_| Error::Invalid)?;
        let metadata = file.metadata().map_err(|_| Error::Invalid)?;
        if !metadata.is_file() {
            return Err(Error::Invalid);
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Invalid)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        Self::from_bytes(&bytes)
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let data = CFData::from_bytes(bytes);
        let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or(Error::Invalid)?;
        let pdf = CGPDFDocument::with_provider(Some(&provider)).ok_or(Error::Invalid)?;
        if !CGPDFDocument::is_unlocked(Some(&pdf)) {
            return Err(Error::Locked);
        }
        let count = CGPDFDocument::number_of_pages(Some(&pdf));
        if count == 0 {
            return Err(Error::Invalid);
        }
        let text = if CGPDFDocument::allows_copying(Some(&pdf)) {
            PDFDocument::open(&data, count)
        } else {
            None
        };
        Ok(Self { pdf, text, count })
    }

    // Page numbers are one-based in both the presenter and Core Graphics.
    pub(super) fn render(&self, number: usize) -> Result<Pixels, Error> {
        if !(1..=self.count).contains(&number) {
            return Err(Error::Render);
        }
        let page = CGPDFDocument::page(Some(&self.pdf), number).ok_or(Error::Render)?;
        let crop = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
        let rotation = CGPDFPage::rotation_angle(Some(&page));
        let [width, height] = fitted_size(crop.size, rotation)?;
        let canvas = CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64));
        let transform =
            CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, canvas, 0, true);
        let projected = CGRectApplyAffineTransform(crop, transform);
        let scale = (canvas.size.width / projected.size.width)
            .min(canvas.size.height / projected.size.height);
        if !scale.is_finite()
            || scale <= 0.0
            || !projected.mid().x.is_finite()
            || !projected.mid().y.is_finite()
        {
            return Err(Error::Render);
        }

        // SAFETY: Core Graphics exports this immutable system color space constant.
        let space =
            CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or(Error::Render)?;
        let mut rgba = vec![255; width * height * 4];
        // SAFETY: the bounded, opaque white buffer stays exclusively borrowed by this
        // context until it is dropped. Four bytes per pixel, RGBA, no row padding.
        let context = unsafe {
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }
        .ok_or(Error::Render)?;
        let ctx = Some(&*context);
        // Center the actual projected CropBox, including rotated pages with a nonzero origin.
        CGContext::translate_ctm(ctx, canvas.mid().x, canvas.mid().y);
        CGContext::scale_ctm(ctx, scale, scale);
        CGContext::translate_ctm(ctx, -projected.mid().x, -projected.mid().y);
        CGContext::concat_ctm(ctx, transform);
        CGContext::clip_to_rect(ctx, crop);
        let drawing = CGContext::ctm(ctx);
        CGContext::draw_pdf_page(ctx, Some(&page));
        drop(context);
        Ok(Pixels {
            size: [width, height],
            rgba,
            text: self
                .text
                .as_ref()
                .and_then(|doc| doc.read(number, drawing, canvas)),
        })
    }
}

fn fitted_size(size: CGSize, rotation: i32) -> Result<[usize; 2], Error> {
    let (w, h) = match rotation.rem_euclid(360) {
        0 | 180 => (size.width, size.height),
        90 | 270 => (size.height, size.width),
        _ => return Err(Error::Render),
    };
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Err(Error::Render);
    }
    let scale = (2560.0 / w).min(1440.0 / h);
    let width = (w * scale).round() as usize;
    let height = (h * scale).round() as usize;
    if !(1..=2560).contains(&width) || !(1..=1440).contains(&height) {
        return Err(Error::Render);
    }
    Ok([width, height])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_whole_visible_page_without_stretching() {
        for (w, h, angle, expected) in [
            (960., 540., 0, [2560, 1440]),
            (800., 600., 0, [1920, 1440]),
            (960., 600., 180, [2304, 1440]),
            (450., 800., 0, [810, 1440]),
            (800., 600., -90, [1080, 1440]),
        ] {
            assert_eq!(fitted_size(CGSize::new(w, h), angle), Ok(expected));
        }
        for w in [f64::NAN, f64::INFINITY, 0., -1., 1e-20] {
            assert_eq!(fitted_size(CGSize::new(w, 100.), 0), Err(Error::Render));
        }
    }

    #[test]
    fn malformed_document_is_rejected() {
        assert!(Document::from_bytes(b"invalid").is_err());
    }

    #[test]
    fn repeated_text_tracks_rotated_ink_after_a_line_break() {
        use std::fmt::Write;
        // A shifted crop, a quarter turn and two distinct baselines. Reading
        // raw glyph indices instead of string ranges loses the last character.
        let stream = "BT /F 16 Tf 60 155 Td (Example) Tj 110 -75 Td (Example) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 240] /CropBox [30 40 330 205] /Rotate 90 /Resources << /Font << /F 4 0 R >> >> /Contents 5 0 R >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            &format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
        ];
        let mut file = String::from("%PDF-1.4\n");
        let mut xref = String::from("xref\n0 6\n0000000000 65535 f \n");
        for (i, obj) in objects.iter().enumerate() {
            writeln!(xref, "{:010} 00000 n ", file.len()).unwrap();
            writeln!(file, "{} 0 obj\n{obj}\nendobj", i + 1).unwrap();
        }
        let offset = file.len();
        writeln!(
            file,
            "{xref}trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
        )
        .unwrap();
        let page = Document::from_bytes(file.as_bytes())
            .unwrap()
            .render(1)
            .unwrap();
        let hits = page.text.unwrap().find("example").unwrap();
        assert_eq!(hits.len(), 2);
        let [w, h] = page.size;
        let mut covered = [0; 2];
        for (i, pixel) in page.rgba.as_chunks::<4>().0.iter().enumerate() {
            if pixel[0] >= 100 {
                continue;
            }
            let x = (i % w) as f32 / w as f32;
            let y = (i / w) as f32 / h as f32;
            let hit = hits.iter().position(|hit| {
                let [l, t, r, b] = hit.bounds();
                x >= l - 0.002 && x <= r + 0.002 && y >= t - 0.002 && y <= b + 0.002
            });
            covered[hit.expect("unmarked text pixel")] += 1;
        }
        assert!(covered.iter().all(|count| *count > 100));
    }
}
