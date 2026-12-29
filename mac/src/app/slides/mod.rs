//! Preview and rehearsal stay local until the presenter explicitly starts sharing.
mod cast;
mod nearby;
pub(crate) use cast::SlideSnapshot;
use nearby::Broadcast;
mod marks;
mod page_text;
mod pdf;
mod renderer;
mod session;

use super::{Locale, text};
use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rect, Sense, vec2};
use moqcast_ui::v2::{Action, ActionTone, Palette, action};
use pdf::Error;
use renderer::{Page, Renderer};
use session::Session;
use std::path::PathBuf;

const UNIT: Rect = Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.));

#[derive(Default)]
pub(super) struct Presenter {
    deck: Option<Deck>,
    error: Option<Error>,
}

struct Deck {
    renderer: Renderer,
    page: Option<Page>,
    previous: Option<usize>,
    jump: String,
    rehearsal: Option<Rehearsal>,
}

struct Rehearsal {
    session: Session,
    broadcast: Option<Broadcast>,
    find: Option<marks::Find>,
    drag: Option<marks::Drag>,
}

impl Presenter {
    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        match Renderer::open(path, ctx.clone()) {
            Ok(renderer) => {
                self.deck = Some(Deck {
                    renderer,
                    page: None,
                    previous: None,
                    jump: String::new(),
                    rehearsal: None,
                });
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(deck) = &mut self.deck else { return };
        match deck.renderer.poll(ctx) {
            Ok(Some(page)) => {
                if let Some(current) = &deck.page
                    && current.number != page.number
                {
                    deck.previous = Some(current.number);
                }
                if let Some(show) = &mut deck.rehearsal {
                    show.session.display(page.number);
                    show.drag = None;
                }
                deck.page = Some(page);
                self.error = None;
            }
            Ok(None) => {}
            Err(error) => {
                if let Some(page) = &deck.page
                    && error != Error::Worker
                {
                    deck.renderer.target = page.number;
                } else {
                    self.deck = None;
                }
                self.error = Some(error);
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, locale: Locale, blocked: bool) {
        self.poll(ui.ctx());
        if blocked {
            ui.disable();
        }
        let label = |zh, en| text(locale, zh, en);
        let palette = Palette::for_ui(ui);
        if let Some(error) = self.error {
            ui.colored_label(
                palette.danger,
                match error {
                    Error::Invalid => label(
                        "无法打开文件，请选择有效的 PDF。",
                        "Choose a valid PDF file.",
                    ),
                    Error::TooLarge => label(
                        "请选择不超过 128 MiB 的 PDF。",
                        "Choose a PDF up to 128 MiB.",
                    ),
                    Error::Locked => label(
                        "请先解锁 PDF，再重新打开。",
                        "Unlock the PDF before opening it.",
                    ),
                    Error::Render => label(
                        "无法显示该页，请尝试其他页面。",
                        "Could not display this page. Try another page.",
                    ),
                    Error::Worker => label(
                        "渲染已中断，请重新打开 PDF。",
                        "Rendering stopped. Reopen the PDF.",
                    ),
                },
            );
        }
        let Some(deck) = &mut self.deck else {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.38).max(0.0));
                ui.heading(label("PDF 演示", "PDF slides"));
                ui.add_space(6.0);
                ui.colored_label(
                    palette.muted,
                    label(
                        "预览和试映仅在本机显示。开始试映后可手动共享到附近设备。",
                        "Preview locally. Start a rehearsal to share slides with nearby devices.",
                    ),
                );
                ui.add_space(20.0);
                if action(ui, label("打开 PDF", "Open PDF"), vec2(152.0, 42.0), true).clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("PDF", &["pdf"])
                        .pick_file()
                {
                    self.open(path, ui.ctx());
                }
            });
            return;
        };
        match deck.show(ui, locale, blocked) {
            Ok(true) => *self = Self::default(),
            Ok(false) => {}
            Err(error) => {
                self.deck = None;
                self.error = Some(error);
            }
        }
    }
}

impl Deck {
    fn show(&mut self, ui: &mut egui::Ui, locale: Locale, blocked: bool) -> Result<bool, Error> {
        let label = |zh, en| text(locale, zh, en);
        let Some(page) = &self.page else {
            let cancel = ui
                .vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.42).max(0.0));
                    ui.spinner();
                    ui.button(label("取消", "Cancel")).clicked()
                })
                .inner;
            return Ok(cancel);
        };
        let palette = Palette::for_ui(ui);
        let mut target = self.renderer.target;
        let mut close = false;
        let mut stop = false;
        let mut start = false;
        let keys = !blocked
            && !ui.ctx().text_edit_focused()
            && ui.memory(|m| m.top_modal_layer().is_none());

        let busy = target != page.number;
        let ctx = ui.ctx().clone();
        let pressed = |key| keys && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = 32.0;
            ui.colored_label(
                if self.rehearsal.is_some() {
                    palette.accent
                } else {
                    palette.muted
                },
                if self.rehearsal.is_some() {
                    label("演示", "Presentation")
                } else {
                    label("仅本机预览", "Local preview")
                },
            );
            ui.separator();
            ui.strong(format!("{} / {}", page.number, page.count));
            let entry = ui.add(
                egui::TextEdit::singleline(&mut self.jump)
                    .char_limit(8)
                    .desired_width(52.0)
                    .hint_text(label("页码", "Page")),
            );
            let number = self
                .jump
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=page.count).contains(n));
            let apply = ui
                .add_enabled(number.is_some(), egui::Button::new(label("跳转", "Go")))
                .clicked()
                || entry.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if apply && let Some(number) = number {
                target = number;
                self.jump.clear();
            }
            if busy {
                ui.spinner();
            } else if let Some(show) = &mut self.rehearsal
                && ui
                    .selectable_label(show.find.is_some(), label("文字高亮", "Highlight text"))
                    .clicked()
            {
                show.find = if show.find.is_some() {
                    None
                } else {
                    Some(marks::Find::default())
                };
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.rehearsal.is_some() {
                    stop = (Action {
                        label: label("结束试映", "End rehearsal"),
                        size: vec2(112., 36.),
                        enabled: true,
                        tone: ActionTone::Danger,
                    })
                    .show(ui)
                    .clicked()
                        || pressed(Key::Escape);
                } else {
                    start =
                        action(ui, label("开始试映", "Rehearse"), vec2(100., 36.), !busy).clicked();
                    close = ui.button(label("关闭", "Close")).clicked();
                }
            });
        });
        if close {
            return Ok(true);
        }
        if stop {
            self.rehearsal = None;
            self.previous = None;
            self.jump.clear();
            target = page.number;
        } else if start {
            self.previous = None;
            self.rehearsal = Some(Rehearsal {
                session: Session::new(page.number),
                broadcast: None,
                find: None,
                drag: None,
            });
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        if let Some(show) = &mut self.rehearsal
            && let Some(find) = &mut show.find
            && !busy
            && target == page.number
            && find.show(ui, locale, page.text.as_ref(), &mut show.session)
        {
            show.find = None;
        }
        ui.add_space(6.0);
        let mut stage = ui.available_rect_before_wrap();
        let footer_height = if self.rehearsal.is_some() && stage.width() < 580.0 {
            80.0
        } else {
            44.0
        };
        let mut footer = stage;
        footer.min.y = (stage.bottom() - footer_height).max(stage.top());
        stage.max.y = footer.top() - 4.0;
        ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 32.0;
                if ui
                    .add_enabled(target > 1, egui::Button::new(label("上一页", "Prev")))
                    .clicked()
                    || pressed(Key::ArrowLeft)
                    || pressed(Key::PageUp)
                {
                    target = target.saturating_sub(1).max(1);
                }
                if ui
                    .add_enabled(
                        target < page.count,
                        egui::Button::new(label("下一页", "Next")),
                    )
                    .clicked()
                    || pressed(Key::ArrowRight)
                    || pressed(Key::PageDown)
                {
                    target = (target + 1).min(page.count);
                }
                if let Some(previous) = self.previous {
                    let back = match locale {
                        Locale::Chinese => format!("回到第 {previous} 页"),
                        Locale::English => format!("Back to {previous}"),
                    };
                    if ui.button(back).clicked() {
                        target = previous;
                    }
                }
                if let Some(show) = &mut self.rehearsal {
                    ui.separator();
                    ui.colored_label(palette.muted, label("拖动圈选", "Drag to circle"));
                    ui.add_enabled_ui(page.number == target, |ui| {
                        marks::controls(ui, &mut show.session, locale);
                    });
                }
            });
        });
        if target != self.renderer.target {
            if let Some(show) = &mut self.rehearsal {
                show.session.invalidate();
                show.find = None;
                show.drag = None;
            }
            self.renderer.request(target)?;
        }
        if !stage.is_positive() {
            return Ok(false);
        }

        ui.painter().rect_filled(stage, 4, Color32::BLACK);
        let area = page.paint(ui.painter(), stage);
        if let Some(show) = &mut self.rehearsal {
            let editable = !blocked && page.number == target;
            let response = ui.interact(
                area,
                ui.id().with(("pdf-mark", page.number)),
                if editable {
                    Sense::drag()
                } else {
                    Sense::hover()
                },
            );
            marks::paint(
                ui,
                area,
                &response,
                &mut show.session,
                &mut show.drag,
                editable,
            );
            if target == page.number {
                show.publish(page);
            }
        }
        Ok(false)
    }
}
