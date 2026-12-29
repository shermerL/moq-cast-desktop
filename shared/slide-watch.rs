//! Current page and local viewing preference. A viewer never sends a switch request.
use eframe::egui::{self, Color32, Rect, emath::RectTransform, pos2, vec2};

#[derive(PartialEq, Eq)]
pub(crate) struct Page {
    pub(crate) session: [u8; 16],
    pub(crate) revision: u64,
    pub(crate) number: u32,
    pub(crate) count: u32,
    pub(crate) size: [usize; 2],
    pub(crate) original: Vec<u8>,
    pub(crate) annotated: Option<Vec<u8>>,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Page")
            .field("revision", &self.revision)
            .field("size", &self.size)
            .field("annotated", &self.annotated.is_some())
            .finish_non_exhaustive()
    }
}

impl Page {
    fn pixels(&self, marked: bool) -> &[u8] {
        if marked && let Some(image) = &self.annotated {
            return image;
        }
        &self.original
    }

    #[cfg(test)]
    pub(crate) fn fixture() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            session: [1; 16],
            revision: 1,
            number: 1,
            count: 3,
            size: [2, 1],
            original: vec![255; 6],
            annotated: Some(vec![0; 6]),
        })
    }
}

pub(crate) enum Action {
    None,
    Stop,
    Fullscreen,
}

#[derive(Default)]
pub(crate) struct View {
    session: Option<[u8; 16]>,
    marked: bool,
    uploaded: Option<(u64, bool)>,
    tiles: Vec<(Rect, egui::TextureHandle)>,
}

impl View {
    pub(crate) fn release(&mut self) {
        self.tiles.clear();
        self.uploaded = None;
    }

    fn select(&mut self, page: &Page) {
        if self.session != Some(page.session) {
            self.release();
            self.session = Some(page.session);
            self.marked = true;
        }
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, page: &Page, chinese: bool) -> Action {
        self.select(page);
        let mut action = Action::None;
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{} / {}", page.number, page.count));
            if page.annotated.is_some() {
                ui.checkbox(
                    &mut self.marked,
                    if chinese {
                        "显示标注"
                    } else {
                        "Show annotations"
                    },
                );
            }
            if ui
                .button(if chinese {
                    "全屏切换"
                } else {
                    "Toggle fullscreen"
                })
                .clicked()
            {
                action = Action::Fullscreen;
            }
            if ui
                .button(if chinese {
                    "停止观看"
                } else {
                    "Stop watching"
                })
                .clicked()
            {
                action = Action::Stop;
            }
        });
        let stage = ui.available_rect_before_wrap();
        if !stage.is_positive() {
            return action;
        }
        let [w, h] = page.size;
        let size = vec2(w as f32, h as f32);
        let unit = Rect::from_min_max(egui::Pos2::ZERO, pos2(1., 1.));
        let marked = self.marked && page.annotated.is_some();
        if self.uploaded != Some((page.revision, marked)) {
            self.release();
            let limit = ui.ctx().input(|i| i.max_texture_side);
            if limit < 1024 {
                ui.label(if chinese {
                    "无法显示演示页"
                } else {
                    "Cannot display slides"
                });
                return action;
            }
            let image =
                std::sync::Arc::new(egui::ColorImage::from_rgb(page.size, page.pixels(marked)));
            for y in (0..h).step_by(limit) {
                for x in (0..w).step_by(limit) {
                    let tw = (w - x).min(limit);
                    let th = (h - y).min(limit);
                    let tile = if [tw, th] == page.size {
                        image.clone()
                    } else {
                        std::sync::Arc::new(image.region_by_pixels([x, y], [tw, th]))
                    };
                    let region = Rect::from_min_max(
                        pos2(x as f32 / size.x, y as f32 / size.y),
                        pos2((x + tw) as f32 / size.x, (y + th) as f32 / size.y),
                    );
                    self.tiles.push((
                        region,
                        ui.ctx()
                            .load_texture("slide", tile, egui::TextureOptions::LINEAR),
                    ));
                }
            }
            self.uploaded = Some((page.revision, marked));
        }
        let fit = (stage.width() / size.x).min(stage.height() / size.y);
        let transform =
            RectTransform::from_to(unit, Rect::from_center_size(stage.center(), size * fit));
        let painter = ui.painter_at(stage);
        painter.rect_filled(stage, 0., Color32::BLACK);
        for (region, handle) in &self.tiles {
            painter.image(
                handle.id(),
                transform.transform_rect(*region),
                unit,
                Color32::WHITE,
            );
        }
        ui.advance_cursor_after_rect(stage);
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_views_keep_preference_only_for_this_show() {
        let mut page = Page::fixture();
        let mut a = View::default();
        let mut b = View::default();
        a.select(&page);
        b.select(&page);
        a.marked = false;
        assert_ne!(page.pixels(a.marked), page.pixels(b.marked));
        a.release();
        a.select(&page);
        assert!(!a.marked);
        let next = std::sync::Arc::get_mut(&mut page).unwrap();
        next.annotated = None;
        assert_eq!(next.pixels(a.marked), next.pixels(b.marked));
        next.session = [2; 16];
        a.select(next);
        assert!(a.marked);
    }
}
