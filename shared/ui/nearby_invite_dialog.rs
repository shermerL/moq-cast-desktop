//! The dialog owns both the revocable invitation and its rendered symbol.

use eframe::egui::{self, Align, Context, Id, Layout, Modal, RichText, Sense, vec2};
use moqcast_ui::v2::{self, Palette, QrCode};
use std::time::{Duration, Instant};

use crate::nearby_invite::{self, Display};

#[derive(Default)]
pub(super) enum Dialog {
    #[default]
    Closed,
    Unavailable,
    Invalid,
    Expired,
    EncodingFailed,
    Active {
        listener: String,
        display: Display,
        qr: QrCode,
    },
}

impl Dialog {
    pub(super) fn close(&mut self) {
        *self = Self::Closed;
    }

    // eframe may skip App::ui entirely while the window is covered or minimized.
    pub(super) fn dismiss_if_hidden(&mut self, ctx: &Context) {
        if !matches!(self, Self::Closed) && hidden(ctx) {
            self.close();
        }
    }

    pub(super) fn open(&mut self, ctx: &Context, local_id: &str) {
        // Revoke before asking for a replacement, including when the new open fails.
        self.close();
        if hidden(ctx) {
            return;
        }
        let Some(display) = nearby_invite::open(local_id) else {
            *self = Self::Unavailable;
            return;
        };
        *self = match QrCode::new(ctx, display.code()) {
            Some(qr) => Self::Active {
                listener: local_id.to_owned(),
                display,
                qr,
            },
            None => Self::EncodingFailed,
        };
    }

    // Drop the texture and revoke the old invitation together, including on the expiry frame.
    fn update_deadline(&mut self, now: Instant) -> Duration {
        if let Self::Active { display, .. } = self {
            *self = match display.remaining_at(now) {
                Some(Duration::ZERO) => Self::Expired,
                Some(left) => return left,
                None => Self::Invalid,
            };
        }
        Duration::ZERO
    }

    pub(super) fn show(&mut self, ctx: &Context, local_id: Option<&str>, chinese: bool) {
        if matches!(self, Self::Closed) {
            return;
        }
        let Some(local_id) = local_id.filter(|_| !hidden(ctx)) else {
            self.close();
            return;
        };
        if matches!(self, Self::Active { listener, .. } if listener != local_id) {
            *self = Self::Invalid;
        }
        let remaining = self.update_deadline(Instant::now());

        let text = |zh, en| if chinese { zh } else { en };
        let hint = text(
            "只让同一局域网内你信任的手机扫码。请保持此窗口在前台，直到手机加入成功。加入后在手机上选择要观看的共享。",
            "Scan with a trusted phone on the same local network. Keep this window in front until the phone joins, then choose what to watch on the phone.",
        );
        let message = match self {
            Self::Unavailable => Some(text(
                "暂时无法直连。请检查局域网和附近设备，然后刷新。",
                "No direct connection available. Check your local network and Nearby, then refresh.",
            )),
            Self::Invalid => Some(text(
                "二维码已失效，请刷新。",
                "This code is no longer valid. Refresh to get a new one.",
            )),
            Self::Expired => Some(text(
                "二维码已过期。请刷新后用手机重新扫码。",
                "This code has expired. Refresh it and scan again on your phone.",
            )),
            Self::EncodingFailed => Some(text(
                "无法生成二维码，请刷新。",
                "Could not create the QR code. Try refreshing.",
            )),
            Self::Active { .. } => None,
            Self::Closed => return,
        };

        let palette = Palette::new(ctx.global_style().visuals.dark_mode);
        let frame = palette.dialog();
        let viewport = ctx.content_rect();
        let height = (viewport.height() - 36.0 - frame.total_margin().sum().y).max(0.0);
        let id = Id::new("nearby-invitation");
        let result = Modal::new(id)
            .area(Modal::default_area(id).fade_in(false))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width((viewport.width() - 96.0).clamp(240.0, 400.0));
                ui.set_max_height(height);
                let close = v2::dialog_header(
                    ui,
                    text("扫码加入附近设备", "Join Nearby"),
                    text("关闭二维码", "Close QR code"),
                )
                .clicked();
                ui.label(RichText::new(hint).color(palette.muted));

                // Reserve the action row even when the symbol has to shrink.
                let side = (ui.available_height() - 40.0 - ui.spacing().item_spacing.y)
                    .clamp(0.0, ui.available_width().min(300.0));
                let (area, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
                let warning = message.or_else(|| {
                    (side < 128.0).then_some(text(
                        "请放大窗口以显示二维码。",
                        "Enlarge the window to show the code.",
                    ))
                });
                let symbol = if let Some(warning) = warning {
                    let label = egui::Label::new(RichText::new(warning).color(palette.warning));
                    ui.place(area, label.wrap());
                    None
                } else {
                    Some((ui.painter().clone(), area))
                };
                let refresh = ui
                    .horizontal(|ui| {
                        if message.is_none() {
                            let seconds =
                                remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0);
                            let countdown = RichText::new(if chinese {
                                format!("{seconds} 秒后过期")
                            } else {
                                format!("Expires in {seconds}s")
                            });
                            if seconds <= 10 {
                                ui.label(countdown.strong().color(palette.warning));
                            } else {
                                ui.label(countdown);
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = text("刷新二维码", "Refresh code");
                            v2::action(ui, label, vec2(112.0, 40.0), true).clicked()
                        })
                        .inner
                    })
                    .inner;
                (close, refresh, symbol)
            });
        let dismiss = result.should_close();
        let (close, refresh, symbol) = result.inner;
        // Decide before painting so even the dismiss/refresh frame omits the previous code.
        if close || dismiss {
            self.close();
            ctx.request_repaint();
        } else if refresh {
            self.open(ctx, local_id);
            ctx.request_repaint();
        } else if message.is_none() {
            let left = self.update_deadline(Instant::now());
            if let Self::Active { qr, .. } = self {
                if let Some((painter, area)) = symbol {
                    qr.paint(&painter, area);
                }
                ctx.request_repaint_after(left.min(Duration::from_secs(1)));
            } else {
                ctx.request_repaint();
            }
        }
    }
}

fn hidden(ctx: &Context) -> bool {
    ctx.input(|input| {
        let viewport = input.viewport();
        !input.raw.focused
            || viewport.focused == Some(false)
            || viewport.visible() == Some(false)
            || viewport.close_requested()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_code_offers_refresh_without_a_countdown() {
        let ctx = Context::default();
        moqcast_ui::install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        moqcast_ui::v2::install(&ctx);
        let mut dialog = Dialog::Expired;
        let render = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(680.0, 520.0),
            )),
            ..Default::default()
        };
        for chinese in [false, true] {
            let mut draw = || {
                let mut output =
                    ctx.run_ui(render(), |ui| dialog.show(ui.ctx(), Some("local"), chinese));
                output.textures_delta.clear();
                output
            };
            draw();
            let output = draw();
            let labels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else {
                        return None;
                    };
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    shape
                        .clip_rect
                        .intersects(rect)
                        .then_some(text.galley.job.text.as_str())
                })
                .collect();
            let (expired, refresh, countdown) = if chinese {
                ("二维码已过期", "刷新二维码", "秒后过期")
            } else {
                ("This code has expired", "Refresh code", "Expires in")
            };
            assert!(labels.iter().any(|s| s.contains(expired)));
            assert!(labels.contains(&refresh));
            assert!(!labels.iter().any(|s| s.contains(countdown)));
        }
    }
}
