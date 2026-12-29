//! Map pointer input to page coordinates and paint the current visible marks.
use super::page_text::{FindError, PageText};
use super::session::{Bounds, Edit, Mark, Session, Visit};
use super::{Locale, UNIT, text};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, emath::RectTransform};

#[derive(Default)]
pub(super) struct Find {
    query: String,
    error: Option<FindError>,
}

impl Find {
    /// Close after a successful edit. A failed search leaves the input editable.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        locale: Locale,
        layer: Option<&PageText>,
        session: &mut Session,
    ) -> bool {
        let label = |zh, en| text(locale, zh, en);
        ui.horizontal_wrapped(|ui| {
            let Some(layer) = layer else {
                ui.weak(label(
                    "本页无可定位文字，仍可拖动圈选。",
                    "No searchable text on this page. You can still drag to circle.",
                ));
                return false;
            };
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text(label("查找本页文字", "Find on page"))
                    .desired_width(190.)
                    .char_limit(129),
            );
            if field.changed() {
                self.error = None;
            }
            let valid = !self.query.trim().is_empty() && self.query.chars().count() <= 128;
            let button =
                ui.add_enabled(valid, egui::Button::new(label("高亮全部", "Highlight all")));
            if valid
                && (button.clicked()
                    || field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                match layer.find(&self.query) {
                    Ok(hits) => {
                        return session.apply(session.visit(), Edit::Add(Mark::Highlight(hits)));
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            if self.query.chars().count() > 128 {
                ui.weak(label("最多 128 个字符", "Up to 128 characters"));
            } else if let Some(error) = &self.error {
                ui.weak(match error {
                    FindError::NoMatch => label("本页未找到", "No match on this page"),
                    FindError::TooMany => label(
                        "匹配过多，请缩小范围",
                        "Too many matches. Refine your search.",
                    ),
                });
            }
            false
        })
        .inner
    }
}

pub(super) struct Drag {
    start: Pos2,
    visit: Visit,
}

pub(super) fn controls(ui: &mut egui::Ui, session: &mut Session, locale: Locale) {
    let mut button = |enabled, zh, en| {
        ui.add_enabled(enabled, egui::Button::new(text(locale, zh, en)))
            .clicked()
    };
    if button(session.can_undo(), "撤销", "Undo") {
        session.undo();
    }
    if button(session.can_redo(), "重做", "Redo") {
        session.redo();
    }
    if button(session.visible().next().is_some(), "清除本页", "Clear page") {
        session.apply(session.visit(), Edit::Clear);
    }
}

pub(super) fn paint(
    ui: &egui::Ui,
    page: Rect,
    response: &egui::Response,
    session: &mut Session,
    drag: &mut Option<Drag>,
    editable: bool,
) {
    let transform = RectTransform::from_to(UNIT, page);
    let painter = ui.painter_at(page);
    let stroke = Stroke::new(
        (page.width() / 365.0).clamp(1.5, 8.0),
        Color32::from_rgb(235, 77, 40),
    );
    let draw = |bounds: Rect| {
        painter.add(egui::Shape::ellipse_stroke(
            bounds.center(),
            bounds.size() * 0.5,
            stroke,
        ))
    };
    let project = |bounds: Bounds| {
        let [l, t, r, b] = bounds.bounds();
        transform.transform_rect(Rect::from_min_max(egui::pos2(l, t), egui::pos2(r, b)))
    };
    for mark in session.visible() {
        match mark {
            Mark::Circle(bounds) => {
                draw(project(*bounds));
            }
            Mark::Highlight(hits) => {
                let yellow = Color32::from_rgba_unmultiplied(255, 212, 0, 90);
                for hit in hits {
                    painter.rect_filled(project(*hit), 1., yellow);
                }
            }
        }
    }
    if !editable {
        *drag = None;
        return;
    }
    let primary = egui::PointerButton::Primary;
    if response.drag_started_by(primary) {
        *drag = ui
            .input(|i| i.pointer.press_origin())
            .filter(|p| page.contains(*p))
            .map(|p| Drag {
                start: transform.inverse().transform_pos(p),
                visit: session.visit(),
            });
    }
    let released = response.drag_stopped_by(primary);
    if (response.dragged_by(primary) || released)
        && let Some(active) = drag.as_ref()
        && session.current(&active.visit)
        && let Some(pointer) = ui.input(|i| i.pointer.interact_pos())
    {
        let rect = Rect::from_two_pos(transform.transform_pos(active.start), page.clamp(pointer));
        if rect.width() >= 5.0 && rect.height() >= 5.0 {
            draw(rect);
            let bounds = transform.inverse().transform_rect(rect);
            if released
                && let Some(circle) =
                    Bounds::new([bounds.left(), bounds.top(), bounds.right(), bounds.bottom()])
                && let Some(active) = drag.take()
            {
                session.apply(active.visit, Edit::Add(Mark::Circle(circle)));
            }
        }
    }
    if released {
        *drag = None;
    }
}
