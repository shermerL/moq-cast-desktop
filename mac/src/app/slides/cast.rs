//! Only the committed raster and visible marks cross the presentation boundary.
use super::session::{Bounds, Mark};
use crate::slide_watch::Page;
use eframe::egui::ColorImage;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct SlideSnapshot {
    pub(super) number: u32,
    pub(super) count: u32,
    pub(super) image: Arc<ColorImage>,
    pub(super) marks: Vec<Mark>,
}

impl SlideSnapshot {
    pub(crate) fn render(&self, session: [u8; 16], revision: u64) -> Page {
        let size = self.image.size;
        let mut original = Vec::with_capacity(size[0] * size[1] * 3);
        for color in &self.image.pixels {
            original.extend([color.r(), color.g(), color.b()]);
        }
        let annotated = (!self.marks.is_empty()).then(|| {
            let mut rgb = original.clone();
            for mark in &self.marks {
                match mark {
                    Mark::Circle(bounds) => paint(&mut rgb, size, *bounds, true),
                    Mark::Highlight(hits) => {
                        for hit in hits {
                            paint(&mut rgb, size, *hit, false)
                        }
                    }
                }
            }
            rgb
        });
        Page {
            session,
            revision,
            number: self.number,
            count: self.count,
            size,
            original,
            annotated,
        }
    }
}

// Match the normalized top-left coordinates and colors of the presenter overlay.
fn paint(rgb: &mut [u8], [w, h]: [usize; 2], bounds: Bounds, circle: bool) {
    let [l, t, r, b] = bounds.bounds();
    let (l, t, r, b) = (l * w as f32, t * h as f32, r * w as f32, b * h as f32);
    let (cx, cy) = ((l + r) * 0.5, (t + b) * 0.5);
    let (rx, ry) = ((r - l) * 0.5, (b - t) * 0.5);
    let pad = if circle {
        (w as f32 / 365.).clamp(1.5, 8.) * 0.5
    } else {
        0.
    };
    for y in (t - pad) as usize..h.min((b + pad).ceil() as usize) {
        let dy = y as f32 + 0.5 - cy;
        let radius = |p: f32| {
            if ry + p <= dy.abs() || rx + p <= 0. {
                return 0.;
            }
            (rx + p) * (1. - (dy / (ry + p)).powi(2)).sqrt()
        };
        let outer = if circle { radius(pad) } else { rx };
        let inner = if circle { radius(-pad) } else { 0. };
        if outer <= 0. {
            continue;
        }
        for x in (cx - outer) as usize..w.min((cx + outer).ceil() as usize) {
            if (x as f32 + 0.5 - cx).abs() < inner {
                continue;
            }
            let i = (y * w + x) * 3;
            let pixel = &mut rgb[i..i + 3];
            if circle {
                pixel.copy_from_slice(&[235, 77, 40]);
            } else {
                for (channel, tint) in pixel.iter_mut().zip([255u16, 212, 0]) {
                    *channel = ((u16::from(*channel) * 165 + tint * 90 + 127) / 255) as u8;
                }
            }
        }
    }
}
