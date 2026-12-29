//! Capture selection retains the Linux Portal/X11 ownership boundary.
use super::super::{AppSnapshot, CaptureSource, Locale, MediaState, SourceCatalog, UserCommand};
use crate::app::media_diagnostics::ShareAudience;
use eframe::egui;
use moqcast_ui::v2::{self, Action, ActionTone, Palette, StatusTone};
pub(in crate::app) fn show(
    ui: &mut egui::Ui,
    locale: Locale,
    snapshot: &AppSnapshot,
    audio: &mut bool,
    developer: bool,
    format: &mut crate::app::media_diagnostics::FormatDraft,
    selected: &mut Option<CaptureSource>,
    relay: Option<Option<crate::relay::PublishPrefix>>,
) -> Option<UserCommand> {
    show_inner(
        ui, locale, snapshot, audio, developer, format, selected, relay, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::app) fn show_with_prefix_ui(
    ui: &mut egui::Ui,
    locale: Locale,
    snapshot: &AppSnapshot,
    audio: &mut bool,
    developer: bool,
    format: &mut crate::app::media_diagnostics::FormatDraft,
    selected: &mut Option<CaptureSource>,
    prefix_ui: Option<&mut dyn FnMut(&mut egui::Ui, bool) -> Option<crate::relay::PublishPrefix>>,
) -> Option<UserCommand> {
    show_inner(
        ui,
        locale,
        snapshot,
        audio,
        developer,
        format,
        selected,
        Some(None),
        prefix_ui,
    )
}

#[allow(clippy::too_many_arguments)]
fn show_inner(
    ui: &mut egui::Ui,
    locale: Locale,
    snapshot: &AppSnapshot,
    audio: &mut bool,
    developer: bool,
    format: &mut crate::app::media_diagnostics::FormatDraft,
    selected: &mut Option<CaptureSource>,
    mut relay: Option<Option<crate::relay::PublishPrefix>>,
    mut prefix_ui: Option<
        &mut dyn FnMut(&mut egui::Ui, bool) -> Option<crate::relay::PublishPrefix>,
    >,
) -> Option<UserCommand> {
    let mut command = None;
    let editable = snapshot.media == MediaState::Idle;
    // Reconcile before drawing the fixed action area so it cannot act on stale sources.
    match &snapshot.sources {
        SourceCatalog::Failed(_) => *selected = None,
        SourceCatalog::Portal
            if editable
                && !matches!(
                    selected,
                    Some(CaptureSource::Portal | CaptureSource::PortalWindow)
                ) =>
        {
            *selected = Some(CaptureSource::Portal)
        }
        _ => {}
    }
    let outer = ui.available_rect_before_wrap();
    let action_rect = egui::Rect::from_min_max(
        egui::pos2(outer.left(), (outer.bottom() - 56.0).max(outer.top())),
        outer.right_bottom(),
    );
    let mut retry = false;
    let mut can_start = false;
    let mut relay_disabled_reason: Option<&str> = None;
    let content = egui::Rect::from_min_max(
        outer.min,
        egui::pos2(outer.right(), (action_rect.top() - 12.0).max(outer.top())),
    );
    let relay_draft = relay.is_some() && editable;
    ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
        ui.scope(|ui| {
            let p = Palette::for_ui(ui);
            let paint_sources = |ui: &mut egui::Ui,
                                 list_height: f32,
                                 command: &mut Option<UserCommand>,
                                 selected: &mut Option<CaptureSource>| {
                ui.add_enabled_ui(editable, |ui| {
                    match &snapshot.sources {
                        SourceCatalog::Unloaded => {
                            if editable {
                                command.get_or_insert(UserCommand::RefreshCaptureSources);
                            }
                        }
                        SourceCatalog::Loading => {
                            ui.spinner();
                        }
                        SourceCatalog::Portal => {
                            let mut kind = matches!(selected, Some(CaptureSource::PortalWindow));
                            let options = [
                                (false, locale.text("屏幕", "Screen")),
                                (true, locale.text("窗口", "Window")),
                            ];
                            if v2::segmented(ui, &mut kind, &options) {
                                *selected = Some(if kind {
                                    CaptureSource::PortalWindow
                                } else {
                                    CaptureSource::Portal
                                });
                            }
                            ui.add_space(12.0);
                            ui.label(locale.text(
                                "开始共享时，由系统选择具体屏幕或窗口。",
                                "Choose the screen or window in the system picker when sharing starts.",
                            ));
                        }
                        SourceCatalog::Ready(choices) => {
                            // Keep refresh and audio controls outside the source viewport.
                            v2::source_list(ui, list_height, |ui| {
                                for source in choices {
                                    let label = source.label();
                                    if v2::source_row(
                                        ui,
                                        &label,
                                        selected.as_ref() == Some(source),
                                        editable,
                                    )
                                    .clicked()
                                    {
                                        *selected = Some(source.clone());
                                    }
                                }
                            });
                            if choices.is_empty() {
                                ui.label(locale.text("没有可共享的屏幕", "No screens available"));
                            } else if selected.is_some()
                                && snapshot.sources.selected(selected.as_ref()).is_none()
                            {
                                v2::notice(
                                    ui,
                                    StatusTone::Warning,
                                    locale.text(
                                        "来源已变化，请重新选择。",
                                        "The source changed. Select again.",
                                    ),
                                );
                            }
                        }
                        SourceCatalog::Failed(_) => v2::notice(
                            ui,
                            StatusTone::Error,
                            locale.text(
                                "来源不可用，请刷新后重试。",
                                "Sources unavailable. Refresh and retry.",
                            ),
                        ),
                    }
                    if matches!(
                        snapshot.sources,
                        SourceCatalog::Ready(_) | SourceCatalog::Failed(_)
                    ) && v2::action(
                        ui,
                        locale.text("刷新来源", "Refresh sources"),
                        egui::vec2(120.0, 40.0),
                        true,
                    )
                    .clicked()
                    {
                        command.get_or_insert(UserCommand::RefreshCaptureSources);
                    }
                });
            };

            if relay_draft {
                egui::ScrollArea::vertical()
                    .id_salt("relay-share-form")
                    .max_height(content.height().max(0.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        p.card().inner_margin(16).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if let Some(render_prefix) = prefix_ui.as_deref_mut() {
                                relay = Some(render_prefix(ui, editable));
                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(6.0);
                            }
                            ui.strong(locale.text("共享来源", "Share source"));
                            ui.add_space(6.0);
                            paint_sources(
                                ui,
                                (content.height() - 372.0).clamp(64.0, 200.0),
                                &mut command,
                                selected,
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);
                            ui.strong(locale.text("编码与声音", "Encoding and sound"));
                            ui.add_space(4.0);
                            crate::app::media_diagnostics::sharing(
                                ui,
                                locale == Locale::Chinese,
                                true,
                                developer,
                            );
                            relay_disabled_reason = if snapshot.relay.lifecycle.phase()
                                != crate::relay::Phase::Connected
                            {
                                Some(locale.text(
                                    "请先连接 Relay 服务器",
                                    "Connect to a Relay server first",
                                ))
                            } else if !ui.is_enabled() {
                                Some(locale.text(
                                    "正在开始共享，请稍候",
                                    "Starting sharing; please wait",
                                ))
                            } else if matches!(relay, Some(None)) {
                                Some(locale.text(
                                    "请输入有效的发布前缀",
                                    "Enter a valid publication prefix",
                                ))
                            } else if snapshot.sources.selected(selected.as_ref()).is_none() {
                                Some(locale.text(
                                    "请先选择共享来源",
                                    "Select a sharing source first",
                                ))
                            } else {
                                None
                            };
                            can_start = editable
                                && relay
                                    .as_ref()
                                    .map_or_else(|| snapshot.access().publish(), Option::is_some)
                                && snapshot.sources.selected(selected.as_ref()).is_some();
                            if editable {
                                retry = format.sharing(
                                    ui,
                                    locale == Locale::Chinese,
                                    snapshot.failed_encoder,
                                    true,
                                    can_start,
                                    ShareAudience::Relay,
                                );
                            }
                            ui.add_space(4.0);
                            let audio_label = locale.system_audio();
                            let audio_note = locale.text(
                                "系统声音包含设备输出，不限于所选窗口。",
                                "System sound includes device output, not only the selected window.",
                            );
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add_enabled_ui(editable, |ui| {
                                            v2::switch(ui, audio, audio_label)
                                                .on_hover_text(locale.system_audio_hint());
                                        });
                                        ui.with_layout(
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.label(egui::RichText::new(audio_label).size(14.0));
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(audio_note)
                                                            .size(12.0)
                                                            .color(p.muted),
                                                    )
                                                    .wrap(),
                                                );
                                            },
                                        );
                                    },
                                );
                            });
                            if matches!(
                                snapshot.media,
                                MediaState::PreparingView { .. }
                                    | MediaState::Viewing { .. }
                                    | MediaState::StoppingView { .. }
                            ) {
                                v2::notice(
                                    ui,
                                    StatusTone::Neutral,
                                    locale.text(
                                        "停止观看后可开始共享。",
                                        "Stop watching before sharing.",
                                    ),
                                );
                            }
                            if let Some(reason) = &snapshot.last_error
                                && (!editable || format.failure(snapshot.failed_encoder).is_none())
                            {
                                v2::notice(ui, StatusTone::Error, reason);
                            }
                        });
                    });
                return;
            }

            ui.label(
                egui::RichText::new(locale.text("共享设置", "Sharing settings"))
                    .size(20.0)
                    .variation(b"wght", 600.0),
            );
            ui.add_space(18.0);
            p.card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                paint_sources(
                    ui,
                    (content.height() - 416.0).clamp(48.0, 240.0),
                    &mut command,
                    selected,
                );
            });
            ui.add_space(16.0);
            egui::ScrollArea::vertical()
                .id_salt("sharing-options")
                .max_height((content.bottom() - ui.cursor().top()).max(0.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    crate::app::media_diagnostics::sharing(
                        ui,
                        locale == Locale::Chinese,
                        true,
                        developer,
                    );
                    can_start = editable
                        && relay
                            .as_ref()
                            .map_or_else(|| snapshot.access().publish(), Option::is_some)
                        && snapshot.sources.selected(selected.as_ref()).is_some();
                    if relay.is_some()
                        && !editable
                        && !matches!(
                            snapshot.media,
                            MediaState::Publishing
                                | MediaState::StoppingPublish
                                | MediaState::PreparingPublish
                        )
                    {
                        relay_disabled_reason = Some(locale.text(
                            "请先停止当前观看",
                            "Stop watching first",
                        ));
                    }
                    if editable {
                        let chinese = locale == Locale::Chinese;
                        #[cfg(target_os = "linux")]
                        let hint = if snapshot.access().ready && ui.is_enabled() {
                            let peers = snapshot.peers.values().filter(|peer| peer.facts().discovered);
                            crate::nearby_media::format_hint(
                                format.selected(),
                                crate::nearby_media::SendPolicy::Compatible,
                                peers.map(|peer| peer.capabilities),
                                chinese,
                            )
                        } else {
                            None
                        };
                        #[cfg(not(target_os = "linux"))]
                        let hint = None;
                        retry = format.sharing(
                            ui,
                            chinese,
                            snapshot.failed_encoder,
                            true,
                            can_start,
                            ShareAudience::Nearby(hint),
                        );
                    }
                    v2::settings_row(ui, locale.system_audio(), |ui| {
                        ui.add_enabled_ui(editable, |ui| {
                            v2::switch(ui, audio, locale.system_audio())
                                .on_hover_text(locale.system_audio_hint());
                        });
                    });
                    ui.label(
                        egui::RichText::new(locale.text(
                            "系统声音包含设备输出，不限于所选窗口。",
                            "System sound includes device output, not only the selected window.",
                        ))
                        .small()
                        .color(p.muted),
                    );
                    if editable && relay.is_none() && !snapshot.access().ready {
                        v2::notice(
                            ui,
                            StatusTone::Neutral,
                            locale.enable_nearby_before_sharing(),
                        );
                    }
                    if matches!(
                        snapshot.media,
                        MediaState::PreparingView { .. }
                            | MediaState::Viewing { .. }
                            | MediaState::StoppingView { .. }
                    ) {
                        v2::notice(
                            ui,
                            StatusTone::Neutral,
                            locale.text("停止观看后可开始共享。", "Stop watching before sharing."),
                        );
                    }
                    if matches!(
                        snapshot.media,
                        MediaState::PreparingPublish | MediaState::Publishing
                    ) && let Some(reason) = &snapshot.publish_audio_error
                    {
                        let label = if snapshot.media == MediaState::Publishing {
                            locale.text(
                                "系统声音不可用，画面共享继续。",
                                "System audio unavailable; video sharing continues.",
                            )
                        } else {
                            locale.text("系统声音不可用。", "System audio unavailable.")
                        };
                        v2::notice(ui, StatusTone::Warning, &format!("{label} {reason}"));
                    }
                    if let Some(reason) = &snapshot.last_error
                        && (!editable || format.failure(snapshot.failed_encoder).is_none())
                    {
                        v2::notice(ui, StatusTone::Error, reason);
                    }
                });
        });
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(action_rect), |ui| {
        let layout = if relay_draft {
            egui::Layout::right_to_left(egui::Align::Center)
        } else {
            egui::Layout::left_to_right(egui::Align::Center)
        };
        ui.with_layout(layout, |ui| {
            let (label, enabled, tone) = match snapshot.media {
                MediaState::Publishing => (locale.stop_sharing(), true, ActionTone::Danger),
                MediaState::StoppingPublish => (locale.stopping_share(), false, ActionTone::Danger),
                MediaState::PreparingPublish => {
                    (locale.preparing_share(), false, ActionTone::Neutral)
                }
                MediaState::Idle
                    if relay.is_none()
                        && !snapshot.discovery.is_active()
                        && !snapshot.lan_stopping =>
                {
                    (
                        locale.text("开启附近设备", "Turn on Nearby"),
                        true,
                        ActionTone::Accent,
                    )
                }
                _ => (
                    locale.text("开始共享", "Start sharing"),
                    can_start,
                    if relay.is_some() {
                        ActionTone::Primary
                    } else {
                        ActionTone::Accent
                    },
                ),
            };
            let mut response = (Action {
                label,
                size: egui::vec2(164.0, 40.0),
                enabled,
                tone,
            })
            .show(ui);
            if let Some(reason) = relay_disabled_reason {
                response = response.on_disabled_hover_text(reason);
            }
            if response.clicked()
                || (retry
                    && enabled
                    && editable
                    && (relay.is_some() || snapshot.access().publish()))
            {
                command = Some(match snapshot.media {
                    MediaState::Publishing if relay.is_some() => {
                        UserCommand::Relay(crate::relay::Command::Stop(snapshot.route.clone()))
                    }
                    MediaState::Publishing => UserCommand::StopScreenShare,
                    MediaState::Idle
                        if relay.is_none()
                            && !snapshot.discovery.is_active()
                            && !snapshot.lan_stopping =>
                    {
                        UserCommand::StartDiscovery
                    }
                    _ if let Some(Some(prefix)) = relay.clone() => UserCommand::StartRelayShare {
                        connection: snapshot.relay.lifecycle.generation(),
                        prefix,
                        system_audio: *audio,
                        video: format.video(relay.is_none()),
                        source: snapshot
                            .sources
                            .selected(selected.as_ref())
                            .expect("enabled source"),
                    },
                    _ => UserCommand::StartScreenShare {
                        system_audio: *audio,
                        video: format.video(relay.is_none()),
                        source: snapshot
                            .sources
                            .selected(selected.as_ref())
                            .expect("enabled source selection"),
                    },
                });
            }
        });
    });
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_window_choice_survives_rendering() {
        let mut selected = Some(CaptureSource::PortalWindow);
        let mut audio = false;
        let snapshot = AppSnapshot {
            sources: SourceCatalog::Portal,
            ..AppSnapshot::default()
        };
        let context = egui::Context::default();
        let frame = context.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui,
                Locale::English,
                &snapshot,
                &mut audio,
                false,
                &mut Default::default(),
                &mut selected,
                None,
            );
        });
        frame.drop_without_applying_deltas();
        assert_eq!(selected, Some(CaptureSource::PortalWindow));
    }

    #[test]
    fn failed_source_catalog_clears_selection_before_refresh() {
        let source = CaptureSource::Display {
            id: "x11:0".into(),
            name: "DP-1".into(),
            width: 1920,
            height: 1080,
        };
        let mut selected = Some(source.clone());
        let mut audio = false;
        let snapshot = AppSnapshot {
            sources: SourceCatalog::Failed("Source changed. Refresh and select again.".into()),
            ..AppSnapshot::default()
        };
        let context = egui::Context::default();
        let frame = context.run_ui(egui::RawInput::default(), |ui| {
            show(
                ui,
                Locale::English,
                &snapshot,
                &mut audio,
                false,
                &mut Default::default(),
                &mut selected,
                None,
            );
        });
        frame.drop_without_applying_deltas();
        assert!(selected.is_none());
        assert!(
            SourceCatalog::Ready(vec![source])
                .selected(selected.as_ref())
                .is_none()
        );
    }
}

#[cfg(test)]
mod layout_checks {
    use super::*;
    fn render(
        ctx: &egui::Context,
        snapshot: &AppSnapshot,
        selected: &mut Option<CaptureSource>,
        events: Vec<egui::Event>,
    ) -> (Option<UserCommand>, Option<egui::Rect>) {
        let mut command = None;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(380.0, 420.0),
                )),
                events,
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    command = show(
                        ui,
                        Locale::English,
                        snapshot,
                        &mut false,
                        false,
                        &mut Default::default(),
                        selected,
                        None,
                    );
                });
            },
        );
        let label = if snapshot.access().ready {
            "Start sharing"
        } else {
            "Turn on Nearby"
        };
        let rect = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => Some(
                text.galley
                    .rect
                    .translate(text.pos.to_vec2())
                    .intersect(shape.clip_rect),
            ),
            _ => None,
        });
        output.drop_without_applying_deltas();
        (command, rect)
    }
    fn click(
        ctx: &egui::Context,
        s: &AppSnapshot,
        selected: &mut Option<CaptureSource>,
        pos: egui::Pos2,
    ) -> Option<UserCommand> {
        let event = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(
            ctx,
            s,
            selected,
            vec![egui::Event::PointerMoved(pos), event(true)],
        );
        render(ctx, s, selected, vec![event(false)]).0
    }
    #[test]
    fn encoder_recovery_retry_submits_original_relay_draft() {
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let source = CaptureSource::Display {
            id: "fixture".into(),
            name: "Synthetic".into(),
            width: 800,
            height: 600,
        };
        let snapshot = AppSnapshot {
            sources: SourceCatalog::Ready(vec![source.clone()]),
            failed_encoder: Some((4, crate::video_format::EncoderFailure::Busy)),
            ..Default::default()
        };
        let prefix = crate::relay::PublishPrefix::parse("retry-test").unwrap();
        let mut format = crate::app::media_diagnostics::FormatDraft::default();
        format.submitted(None);
        let mut selected = Some(source.clone());
        let mut audio = true;
        let mut frame = |events| {
            let mut command = None;
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1040.0, 820.0),
                    )),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        command = show(
                            ui,
                            Locale::English,
                            &snapshot,
                            &mut audio,
                            false,
                            &mut format,
                            &mut selected,
                            Some(Some(prefix.clone())),
                        );
                    });
                },
            );
            let retry = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Retry" => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                _ => None,
            });
            out.drop_without_applying_deltas();
            (command, retry)
        };
        let (command, retry) = frame(vec![]);
        assert!(command.is_none());
        let pos = retry.expect("the busy encoder offers a retry");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        assert!(
            frame(vec![egui::Event::PointerMoved(pos), button(true)])
                .0
                .is_none()
        );
        let sent = frame(vec![button(false)]).0;
        assert!(matches!(sent, Some(UserCommand::StartRelayShare {
                source: s, prefix: p, system_audio: true, video, ..
            }) if s == source && p == prefix && video == crate::video_format::ShareVideo::default()));
    }

    #[test]
    fn explicit_nearby_action_wins_over_automatic_source_refresh() {
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let s = AppSnapshot::default();
        let mut selected = None;
        let (_, rect) = render(&ctx, &s, &mut selected, vec![]);
        assert!(matches!(
            click(&ctx, &s, &mut selected, rect.unwrap().center()),
            Some(UserCommand::StartDiscovery)
        ));
    }
    #[test]
    fn long_source_list_keeps_start_visible_and_clickable() {
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let choices = (0..40)
            .map(|i| CaptureSource::Display {
                id: format!("x11:{i}"),
                name: format!("Display {i}"),
                width: 1920,
                height: 1080,
            })
            .collect::<Vec<_>>();
        let expected = choices[0].clone();
        let mut selected = Some(expected.clone());
        let mut s = AppSnapshot {
            sources: SourceCatalog::Ready(choices),
            ..Default::default()
        };
        s.local_peer_id = Some("local".into());
        s.discovery = crate::app::DiscoveryState::Ready;
        let (_, rect) = render(&ctx, &s, &mut selected, vec![]);
        let rect = rect.unwrap();
        assert!(rect.is_positive() && rect.bottom() <= 420.0);
        assert!(
            matches!(click(&ctx,&s,&mut selected,rect.center()),Some(UserCommand::StartScreenShare{source,..}) if source==expected)
        );
    }
    #[test]
    fn scrolling_sources_does_not_move_audio_refresh_or_start() {
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let sources = (0..40)
            .map(|i| CaptureSource::Display {
                id: format!("x11:{i}"),
                name: format!("Display {i}"),
                width: 1920,
                height: 1080,
            })
            .collect::<Vec<_>>();
        let mut selected = Some(sources[0].clone());
        let s = AppSnapshot {
            sources: SourceCatalog::Ready(sources),
            local_peer_id: Some("local".into()),
            discovery: crate::app::DiscoveryState::Ready,
            ..Default::default()
        };
        let mut frame = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1040.0, 640.0),
                    )),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        show(
                            ui,
                            Locale::English,
                            &s,
                            &mut false,
                            false,
                            &mut Default::default(),
                            &mut selected,
                            None,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            out
        };
        let text_rect = |out: &egui::FullOutput, label: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => Some(
                        t.galley
                            .rect
                            .translate(t.pos.to_vec2())
                            .intersect(s.clip_rect),
                    ),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let before = frame(vec![]);
        let labels = ["Refresh sources", "System audio", "Start sharing"];
        let fixed = labels.map(|l| text_rect(&before, l));
        assert!(fixed.iter().all(|r| r.is_positive()));
        let (first, point) = before
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text.starts_with("Display 0") => {
                    Some((t.galley.job.text.clone(), t.pos + egui::vec2(5.0, 5.0)))
                }
                _ => None,
            })
            .unwrap();
        frame(vec![
            egui::Event::PointerMoved(point),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                delta: egui::vec2(0.0, -400.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let mut after = frame(vec![]);
        for _ in 0..20 {
            after = frame(vec![]);
        }
        for (label, rect) in labels.into_iter().zip(fixed) {
            assert_eq!(text_rect(&after, label), rect, "{label} must remain fixed");
        }
        assert!(
            !after.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Text(t) if t.galley.job.text == first
                && t.galley.rect.translate(t.pos.to_vec2()).intersect(s.clip_rect).is_positive()
            )),
            "the source list must actually scroll"
        );
    }
}
