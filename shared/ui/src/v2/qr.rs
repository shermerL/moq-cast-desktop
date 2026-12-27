//! QR presentation. The caller owns the lifetime of the displayed code.

use egui::{
    Align, Color32, ColorImage, Context, Layout, Painter, Rect, TextureHandle, TextureOptions, Ui,
    Vec2, pos2, vec2,
};

use super::{Action, ActionTone};

/// A trailing action in the Nearby heading. The label describes the action only.
pub fn qr_button(ui: &mut Ui, chinese: bool) -> bool {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        Action {
            label: if chinese {
                "显示二维码"
            } else {
                "Show QR code"
            },
            size: vec2(112.0, 40.0),
            enabled: true,
            tone: ActionTone::Neutral,
        }
        .show(ui)
        .clicked()
    })
    .inner
}

/// A one-texel-per-module symbol. Drop it when the code is no longer valid.
pub struct QrCode(TextureHandle);

impl QrCode {
    /// Encode once without putting the payload in text, texture names or widget metadata.
    pub fn new(ctx: &Context, payload: &str) -> Option<Self> {
        const QUIET: usize = 4;
        let code = qrcode::QrCode::new(payload).ok()?;
        let side = code.width() + 2 * QUIET;
        let mut image = ColorImage::filled([side; 2], Color32::WHITE);
        for y in 0..code.width() {
            for x in 0..code.width() {
                if code[(x, y)] == qrcode::Color::Dark {
                    image[(x + QUIET, y + QUIET)] = Color32::BLACK;
                }
            }
        }
        Some(Self(ctx.load_texture(
            "qr-code",
            image,
            TextureOptions::NEAREST,
        )))
    }

    /// Center the entire symbol on the physical pixel grid. Never draw a clipped code.
    pub fn paint(&self, painter: &Painter, bounds: Rect) {
        let scale = painter.pixels_per_point();
        let modules = self.0.size()[0] as f32;
        let pixels = (bounds.size().min_elem() * scale / modules).floor() * modules;
        if pixels < modules {
            return;
        }
        let origin = (bounds.center().to_vec2() * scale - Vec2::splat(pixels / 2.0)).round();
        let rect = Rect::from_min_size((origin / scale).to_pos2(), Vec2::splat(pixels / scale));
        if painter.clip_rect().contains_rect(rect) {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(self.0.id(), rect, uv, Color32::WHITE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_texture_has_four_white_modules_on_each_edge() {
        let ctx = Context::default();
        let data = "x".repeat(192);
        let expected = qrcode::QrCode::new(&data).unwrap();
        let qr = QrCode::new(&ctx, &data).unwrap();
        let id = qr.0.id();
        let mut delta = ctx.tex_manager().write().take_delta();
        let update = delta.set.remove(&id).unwrap();
        delta.clear();
        assert_eq!(update[0].options, TextureOptions::NEAREST);
        let egui::ImageData::Color(image) = &update[0].image;
        let side = expected.width() + 8;
        assert_eq!(image.size, [side; 2]);
        for y in 0..side {
            for x in 0..side {
                let dark = (4..side - 4).contains(&x)
                    && (4..side - 4).contains(&y)
                    && expected[(x - 4, y - 4)] == qrcode::Color::Dark;
                assert_eq!(
                    image[(x, y)],
                    if dark { Color32::BLACK } else { Color32::WHITE }
                );
            }
        }
        drop(qr);
        assert!(ctx.tex_manager().read().meta(id).is_none());
    }

    #[test]
    fn qr_modules_use_whole_physical_pixels_and_never_clip() {
        let ctx = Context::default();
        let qr = QrCode::new(&ctx, "sample").unwrap();
        let bounds = Rect::from_min_size(pos2(10.3, 8.1), vec2(317.5, 247.2));
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut output = ctx.run_ui(input, |ui| {
                qr.paint(ui.painter(), bounds);
                qr.paint(&ui.painter_at(bounds.shrink(80.0)), bounds);
            });
            output.textures_delta.clear();
            let mut symbols = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id == qr.0.id() => Some(mesh.calc_bounds()),
                _ => None,
            });
            let rect = symbols.next().unwrap();
            assert!(symbols.next().is_none());
            assert_eq!(output.pixels_per_point, scale);
            let step = rect.width() * scale / qr.0.size()[0] as f32;
            assert!(step >= 1.0 && (step - step.round()).abs() < 0.001);
            for edge in [rect.left(), rect.top(), rect.right(), rect.bottom()] {
                assert!((edge * scale - (edge * scale).round()).abs() < 0.001);
            }
        }
    }
}
