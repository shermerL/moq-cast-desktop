//! PDFKit stays on the rendering thread. Only this page's text and normalized
//! bounds cross to the presenter, alongside the corresponding image.
use super::session::Bounds;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::NSObject;
use objc2::{AnyThread, extern_class, extern_methods};
use objc2_core_foundation::{CFData, CGAffineTransform, CGRect};
use objc2_core_graphics::CGRectApplyAffineTransform;
use objc2_foundation::{NSData, NSRange, NSString};

#[link(name = "PDFKit", kind = "framework")]
unsafe extern "C" {}

// These are the non-UI document and page methods from PDFKit. The document
// belongs to the same worker as the Core Graphics reader and uses its CFData.
extern_class!(
    #[unsafe(super(NSObject))]
    pub(super) struct PDFDocument;
);
extern_class!(
    #[unsafe(super(NSObject))]
    struct PDFPage;
);

extern_class!(
    #[unsafe(super(NSObject))]
    struct PDFSelection;
);

impl PDFDocument {
    extern_methods!(
        #[unsafe(method(initWithData:))]
        #[unsafe(method_family = init)]
        fn init(this: Allocated<Self>, data: &NSData) -> Option<Retained<Self>>;
        #[unsafe(method(pageCount))]
        fn page_count(&self) -> usize;
        #[unsafe(method(allowsCopying))]
        fn allows_copying(&self) -> bool;
        #[unsafe(method(pageAtIndex:))]
        unsafe fn page(&self, index: usize) -> Option<Retained<PDFPage>>;
    );

    pub(super) fn open(data: &CFData, count: usize) -> Option<Retained<Self>> {
        autoreleasepool(|_| {
            Self::init(Self::alloc(), data.as_ref())
                .filter(|doc| doc.allows_copying() && doc.page_count() == count)
        })
    }

    pub(super) fn read(
        &self,
        number: usize,
        transform: CGAffineTransform,
        canvas: CGRect,
    ) -> Option<PageText> {
        autoreleasepool(|_| {
            let index = number.checked_sub(1)?;
            if index >= self.page_count() {
                return None;
            }
            // SAFETY: pageAtIndex: requires a valid zero-based index.
            let page = unsafe { self.page(index) }?;
            let count = page.character_count();
            // Bound per-page lookups and memory even on dense or malformed pages.
            if !(1..=16_384).contains(&count) {
                return None;
            }
            let string = page.string()?;
            if string.length() != count {
                return None;
            }
            let text = string.to_string();
            if text.encode_utf16().count() != count {
                return None;
            }
            let mut glyphs = Vec::with_capacity(count);
            let mut offset = 0;
            for ch in text.chars() {
                let bounds = if ch.is_whitespace() {
                    None
                } else {
                    // A range follows NSString offsets including inserted line
                    // breaks. A raw glyph index can shift after the first line.
                    let range = NSRange::new(offset, ch.len_utf16());
                    page.selection(range)
                        .and_then(|s| normalized(s.bounds(&page), transform, canvas))
                };
                glyphs.push((ch, bounds));
                offset += ch.len_utf16();
            }
            glyphs
                .iter()
                .any(|(_, b)| b.is_some())
                .then_some(PageText(glyphs))
        })
    }
}

impl PDFPage {
    extern_methods!(
        #[unsafe(method(numberOfCharacters))]
        fn character_count(&self) -> usize;
        #[unsafe(method(string))]
        fn string(&self) -> Option<Retained<NSString>>;
        #[unsafe(method(selectionForRange:))]
        fn selection(&self, range: NSRange) -> Option<Retained<PDFSelection>>;
    );
}

impl PDFSelection {
    extern_methods!(
        #[unsafe(method(boundsForPage:))]
        fn bounds(&self, page: &PDFPage) -> CGRect;
    );
}

fn normalized(rect: CGRect, transform: CGAffineTransform, canvas: CGRect) -> Option<Bounds> {
    if !(rect.size.width > 0. && rect.size.height > 0.) {
        return None;
    }
    // Use the exact drawing CTM, including rotation, CropBox origin and centering.
    // The bitmap's first row is the top of the displayed slide.
    let mapped = CGRectApplyAffineTransform(rect, transform);
    let w = canvas.size.width;
    let h = canvas.size.height;
    let edges = [
        mapped.origin.x / w,
        1. - (mapped.origin.y + mapped.size.height) / h,
        (mapped.origin.x + mapped.size.width) / w,
        1. - mapped.origin.y / h,
    ];
    if !edges.iter().all(|n| n.is_finite()) {
        return None;
    }
    Bounds::new(edges.map(|n| n.clamp(0., 1.) as f32))
}

pub(super) struct PageText(Vec<(char, Option<Bounds>)>);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FindError {
    NoMatch,
    TooMany,
}

impl PageText {
    /// Literal, single-line matches. Ignore ASCII case without changing the
    /// character offsets of non-ASCII text. Never commit a partial result set.
    pub(super) fn find(&self, query: &str) -> Result<Vec<Bounds>, FindError> {
        let needle: Vec<_> = query.trim().chars().collect();
        if needle.is_empty() || needle.len() > 128 || needle.iter().any(|ch| ch.is_control()) {
            return Err(FindError::NoMatch);
        }
        let mut hits = Vec::new();
        let mut next = 0;
        for (i, span) in self.0.windows(needle.len()).enumerate() {
            if i < next
                || !span.iter().zip(&needle).all(|((ch, pos), query)| {
                    ch.eq_ignore_ascii_case(query) && (ch.is_whitespace() || pos.is_some())
                })
            {
                continue;
            }
            if hits.len() == 256 {
                return Err(FindError::TooMany);
            }
            if let Some(rect) = span.iter().filter_map(|(_, b)| *b).reduce(Bounds::union) {
                hits.push(rect);
                next = i + needle.len();
            }
        }
        if hits.is_empty() {
            Err(FindError::NoMatch)
        } else {
            Ok(hits)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_respects_line_breaks_missing_positions_and_the_result_limit() {
        let bounds = Bounds::new([0.2, 0.2, 0.3, 0.3]).unwrap();
        let layer = PageText(
            "语言\nTest TEST"
                .chars()
                .map(|ch| (ch, Some(bounds)))
                .collect(),
        );
        assert_eq!(layer.find("语言"), Ok(vec![bounds]));
        assert_eq!(layer.find("test"), Ok(vec![bounds; 2]));
        assert_eq!(layer.find("言T"), Err(FindError::NoMatch));
        assert_eq!(layer.find("  "), Err(FindError::NoMatch));
        let clipped = PageText(vec![('a', Some(bounds)), ('b', None)]);
        assert_eq!(clipped.find("ab"), Err(FindError::NoMatch));
        let dense = PageText(vec![('a', Some(bounds)); 257]);
        assert_eq!(dense.find("a"), Err(FindError::TooMany));
    }
}
