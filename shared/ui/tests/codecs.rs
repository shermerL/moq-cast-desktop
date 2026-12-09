//! Interactive click, keyboard, layout, visibility, and offscreen rendering contract tests
//! for `moqcast_ui::v2::codecs`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;

use egui::{
    Color32, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Theme,
    ThemePreference, pos2, vec2,
};
use moqcast_ui::v2::codecs::{
    self, CodecAction, CodecCapabilitiesView, CodecCapabilityStatus, CodecCellId, CodecCellView,
    CodecDeveloperDetails, CodecDirection, CodecFormat, CodecLastValid, CodecPanelState,
    CodecProbeProgress, CodecProbeState, CodecRowView, SettingsSubpage, ShareFormatAction,
    ShareFormatRecovery, ShareFormatView, WatchReturnOrigin,
};
use moqcast_ui::v2::{self, Palette};
use moqcast_ui::{NOTO_SANS_SC, PlayerInfoLocale, install_ui_font};

fn setup_ctx(dark: bool, zoom_factor: f32) -> Context {
    let ctx = Context::default();
    install_ui_font(&ctx, Cow::Borrowed(NOTO_SANS_SC));
    v2::install(&ctx);
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
    ctx.all_styles_mut(|style| {
        style.animation_time = 0.0;
    });
    ctx.set_zoom_factor(zoom_factor);
    ctx
}

fn probed_rows(locale: PlayerInfoLocale) -> [CodecRowView<'static>; 5] {
    let zh = matches!(locale, PlayerInfoLocale::Chinese);
    [
        CodecRowView {
            format: CodecFormat::H264,
            encode: CodecCellView {
                status: CodecCapabilityStatus::Passed,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "通过 1080p · 30 fps 共享编码测试，默认兼容性最佳。"
                } else {
                    "Passed 1080p · 30 fps share encode check. Best compatibility."
                },
                paths: None,
                last_valid: None,
                developer: Some(CodecDeveloperDetails {
                    backend: Some("VideoToolbox"),
                    execution: Some(if zh {
                        "已实测硬件加速"
                    } else {
                        "Verified hardware"
                    }),
                    adapter: Some("Apple M3 GPU"),
                    driver: Some("fixture-driver-1"),
                    profile: Some("High · 8-bit"),
                    spec: Some("1920x1080 @ 30 fps"),
                    frames: Some(60),
                    elapsed_ms: Some(1920),
                    measured_fps: Some(31.2),
                    payload_bytes: Some(1_048_576),
                    bitrate_kbps: Some(4200),
                    detail: None,
                }),
            },
            decode: CodecCellView {
                status: CodecCapabilityStatus::Passed,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "通过 1080p · 30 fps 观看解码测试。"
                } else {
                    "Passed 1080p · 30 fps watch decode check."
                },
                paths: None,
                last_valid: None,
                developer: Some(CodecDeveloperDetails {
                    backend: Some("VideoToolbox"),
                    execution: Some(if zh {
                        "已实测硬件加速"
                    } else {
                        "Verified hardware"
                    }),
                    adapter: Some("Apple M3 GPU"),
                    driver: None,
                    profile: Some("High · 8-bit"),
                    spec: Some("1920x1080 @ 30 fps"),
                    frames: Some(60),
                    elapsed_ms: Some(980),
                    measured_fps: Some(61.2),
                    payload_bytes: Some(920_000),
                    bitrate_kbps: Some(3680),
                    detail: None,
                }),
            },
        },
        CodecRowView {
            format: CodecFormat::H265,
            encode: CodecCellView {
                status: CodecCapabilityStatus::BelowTarget,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "可以出帧，但未能稳定达到 1080p · 30 fps 目标。动态画面可能掉帧。"
                } else {
                    "Produces frames, but did not sustain 1080p · 30 fps. Motion may drop frames."
                },
                paths: None,
                last_valid: None,
                developer: Some(CodecDeveloperDetails {
                    backend: Some("MediaFoundation"),
                    execution: Some(if zh {
                        "未证实（仅后端名不可推定硬解）"
                    } else {
                        "Unverified (backend name alone is not proof)"
                    }),
                    adapter: Some("Display Adapter 0"),
                    driver: None,
                    profile: Some("Main · 8-bit"),
                    spec: Some("1920x1080 @ 30 fps"),
                    frames: Some(36),
                    elapsed_ms: Some(2000),
                    measured_fps: Some(18.0),
                    payload_bytes: Some(640_000),
                    bitrate_kbps: Some(2560),
                    detail: Some("SUSTAINED_FPS_BELOW_TARGET"),
                }),
            },
            decode: CodecCellView {
                status: CodecCapabilityStatus::Passed,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "通过 1080p · 30 fps 观看解码测试。"
                } else {
                    "Passed 1080p · 30 fps watch decode check."
                },
                paths: None,
                last_valid: None,
                developer: Some(CodecDeveloperDetails {
                    backend: Some("VideoToolbox"),
                    execution: Some(if zh {
                        "已实测硬件加速"
                    } else {
                        "Verified hardware"
                    }),
                    adapter: Some("Apple M3 GPU"),
                    driver: None,
                    profile: Some("Main · 8-bit"),
                    spec: Some("1920x1080 @ 30 fps"),
                    frames: Some(60),
                    elapsed_ms: Some(990),
                    measured_fps: Some(60.6),
                    payload_bytes: Some(810_000),
                    bitrate_kbps: Some(3240),
                    detail: None,
                }),
            },
        },
        CodecRowView {
            format: CodecFormat::Av1,
            encode: CodecCellView {
                status: CodecCapabilityStatus::Unavailable,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "本机没有可用的 AV1 共享编码路径。可改用 H.264 或其他可用格式共享。"
                } else {
                    "No usable AV1 share encode path on this device. Use H.264 or another format."
                },
                paths: None,
                last_valid: None,
                developer: Some(CodecDeveloperDetails {
                    backend: Some("libaom"),
                    execution: Some(if zh {
                        "无可用编码器"
                    } else {
                        "No encoder available"
                    }),
                    adapter: Some("CPU"),
                    driver: None,
                    profile: Some("Main · 8-bit"),
                    spec: Some("1920x1080 @ 30 fps"),
                    frames: Some(0),
                    elapsed_ms: Some(45),
                    measured_fps: Some(0.0),
                    payload_bytes: None,
                    bitrate_kbps: None,
                    detail: Some("ENCODER_UNSUPPORTED"),
                }),
            },
            decode: CodecCellView {
                status: CodecCapabilityStatus::Passed,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "通过 1080p · 30 fps 观看解码测试，本机可直接观看 AV1 共享。"
                } else {
                    "Passed 1080p · 30 fps watch decode check. This device can watch AV1 streams."
                },
                paths: None,
                last_valid: None,
                developer: Some(CodecDeveloperDetails {
                    backend: Some("dav1d"),
                    execution: Some(if zh {
                        "软件解码（已核实）"
                    } else {
                        "Software decode (verified)"
                    }),
                    adapter: Some("CPU"),
                    driver: None,
                    profile: Some("Main · 8-bit"),
                    spec: Some("1920x1080 @ 30 fps"),
                    frames: Some(48),
                    elapsed_ms: Some(1000),
                    measured_fps: Some(48.0),
                    payload_bytes: Some(512_000),
                    bitrate_kbps: Some(2048),
                    detail: None,
                }),
            },
        },
        CodecRowView {
            format: CodecFormat::Vp8,
            encode: CodecCellView {
                status: CodecCapabilityStatus::Busy,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "编码资源被临时占用，本次未能测试。请结束占用会话后重试。"
                } else {
                    "Encoder resources temporarily in use. Stop active media and retry."
                },
                paths: None,
                last_valid: Some(CodecLastValid {
                    status: CodecCapabilityStatus::Passed,
                    spec: "1080p · 30 fps",
                }),
                developer: Some(CodecDeveloperDetails {
                    backend: Some("libvpx"),
                    execution: Some(if zh { "资源占用" } else { "Resource busy" }),
                    adapter: Some("CPU"),
                    driver: None,
                    profile: Some("Profile 0 · 8-bit"),
                    spec: Some("1920x1080 @ 30 fps"),
                    frames: None,
                    elapsed_ms: Some(12),
                    measured_fps: None,
                    payload_bytes: None,
                    bitrate_kbps: None,
                    detail: Some("ERROR_BUSY"),
                }),
            },
            decode: CodecCellView {
                status: CodecCapabilityStatus::Incomplete,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "检测已取消，该项未完成。点击「重新检测」可继续测试。"
                } else {
                    "Check cancelled before completion. Click \"Check again\" to retry."
                },
                paths: None,
                last_valid: Some(CodecLastValid {
                    status: CodecCapabilityStatus::Passed,
                    spec: "1080p · 30 fps",
                }),
                developer: Some(CodecDeveloperDetails {
                    backend: Some("libvpx"),
                    execution: Some(if zh { "检测已取消" } else { "Cancelled" }),
                    adapter: Some("CPU"),
                    driver: None,
                    profile: Some("Profile 0 · 8-bit"),
                    spec: None,
                    frames: Some(12),
                    elapsed_ms: Some(210),
                    measured_fps: None,
                    payload_bytes: None,
                    bitrate_kbps: None,
                    detail: Some("PROBE_CANCELLED"),
                }),
            },
        },
        CodecRowView {
            format: CodecFormat::Vp9,
            encode: CodecCellView {
                status: CodecCapabilityStatus::Recheck,
                spec: "1080p · 30 fps",
                reason: if zh {
                    "本机环境可能已变化，建议重新检测。"
                } else {
                    "Device environment may have changed. Run Check again to verify."
                },
                paths: None,
                last_valid: Some(CodecLastValid {
                    status: CodecCapabilityStatus::Unavailable,
                    spec: "1080p · 30 fps",
                }),
                developer: None,
            },
            decode: CodecCellView::untested("1080p · 30 fps"),
        },
    ]
}

fn collect_shape_text(shape: &Shape, out: &mut Vec<(String, Rect, bool)>) {
    match shape {
        Shape::Text(text) => out.push((
            text.galley.job.text.clone(),
            text.visual_bounding_rect(),
            text.galley.elided,
        )),
        Shape::Vec(children) => {
            for child in children {
                collect_shape_text(child, out);
            }
        }
        _ => {}
    }
}

fn find_text_rect(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Rect> {
    all_painted_text(shapes)
        .into_iter()
        .find_map(|(text, rect, _)| (text == needle).then_some(rect))
}

fn all_painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect, bool)> {
    let mut out = Vec::new();
    for clipped in shapes {
        collect_shape_text(&clipped.shape, &mut out);
    }
    out
}

fn run_frame<R>(
    ctx: &Context,
    size: [f32; 2],
    events: Vec<Event>,
    mut ui_fn: impl FnMut(&Context) -> R,
) -> (egui::FullOutput, R) {
    let mut result = None;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]))),
        events,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |root| {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Palette::for_ui(root).canvas))
            .show(root, |_| {});
        result = Some(ui_fn(root.ctx()));
    });
    (output, result.expect("ui_fn must execute"))
}

fn click_at<R>(
    ctx: &Context,
    size: [f32; 2],
    pos: Pos2,
    mut ui_fn: impl FnMut(&Context) -> R,
) -> (egui::FullOutput, R) {
    let (mut o1, _) = run_frame(ctx, size, vec![Event::PointerMoved(pos)], &mut ui_fn);
    o1.textures_delta.clear();
    let (mut o2, _) = run_frame(
        ctx,
        size,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut ui_fn,
    );
    o2.textures_delta.clear();
    run_frame(
        ctx,
        size,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        &mut ui_fn,
    )
}

#[test]
fn settings_entry_and_back_navigation_preserve_context() {
    let ctx = setup_ctx(false, 1.0);
    let size = [680.0, 520.0];
    let mut settings_open = true;
    let mut subpage = SettingsSubpage::Home;
    let mut panel = CodecPanelState::default();
    let rows = CodecRowView::all_untested("1080p · 30 fps");

    let render = |ctx: &Context,
                  settings_open: &mut bool,
                  subpage: &mut SettingsSubpage,
                  panel: &mut CodecPanelState|
     -> Option<CodecAction> {
        if !*settings_open {
            return None;
        }
        let modal = v2::settings_dialog(ctx, |ui| match *subpage {
            SettingsSubpage::Home => {
                let close = v2::dialog_header(ui, "设置", "关闭设置").clicked();
                let mut theme = ThemePreference::Light;
                let opts = [
                    (ThemePreference::Dark, "深色"),
                    (ThemePreference::Light, "浅色"),
                ];
                v2::settings_row(ui, "外观", |ui| {
                    let _ = v2::segmented(ui, &mut theme, &opts);
                });
                if codecs::settings_entry_row(ui, PlayerInfoLocale::Chinese, CodecFormat::H264) {
                    *subpage = SettingsSubpage::VideoCodecs;
                }
                close.then_some(CodecAction::CloseDialog)
            }
            SettingsSubpage::VideoCodecs => {
                let view = CodecCapabilitiesView {
                    locale: PlayerInfoLocale::Chinese,
                    default_format: CodecFormat::H264,
                    selectable_formats: &CodecFormat::ALL,
                    target_spec: "1080p · 30 fps",
                    target_fps: Some(30),
                    probe: CodecProbeState::Idle,
                    rows,
                    session_busy: false,
                    developer_mode: true,
                };
                codecs::settings_detail_view(ui, &view, panel)
            }
        });
        codecs::apply_modal_navigation(
            ctx,
            modal.should_close(),
            modal.inner,
            settings_open,
            subpage,
        );
        modal.inner
    };

    // Stabilize modal layout
    let (mut out, _) = run_frame(&ctx, size, vec![], |c| {
        render(c, &mut settings_open, &mut subpage, &mut panel)
    });
    out.textures_delta.clear();
    let (mut out, _) = run_frame(&ctx, size, vec![], |c| {
        render(c, &mut settings_open, &mut subpage, &mut panel)
    });
    let entry_rect = find_text_rect(&out.shapes, "视频编解码").expect("entry row painted");
    assert!(
        find_text_rect(&out.shapes, "共享格式 · H.264").is_some(),
        "entry summary must show saved default format"
    );
    out.textures_delta.clear();

    // 1. Click settings entry -> drill into VideoCodecs in the same dialog
    let (mut out, _) = click_at(&ctx, size, entry_rect.center(), |c| {
        render(c, &mut settings_open, &mut subpage, &mut panel)
    });
    out.textures_delta.clear();
    assert!(settings_open);
    assert_eq!(subpage, SettingsSubpage::VideoCodecs);

    // Paint detail view (2 frames to let Modal re-center to new content height) and find Back button
    let (mut out, _) = run_frame(&ctx, size, vec![], |c| {
        render(c, &mut settings_open, &mut subpage, &mut panel)
    });
    out.textures_delta.clear();
    let (mut out, _) = run_frame(&ctx, size, vec![], |c| {
        render(c, &mut settings_open, &mut subpage, &mut panel)
    });
    let back_rect = find_text_rect(&out.shapes, "设置").expect("back button painted");
    out.textures_delta.clear();

    // 2. Click Back -> returns to Settings Home without closing dialog
    let (mut out, action) = click_at(&ctx, size, back_rect.center(), |c| {
        render(c, &mut settings_open, &mut subpage, &mut panel)
    });
    out.textures_delta.clear();
    assert_eq!(action, Some(CodecAction::Back));
    assert!(settings_open);
    assert_eq!(subpage, SettingsSubpage::Home);

    // 3. Re-enter VideoCodecs and press Escape -> drills up to Home, keeping Settings open
    subpage = SettingsSubpage::VideoCodecs;
    let (mut out, _) = run_frame(&ctx, size, vec![], |c| {
        render(c, &mut settings_open, &mut subpage, &mut panel)
    });
    out.textures_delta.clear();
    let (mut out, _) = run_frame(
        &ctx,
        size,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        |c| render(c, &mut settings_open, &mut subpage, &mut panel),
    );
    out.textures_delta.clear();
    assert!(settings_open, "first Escape should only drill up to Home");
    assert_eq!(subpage, SettingsSubpage::Home);

    // 4. Second Escape on Home -> closes Settings dialog
    let (mut out, _) = run_frame(
        &ctx,
        size,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        |c| render(c, &mut settings_open, &mut subpage, &mut panel),
    );
    out.textures_delta.clear();
    assert!(!settings_open, "Escape on Home should close Settings");
    assert_eq!(subpage, SettingsSubpage::Home);
}

#[test]
fn five_by_two_grid_clicks_update_selected_cell_and_details() {
    let ctx = setup_ctx(false, 1.0);
    let size = [1040.0, 700.0];
    let rows = probed_rows(PlayerInfoLocale::Chinese);
    let mut panel = CodecPanelState::default();

    let render = |ctx: &Context, panel: &mut CodecPanelState| {
        v2::settings_dialog(ctx, |ui| {
            let view = CodecCapabilitiesView {
                locale: PlayerInfoLocale::Chinese,
                default_format: CodecFormat::H264,
                selectable_formats: &CodecFormat::ALL,
                target_spec: "1080p · 30 fps",
                target_fps: Some(30),
                probe: CodecProbeState::Completed,
                rows,
                session_busy: false,
                developer_mode: true,
            };
            codecs::settings_detail_view(ui, &view, panel)
        })
        .inner
    };

    // Stabilize layout and measure column X coordinates + row Y coordinates
    let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
    out.textures_delta.clear();
    let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));

    let enc_hdr = find_text_rect(&out.shapes, "共享编码").expect("encode header");
    let enc_col_x = enc_hdr.center().x;
    let table_top = enc_hdr.bottom();
    let dec_col_x = find_text_rect(&out.shapes, "观看解码")
        .expect("decode header")
        .center()
        .x;
    let painted = all_painted_text(&out.shapes);
    let row_centers: Vec<(CodecFormat, f32)> = CodecFormat::ALL
        .iter()
        .map(|&fmt| {
            let y = painted
                .iter()
                .find_map(|(t, rect, _)| {
                    (t == fmt.label() && rect.top() > table_top).then_some(rect.center().y)
                })
                .unwrap_or_else(|| panic!("missing table row label {}", fmt.label()));
            (fmt, y)
        })
        .collect();
    out.textures_delta.clear();

    // Click every single one of the 10 cells and verify selection + detail heading update!
    for &(fmt, y) in &row_centers {
        for (dir, x) in [
            (CodecDirection::ShareEncode, enc_col_x),
            (CodecDirection::WatchDecode, dec_col_x),
        ] {
            let (mut out, _) = click_at(&ctx, size, pos2(x, y), |c| render(c, &mut panel));
            out.textures_delta.clear();
            assert_eq!(
                panel.selected,
                CodecCellId {
                    format: fmt,
                    direction: dir,
                },
                "clicking ({fmt:?}, {dir:?}) must select that exact cell"
            );
            let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
            let expected_heading =
                format!("{} · {}", fmt.label(), dir.label(PlayerInfoLocale::Chinese));
            assert!(
                find_text_rect(&out.shapes, &expected_heading).is_some(),
                "detail card must show {expected_heading}"
            );
            out.textures_delta.clear();
        }
    }
}

#[test]
fn start_cancel_retest_and_busy_session_guard() {
    let size = [1040.0, 700.0];
    let rows = probed_rows(PlayerInfoLocale::Chinese);

    // 1. Idle + not busy -> clicking "检测本机" emits CodecAction::Start
    {
        let ctx = setup_ctx(false, 1.0);
        let mut panel = CodecPanelState::default();
        let render = |c: &Context, p: &mut CodecPanelState| {
            v2::settings_dialog(c, |ui| {
                let view = CodecCapabilitiesView {
                    locale: PlayerInfoLocale::Chinese,
                    default_format: CodecFormat::H264,
                    selectable_formats: &CodecFormat::ALL,
                    target_spec: "1080p · 30 fps",
                    target_fps: Some(30),
                    probe: CodecProbeState::Idle,
                    rows: CodecRowView::all_untested("1080p · 30 fps"),
                    session_busy: false,
                    developer_mode: true,
                };
                codecs::settings_detail_view(ui, &view, p)
            })
            .inner
        };
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        out.textures_delta.clear();
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        let btn = find_text_rect(&out.shapes, "检测本机").expect("Start button");
        out.textures_delta.clear();
        let (mut out, act) = click_at(&ctx, size, btn.center(), |c| render(c, &mut panel));
        out.textures_delta.clear();
        assert_eq!(act, Some(CodecAction::Start));
    }

    // 2. Running -> shows progress + clicking "取消" emits CodecAction::Cancel
    {
        let ctx = setup_ctx(false, 1.0);
        let mut panel = CodecPanelState {
            selected: CodecCellId {
                format: CodecFormat::Vp8,
                direction: CodecDirection::ShareEncode,
            },
        };
        let mut running_rows = rows;
        running_rows[2].encode.status = CodecCapabilityStatus::Running;
        running_rows[2].encode.last_valid = Some(CodecLastValid {
            status: CodecCapabilityStatus::Unavailable,
            spec: "1080p · 30 fps",
        });
        let render = |c: &Context, p: &mut CodecPanelState| {
            v2::settings_dialog(c, |ui| {
                let view = CodecCapabilitiesView {
                    locale: PlayerInfoLocale::Chinese,
                    default_format: CodecFormat::H264,
                    selectable_formats: &CodecFormat::ALL,
                    target_spec: "1080p · 30 fps",
                    target_fps: Some(30),
                    probe: CodecProbeState::Running(CodecProbeProgress {
                        current: CodecCellId {
                            format: CodecFormat::Av1,
                            direction: CodecDirection::ShareEncode,
                        },
                        completed: 4,
                        total: 10,
                    }),
                    rows: running_rows,
                    session_busy: false,
                    developer_mode: true,
                };
                codecs::settings_detail_view(ui, &view, p)
            })
            .inner
        };
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        out.textures_delta.clear();
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        assert!(
            find_text_rect(&out.shapes, "AV1 共享编码 (4/10)").is_some(),
            "running progress label must be painted"
        );
        let cancel_btn = find_text_rect(&out.shapes, "取消").expect("Cancel button");
        out.textures_delta.clear();
        let (mut out, act) = click_at(&ctx, size, cancel_btn.center(), |c| render(c, &mut panel));
        out.textures_delta.clear();
        assert_eq!(act, Some(CodecAction::Cancel));
    }

    // 3. Completed + not busy -> clicking "重新检测" emits CodecAction::Retest
    {
        let ctx = setup_ctx(false, 1.0);
        let mut panel = CodecPanelState::default();
        let render = |c: &Context, p: &mut CodecPanelState| {
            v2::settings_dialog(c, |ui| {
                let view = CodecCapabilitiesView {
                    locale: PlayerInfoLocale::Chinese,
                    default_format: CodecFormat::H264,
                    selectable_formats: &CodecFormat::ALL,
                    target_spec: "1080p · 30 fps",
                    target_fps: Some(30),
                    probe: CodecProbeState::Completed,
                    rows,
                    session_busy: false,
                    developer_mode: true,
                };
                codecs::settings_detail_view(ui, &view, p)
            })
            .inner
        };
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        out.textures_delta.clear();
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        let retest_btn = find_text_rect(&out.shapes, "重新检测").expect("Retest button");
        out.textures_delta.clear();
        let (mut out, act) = click_at(&ctx, size, retest_btn.center(), |c| render(c, &mut panel));
        out.textures_delta.clear();
        assert_eq!(act, Some(CodecAction::Retest));
    }

    // 4. Active session (session_busy = true) -> warning painted, Start/Retest disabled so live session cannot be interrupted!
    {
        let ctx = setup_ctx(false, 1.0);
        let mut panel = CodecPanelState::default();
        let render = |c: &Context, p: &mut CodecPanelState| {
            v2::settings_dialog(c, |ui| {
                let view = CodecCapabilitiesView {
                    locale: PlayerInfoLocale::Chinese,
                    default_format: CodecFormat::H264,
                    selectable_formats: &CodecFormat::ALL,
                    target_spec: "1080p · 30 fps",
                    target_fps: Some(30),
                    probe: CodecProbeState::Completed,
                    rows,
                    session_busy: true,
                    developer_mode: true,
                };
                codecs::settings_detail_view(ui, &view, p)
            })
            .inner
        };
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        out.textures_delta.clear();
        let (mut out, _) = run_frame(&ctx, size, vec![], |c| render(c, &mut panel));
        let texts = all_painted_text(&out.shapes);
        assert!(
            texts
                .iter()
                .any(|(t, _, _)| t.contains("当前正在共享或观看")),
            "session_busy must show contention warning"
        );
        let retest_btn = find_text_rect(&out.shapes, "重新检测").expect("disabled Retest button");
        out.textures_delta.clear();
        let (mut out, act) = click_at(&ctx, size, retest_btn.center(), |c| render(c, &mut panel));
        out.textures_delta.clear();
        assert_eq!(
            act, None,
            "disabled probe action during active session must never emit Start/Retest"
        );
    }
}

#[test]
fn ordinary_mode_hides_backend_and_hardware_certification_and_no_decoder_selector() {
    let size = [1040.0, 700.0];
    let mut rows = probed_rows(PlayerInfoLocale::Chinese);

    // Ordinary mode: developer_mode = false
    for &fmt in &CodecFormat::ALL {
        for dir in [CodecDirection::ShareEncode, CodecDirection::WatchDecode] {
            let ctx = setup_ctx(false, 1.0);
            let mut panel = CodecPanelState {
                selected: CodecCellId {
                    format: fmt,
                    direction: dir,
                },
            };
            let (mut out, _) = run_frame(&ctx, size, vec![], |c| {
                v2::settings_dialog(c, |ui| {
                    let view = CodecCapabilitiesView {
                        locale: PlayerInfoLocale::Chinese,
                        default_format: CodecFormat::H264,
                        selectable_formats: &CodecFormat::ALL,
                        target_spec: "1080p · 30 fps",
                        target_fps: Some(30),
                        probe: CodecProbeState::Completed,
                        rows,
                        session_busy: false,
                        developer_mode: false,
                    };
                    codecs::settings_detail_view(ui, &view, &mut panel)
                })
            });
            out.textures_delta.clear();
            let (mut out, _) = run_frame(&ctx, size, vec![], |c| {
                v2::settings_dialog(c, |ui| {
                    let view = CodecCapabilitiesView {
                        locale: PlayerInfoLocale::Chinese,
                        default_format: CodecFormat::H264,
                        selectable_formats: &CodecFormat::ALL,
                        target_spec: "1080p · 30 fps",
                        target_fps: Some(30),
                        probe: CodecProbeState::Completed,
                        rows,
                        session_busy: false,
                        developer_mode: false,
                    };
                    codecs::settings_detail_view(ui, &view, &mut panel)
                })
            });
            let joined: String = all_painted_text(&out.shapes)
                .into_iter()
                .map(|(t, _, _)| t)
                .collect::<Vec<_>>()
                .join("\n");
            out.textures_delta.clear();

            assert!(joined.contains("默认共享格式"));
            for forbidden in [
                "本机能力",
                "检测本机",
                "VideoToolbox",
                "MediaFoundation",
                "libaom",
                "dav1d",
                "libvpx",
                "Apple M3 GPU",
                "已实测硬件加速",
                "软件解码（已核实）",
                "ENCODER_UNSUPPORTED",
                "开发者详情",
                "下次观看解码",
                "强制软解",
            ] {
                assert!(
                    !joined.contains(forbidden),
                    "ordinary mode ({fmt:?}/{dir:?}) leaked forbidden technical string: {forbidden}"
                );
            }
        }
    }

    rows[0].encode.paths = Some([
        codecs::CodecPathView {
            status: CodecCapabilityStatus::Passed,
            developer: rows[0].encode.developer.unwrap(),
        },
        codecs::CodecPathView {
            status: CodecCapabilityStatus::Untested,
            developer: CodecDeveloperDetails::default(),
        },
    ]);
    let dev_size = [1040.0, 1320.0];
    let ctx = setup_ctx(false, 1.0);
    let mut panel = CodecPanelState {
        selected: CodecCellId {
            format: CodecFormat::H264,
            direction: CodecDirection::ShareEncode,
        },
    };
    let (mut out, _) = run_frame(&ctx, dev_size, vec![], |c| {
        v2::settings_dialog(c, |ui| {
            let view = CodecCapabilitiesView {
                locale: PlayerInfoLocale::Chinese,
                default_format: CodecFormat::H264,
                selectable_formats: &CodecFormat::ALL,
                target_spec: "1080p · 30 fps",
                target_fps: Some(30),
                probe: CodecProbeState::Completed,
                rows,
                session_busy: false,
                developer_mode: true,
            };
            codecs::settings_detail_view(ui, &view, &mut panel)
        })
    });
    out.textures_delta.clear();
    let (mut out, _) = run_frame(&ctx, dev_size, vec![], |c| {
        v2::settings_dialog(c, |ui| {
            let view = CodecCapabilitiesView {
                locale: PlayerInfoLocale::Chinese,
                default_format: CodecFormat::H264,
                selectable_formats: &CodecFormat::ALL,
                target_spec: "1080p · 30 fps",
                target_fps: Some(30),
                probe: CodecProbeState::Completed,
                rows,
                session_busy: false,
                developer_mode: true,
            };
            codecs::settings_detail_view(ui, &view, &mut panel)
        })
    });
    let joined: String = all_painted_text(&out.shapes)
        .into_iter()
        .map(|(t, _, _)| t)
        .collect::<Vec<_>>()
        .join("\n");
    out.textures_delta.clear();

    for expected in [
        "开发者详情",
        "fixture-driver-1",
        "硬件 · 可用",
        "软件 · 未检测",
        "VideoToolbox",
        "已实测硬件加速",
        "Apple M3 GPU",
        "High · 8-bit",
        "60",
        "31.2 fps",
        "1.00 MB",
        "4.20 Mbps (4200 kbps)",
    ] {
        assert!(
            joined.contains(expected),
            "developer mode must show technical telemetry: {expected}\nactual:\n{joined}"
        );
    }
    assert!(!joined.contains("下次观看解码"));
}

#[test]
fn share_format_picker_session_override_and_recovery_actions() {
    let size = [680.0, 520.0];

    // Override badge + FallbackToH264 click
    let ctx = setup_ctx(false, 1.0);
    let render_picker = |ctx: &Context, events: Vec<Event>| {
        let mut emitted = None;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]))),
            events,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |root| {
            egui::CentralPanel::default().show(root, |ui| {
                emitted = codecs::share_format_picker(
                    ui,
                    &ShareFormatView {
                        locale: PlayerInfoLocale::Chinese,
                        default_format: CodecFormat::Av1,
                        session_format: CodecFormat::H265,
                        selectable_formats: &CodecFormat::ALL,
                        enabled: true,
                        can_retry: true,
                        recovery: Some(ShareFormatRecovery::FallbackToH264 {
                            reason: "无法启动 AV1 编码器，已保留当前草稿。",
                        }),
                    },
                );
            });
        });
        (output, emitted)
    };
    let (mut out, _) = render_picker(&ctx, vec![]);
    out.textures_delta.clear();
    let (mut out, _) = render_picker(&ctx, vec![]);
    let texts = all_painted_text(&out.shapes);
    assert!(texts.iter().any(|(t, _, _)| t == "仅本场"));
    assert!(
        texts
            .iter()
            .any(|(t, _, _)| t == "旧版观看端需使用 H.264。")
    );
    let btn = find_text_rect(&out.shapes, "本场改用 H.264").expect("fallback button");
    out.textures_delta.clear();

    let pos = btn.center();
    let (mut out, _) = render_picker(&ctx, vec![Event::PointerMoved(pos)]);
    out.textures_delta.clear();
    let (mut out, _) = render_picker(
        &ctx,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    out.textures_delta.clear();
    let (mut out, action) = render_picker(
        &ctx,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    out.textures_delta.clear();
    assert_eq!(action, Some(ShareFormatAction::UseH264ForSession));

    // Incompatible watch helper copy (single + multi, Nearby + Relay, ZH + EN)
    assert_eq!(
        codecs::incompatible_watch_copy(
            PlayerInfoLocale::Chinese,
            &[CodecFormat::Av1],
            WatchReturnOrigin::Nearby
        ),
        ("本机无法播放此 AV1 共享。".to_owned(), "返回附近设备")
    );
    assert_eq!(
        codecs::incompatible_watch_copy(
            PlayerInfoLocale::English,
            &[CodecFormat::Av1],
            WatchReturnOrigin::Relay
        ),
        (
            "This device can’t play this AV1 stream.".to_owned(),
            "Back to Relay"
        )
    );
    assert_eq!(
        codecs::incompatible_watch_copy(
            PlayerInfoLocale::Chinese,
            &[CodecFormat::Av1, CodecFormat::Vp9],
            WatchReturnOrigin::Relay
        ),
        ("本机无法播放此共享的视频格式。".to_owned(), "返回 Relay")
    );

    // Empty selectable_formats disables selector without falling back to ALL
    let empty_ctx = setup_ctx(false, 1.0);
    let render_empty = |c: &Context| {
        v2::settings_dialog(c, |ui| {
            let mut panel = CodecPanelState::default();
            let view = CodecCapabilitiesView {
                locale: PlayerInfoLocale::Chinese,
                default_format: CodecFormat::H264,
                selectable_formats: &[],
                target_spec: "1080p · 30 fps",
                target_fps: Some(30),
                probe: CodecProbeState::Completed,
                rows: probed_rows(PlayerInfoLocale::Chinese),
                session_busy: false,
                developer_mode: false,
            };
            codecs::settings_detail_view(ui, &view, &mut panel)
        })
    };
    let (mut out, _) = run_frame(&empty_ctx, size, vec![], render_empty);
    out.textures_delta.clear();
    let (mut out, _) = run_frame(&empty_ctx, size, vec![], render_empty);
    let empty_label_found = find_text_rect(&out.shapes, "无可用格式").is_some();
    out.textures_delta.clear();
    assert!(
        empty_label_found,
        "empty selectable_formats must render disabled no-available-format label instead of falling back to ALL"
    );

    // Canonical format normalization
    assert_eq!(codecs::canonical_format_label("avc3.42e01e"), "H.264");
    assert_eq!(codecs::canonical_format_label("hvc1.1.6.L93"), "H.265");
    assert_eq!(codecs::canonical_format_label("av01.0.04M.08"), "AV1");
    assert_eq!(codecs::canonical_format_label("vp08"), "VP8");
    assert_eq!(codecs::canonical_format_label("vp09.00.10.08"), "VP9");
}

#[test]
fn retry_only_acts_on_a_submittable_draft() {
    for can_retry in [false, true] {
        let ctx = setup_ctx(false, 1.0);
        let size = [680.0, 520.0];
        let render = |ctx: &Context| {
            let mut action = None;
            egui::Area::new(egui::Id::new("retry-form"))
                .fixed_pos(Pos2::ZERO)
                .show(ctx, |ui| {
                    ui.set_width(420.0);
                    action = codecs::share_format_picker(
                        ui,
                        &ShareFormatView {
                            locale: PlayerInfoLocale::English,
                            default_format: CodecFormat::H264,
                            session_format: CodecFormat::Av1,
                            selectable_formats: &CodecFormat::ALL,
                            enabled: true,
                            can_retry,
                            recovery: Some(ShareFormatRecovery::Busy {
                                reason: "Encoder busy.",
                            }),
                        },
                    );
                });
            action
        };
        let (out, _) = run_frame(&ctx, size, vec![], render);
        out.drop_without_applying_deltas();
        let (out, _) = run_frame(&ctx, size, vec![], render);
        let pos = find_text_rect(&out.shapes, "Retry").unwrap().center();
        out.drop_without_applying_deltas();
        let (out, action) = click_at(&ctx, size, pos, render);
        assert_eq!(action, can_retry.then_some(ShareFormatAction::RetryStart));
        out.drop_without_applying_deltas();
    }
}

#[test]
fn offscreen_real_egui_renders_and_layout_matrix() {
    let out_dir = std::env::var_os("MOQCAST_RENDER_CODECS_OUT").map(PathBuf::from);
    if let Some(dir) = &out_dir {
        std::fs::create_dir_all(dir).expect("create render output directory");
    }

    struct RenderCase<'a> {
        filename: &'a str,
        size: [f32; 2],
        dark: bool,
        zoom: f32,
        locale: PlayerInfoLocale,
        mode: CaseMode,
    }

    #[derive(Clone, Copy)]
    enum CaseMode {
        SettingsHome,
        DetailProbedCompact,
        DetailProbedDeveloper,
        DetailRunningAndBusy,
        SharePickerRecovery,
        Decisions27To32,
    }

    let cases = [
        RenderCase {
            filename: "01-settings-home-680x520-zh-light.png",
            size: [680.0, 520.0],
            dark: false,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::SettingsHome,
        },
        RenderCase {
            filename: "02-codecs-680x520-zh-light.png",
            size: [680.0, 520.0],
            dark: false,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::DetailProbedCompact,
        },
        RenderCase {
            filename: "03-codecs-680x520-zh-dark.png",
            size: [680.0, 520.0],
            dark: true,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::DetailProbedCompact,
        },
        RenderCase {
            filename: "04-codecs-680x520-en-light.png",
            size: [680.0, 520.0],
            dark: false,
            zoom: 1.0,
            locale: PlayerInfoLocale::English,
            mode: CaseMode::DetailProbedCompact,
        },
        RenderCase {
            filename: "05-codecs-680x520-en-dark-large-125.png",
            size: [680.0, 520.0],
            dark: true,
            zoom: 1.25,
            locale: PlayerInfoLocale::English,
            mode: CaseMode::DetailProbedCompact,
        },
        RenderCase {
            filename: "06-codecs-680x520-zh-light-large-125.png",
            size: [680.0, 520.0],
            dark: false,
            zoom: 1.25,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::DetailProbedCompact,
        },
        RenderCase {
            filename: "07-codecs-1040x700-zh-light-dev.png",
            size: [1040.0, 860.0],
            dark: false,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::DetailProbedDeveloper,
        },
        RenderCase {
            filename: "08-codecs-680x520-zh-dark-running-busy.png",
            size: [680.0, 520.0],
            dark: true,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::DetailRunningAndBusy,
        },
        RenderCase {
            filename: "09-share-picker-680x520-zh-light.png",
            size: [680.0, 520.0],
            dark: false,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::SharePickerRecovery,
        },
        RenderCase {
            filename: "10-items-27-32-zh-light.png",
            size: [680.0, 580.0],
            dark: false,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::Decisions27To32,
        },
        RenderCase {
            filename: "11-items-27-32-zh-dark.png",
            size: [680.0, 580.0],
            dark: true,
            zoom: 1.0,
            locale: PlayerInfoLocale::Chinese,
            mode: CaseMode::Decisions27To32,
        },
    ];

    for case in cases {
        let ctx = setup_ctx(case.dark, case.zoom);
        let logical_size = [case.size[0] / case.zoom, case.size[1] / case.zoom];
        let rows = probed_rows(case.locale);
        let mut panel = CodecPanelState {
            selected: CodecCellId {
                format: if matches!(case.mode, CaseMode::DetailProbedDeveloper) {
                    CodecFormat::H265
                } else {
                    CodecFormat::Av1
                },
                direction: CodecDirection::ShareEncode,
            },
        };
        let mut textures = TextureAtlas::default();

        // Warm up 2 frames so Modal auto-sizing & ScrollArea settle cleanly
        let mut final_output = None;
        for frame in 0..3 {
            let input = RawInput {
                time: Some(0.35 + frame as f64 * 0.05),
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(logical_size[0], logical_size[1]),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |root| {
                let p = Palette::for_ui(root);
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(p.canvas).inner_margin(16))
                    .show(root, |ui| {
                        if matches!(case.mode, CaseMode::Decisions27To32) {
                            let long_url = "moqt://studio-east.production.relay.singapore.example.org:4443";
                            let copy_id = egui::Id::new(("render-relay-copy", case.dark));
                            // Pre-seed active 2s copy feedback for the visual showcase frame
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(copy_id.with("copied-at"), (long_url.to_owned(), 0.2_f64));
                            });
                            v2::relay_connected_bar(
                                ui,
                                v2::RelayConnectedBar {
                                    id: copy_id,
                                    status_label: "已连接",
                                    server: long_url,
                                    copied_feedback: "✓ 已复制到粘贴板",
                                    copy_hint: "点击复制服务器地址",
                                    copy_a11y_label: "复制 Relay 服务器地址",
                                },
                                |ui| {
                                    let _ = (v2::Action {
                                        label: "断开",
                                        size: vec2(84.0, 40.0),
                                        enabled: true,
                                        tone: v2::ActionTone::Danger,
                                    })
                                    .show(ui);
                                },
                            );
                            ui.add_space(10.0);
                            p.card().inner_margin(16).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let mut prefix = "studio-desk".to_owned();
                                let _ = (v2::TextField {
                                    id: egui::Id::new(("render-prefix", case.dark)),
                                    label: "发布前缀",
                                    hint: "screen",
                                    enabled: true,
                                    error: None,
                                })
                                .show(ui, &mut prefix);
                                ui.add_space(4.0);
                                ui.separator();
                                ui.add_space(4.0);
                                v2::disclosure_with_badge(
                                    ui,
                                    egui::Id::new(("render-pin", case.dark)),
                                    "证书校验",
                                    Some("已设置"),
                                    false,
                                    |_| {},
                                );
                                ui.add_space(4.0);
                                ui.separator();
                                ui.add_space(4.0);
                                let _ = codecs::share_format_picker(
                                    ui,
                                    &ShareFormatView {
                                        locale: case.locale,
                                        default_format: CodecFormat::H264,
                                        session_format: CodecFormat::Av1,
                                        selectable_formats: &CodecFormat::ALL,
                                        enabled: true,
                                        can_retry: false,
                                        recovery: None,
                                    },
                                );
                            });
                            ui.add_space(10.0);
                            // Item 32: LIVE indicator strip on real surface (#222526 in dark)
                            p.card().inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let live = p.live();
                                    let (dot_r, _) =
                                        ui.allocate_exact_size(vec2(7.0, 7.0), egui::Sense::hover());
                                    ui.painter().circle_filled(dot_r.center(), 3.5, live);
                                    ui.label(
                                        egui::RichText::new("LIVE")
                                            .size(12.5)
                                            .variation(b"wght", 600.0)
                                            .color(live),
                                    );
                                    ui.label(
                                        egui::RichText::new(if case.dark {
                                            "深色 #F25548 on #222526 (4.53:1)"
                                        } else {
                                            "浅色 #D92D20 on #FFFFFF"
                                        })
                                        .size(12.5)
                                        .color(p.muted),
                                    );
                                });
                            });
                        } else if matches!(case.mode, CaseMode::SharePickerRecovery) {
                            p.card().show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    egui::RichText::new("编码与声音")
                                        .size(16.0)
                                        .variation(b"wght", 600.0),
                                );
                                ui.add_space(6.0);
                                let _ = codecs::share_format_picker(
                                    ui,
                                    &ShareFormatView {
                                        locale: case.locale,
                                        default_format: CodecFormat::Av1,
                                        session_format: CodecFormat::H265,
                                        selectable_formats: &CodecFormat::ALL,
                                        enabled: true,
                                        can_retry: true,
                                        recovery: Some(ShareFormatRecovery::FallbackToH264 {
                                            reason: "无法启动 AV1 编码器。当前选源、声音与前缀草稿已保留。",
                                        }),
                                    },
                                );
                            });
                        }
                    });

                match case.mode {
                    CaseMode::SettingsHome => {
                        v2::settings_dialog(root.ctx(), |ui| {
                            let _ = v2::dialog_header(ui, "设置", "关闭设置");
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    let mut theme = if case.dark {
                                        ThemePreference::Dark
                                    } else {
                                        ThemePreference::Light
                                    };
                                    let opts = [
                                        (ThemePreference::System, "跟随系统"),
                                        (ThemePreference::Dark, "深色"),
                                        (ThemePreference::Light, "浅色"),
                                    ];
                                    v2::settings_row(ui, "外观", |ui| {
                                        let _ = v2::segmented(ui, &mut theme, &opts);
                                    });
                                    let _ = codecs::settings_entry_row(
                                        ui,
                                        case.locale,
                                        CodecFormat::H264,
                                    );
                                    let mut dev = false;
                                    v2::settings_row(ui, "开发者模式", |ui| {
                                        let _ = v2::switch(ui, &mut dev, "开发者模式");
                                    });
                                });
                        });
                    }
                    CaseMode::DetailProbedCompact
                    | CaseMode::DetailProbedDeveloper
                    | CaseMode::DetailRunningAndBusy => {
                        let mut view_rows = rows;
                        let (probe, session_busy, dev_mode) = match case.mode {
                            CaseMode::DetailProbedCompact => {
                                (CodecProbeState::Completed, false, true)
                            }
                            CaseMode::DetailProbedDeveloper => {
                                (CodecProbeState::Completed, false, true)
                            }
                            CaseMode::DetailRunningAndBusy => {
                                view_rows[2].encode.status = CodecCapabilityStatus::Running;
                                view_rows[2].encode.last_valid = Some(CodecLastValid {
                                    status: CodecCapabilityStatus::Unavailable,
                                    spec: "1080p · 30 fps",
                                });
                                (
                                    CodecProbeState::Running(CodecProbeProgress {
                                        current: CodecCellId {
                                            format: CodecFormat::Av1,
                                            direction: CodecDirection::ShareEncode,
                                        },
                                        completed: 4,
                                        total: 10,
                                    }),
                                    true,
                                    true,
                                )
                            }
                            _ => unreachable!(),
                        };
                        v2::settings_dialog(root.ctx(), |ui| {
                            let view = CodecCapabilitiesView {
                                locale: case.locale,
                                default_format: CodecFormat::H264,
                                selectable_formats: &CodecFormat::ALL,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe,
                                rows: view_rows,
                                session_busy,
                                developer_mode: dev_mode,
                            };
                            let _ = codecs::settings_detail_view(ui, &view, &mut panel);
                        });
                    }
                    CaseMode::SharePickerRecovery | CaseMode::Decisions27To32 => {}
                }
            });
            textures.apply(&output.textures_delta);
            output.textures_delta.clear();
            final_output = Some(output);
        }

        let output = final_output.expect("final frame output");

        // Layout invariant checks across 680x520, light/dark, bilingual, and 1.25x large font
        if matches!(
            case.mode,
            CaseMode::DetailProbedCompact
                | CaseMode::DetailProbedDeveloper
                | CaseMode::DetailRunningAndBusy
        ) {
            let texts = all_painted_text(&output.shapes);
            for fmt in CodecFormat::ALL {
                let found = texts
                    .iter()
                    .find(|(t, _, _)| t == fmt.label())
                    .unwrap_or_else(|| {
                        panic!("{}: missing format row {}", case.filename, fmt.label())
                    });
                assert!(
                    !found.2,
                    "{}: format label {} must not be elided",
                    case.filename,
                    fmt.label()
                );
                assert!(
                    found.1.left() >= 0.0 && found.1.right() <= logical_size[0],
                    "{}: format label {} overflowed viewport: {:?}",
                    case.filename,
                    fmt.label(),
                    found.1
                );
            }
            for col in [
                CodecDirection::ShareEncode.label(case.locale),
                CodecDirection::WatchDecode.label(case.locale),
            ] {
                let found = texts
                    .iter()
                    .find(|(t, _, _)| t == col)
                    .unwrap_or_else(|| panic!("{}: missing column header {col}", case.filename));
                assert!(
                    !found.2,
                    "{}: column header {col} must not be elided",
                    case.filename
                );
            }
        }

        // Rasterize real egui tessellated meshes offscreen (only write PNGs when MOQCAST_RENDER_CODECS_OUT is set,
        // and always verify the first case in-memory during normal `cargo test`).
        if out_dir.is_some() || case.filename.starts_with("02-") {
            let ppp = 2.0 * case.zoom;
            let width = (case.size[0] * 2.0).round() as usize;
            let height = (case.size[1] * 2.0).round() as usize;
            let primitives = ctx.tessellate(output.shapes, ppp);
            let bg = Palette::new(case.dark).canvas;
            let rgba = rasterize_primitives(&primitives, &textures, width, height, ppp, bg);
            let distinct_pixels = rgba
                .chunks_exact(4)
                .filter(|px| px[0] != bg.r() || px[1] != bg.g() || px[2] != bg.b())
                .count();
            assert!(
                distinct_pixels > (width * height) / 10,
                "{}: rendered image looks empty ({distinct_pixels} non-bg pixels)",
                case.filename
            );
            if let Some(dir) = &out_dir {
                let png = encode_png_rgba(width as u32, height as u32, &rgba);
                std::fs::write(dir.join(case.filename), png).expect("write PNG");
            }
        }
    }
}

// ============================================================================
// Pure-Rust exact egui ClippedPrimitive software rasterizer + PNG encoder
// (zero extra crate dependencies; renders actual NotoSansSC glyphs & icons)
// ============================================================================

#[derive(Default)]
struct TextureAtlas {
    images: HashMap<egui::TextureId, (usize, usize, Vec<Color32>)>,
}

impl TextureAtlas {
    fn apply(&mut self, delta: &egui::TexturesDelta) {
        for (id, image_deltas) in &delta.set {
            for image_delta in image_deltas {
                let egui::ImageData::Color(color_img) = &image_delta.image;
                let [w, h] = color_img.size;
                if let Some([ox, oy]) = image_delta.pos {
                    if let Some((tw, th, pixels)) = self.images.get_mut(id) {
                        for y in 0..h {
                            let dy = oy + y;
                            if dy >= *th {
                                continue;
                            }
                            for x in 0..w {
                                let dx = ox + x;
                                if dx < *tw {
                                    pixels[dy * *tw + dx] = color_img.pixels[y * w + x];
                                }
                            }
                        }
                    }
                } else {
                    self.images.insert(*id, (w, h, color_img.pixels.clone()));
                }
            }
        }
        for id in &delta.free {
            self.images.remove(id);
        }
    }

    fn sample(&self, id: egui::TextureId, u: f32, v: f32) -> [f32; 4] {
        let Some((w, h, pixels)) = self.images.get(&id) else {
            return [1.0, 1.0, 1.0, 1.0];
        };
        if *w == 0 || *h == 0 {
            return [1.0, 1.0, 1.0, 1.0];
        }
        let fx = u.clamp(0.0, 1.0) * (*w as f32) - 0.5;
        let fy = v.clamp(0.0, 1.0) * (*h as f32) - 0.5;
        let x0 = (fx.floor() as isize).clamp(0, (*w - 1) as isize) as usize;
        let y0 = (fy.floor() as isize).clamp(0, (*h - 1) as isize) as usize;
        let x1 = (x0 + 1).min(*w - 1);
        let y1 = (y0 + 1).min(*h - 1);
        let tx = (fx - fx.floor()).clamp(0.0, 1.0);
        let ty = (fy - fy.floor()).clamp(0.0, 1.0);

        let c00 = pixels[y0 * *w + x0];
        let c10 = pixels[y0 * *w + x1];
        let c01 = pixels[y1 * *w + x0];
        let c11 = pixels[y1 * *w + x1];

        let mut out = [0.0f32; 4];
        for i in 0..4 {
            let v00 = c00[i] as f32 / 255.0;
            let v10 = c10[i] as f32 / 255.0;
            let v01 = c01[i] as f32 / 255.0;
            let v11 = c11[i] as f32 / 255.0;
            let top = v00 + (v10 - v00) * tx;
            let bot = v01 + (v11 - v01) * tx;
            out[i] = top + (bot - top) * ty;
        }
        out
    }
}

fn rasterize_primitives(
    primitives: &[egui::ClippedPrimitive],
    textures: &TextureAtlas,
    width: usize,
    height: usize,
    ppp: f32,
    clear: Color32,
) -> Vec<u8> {
    let mut fb = vec![
        [
            clear.r() as f32 / 255.0,
            clear.g() as f32 / 255.0,
            clear.b() as f32 / 255.0,
            1.0
        ];
        width * height
    ];

    for clipped in primitives {
        let egui::epaint::Primitive::Mesh(mesh) = &clipped.primitive else {
            continue;
        };
        let clip_min_x = (clipped.clip_rect.min.x * ppp).floor().max(0.0) as isize;
        let clip_min_y = (clipped.clip_rect.min.y * ppp).floor().max(0.0) as isize;
        let clip_max_x = (clipped.clip_rect.max.x * ppp).ceil().min(width as f32) as isize;
        let clip_max_y = (clipped.clip_rect.max.y * ppp).ceil().min(height as f32) as isize;
        if clip_min_x >= clip_max_x || clip_min_y >= clip_max_y {
            continue;
        }

        for tri in mesh.indices.chunks_exact(3) {
            let v0 = mesh.vertices[tri[0] as usize];
            let v1 = mesh.vertices[tri[1] as usize];
            let v2 = mesh.vertices[tri[2] as usize];

            let x0 = v0.pos.x * ppp;
            let y0 = v0.pos.y * ppp;
            let x1 = v1.pos.x * ppp;
            let y1 = v1.pos.y * ppp;
            let x2 = v2.pos.x * ppp;
            let y2 = v2.pos.y * ppp;

            let area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
            if area.abs() < 1e-6 {
                continue;
            }
            let inv_area = 1.0 / area;

            let min_x = x0.min(x1).min(x2).floor() as isize;
            let max_x = x0.max(x1).max(x2).ceil() as isize;
            let min_y = y0.min(y1).min(y2).floor() as isize;
            let max_y = y0.max(y1).max(y2).ceil() as isize;

            let sx0 = min_x.max(clip_min_x);
            let sx1 = max_x.min(clip_max_x);
            let sy0 = min_y.max(clip_min_y);
            let sy1 = max_y.min(clip_max_y);
            if sx0 >= sx1 || sy0 >= sy1 {
                continue;
            }

            let solid_uv = v0.uv == Pos2::ZERO && v1.uv == Pos2::ZERO && v2.uv == Pos2::ZERO;
            let c0 = [
                v0.color.r() as f32 / 255.0,
                v0.color.g() as f32 / 255.0,
                v0.color.b() as f32 / 255.0,
                v0.color.a() as f32 / 255.0,
            ];
            let c1 = [
                v1.color.r() as f32 / 255.0,
                v1.color.g() as f32 / 255.0,
                v1.color.b() as f32 / 255.0,
                v1.color.a() as f32 / 255.0,
            ];
            let c2 = [
                v2.color.r() as f32 / 255.0,
                v2.color.g() as f32 / 255.0,
                v2.color.b() as f32 / 255.0,
                v2.color.a() as f32 / 255.0,
            ];

            for py in sy0..sy1 {
                let fy = py as f32 + 0.5;
                let row_offset = py as usize * width;
                for px in sx0..sx1 {
                    let fx = px as f32 + 0.5;
                    let w0 = ((x1 - fx) * (y2 - fy) - (y1 - fy) * (x2 - fx)) * inv_area;
                    let w1 = ((x2 - fx) * (y0 - fy) - (y2 - fy) * (x0 - fx)) * inv_area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < -1e-5 || w1 < -1e-5 || w2 < -1e-5 {
                        continue;
                    }
                    let tex = if solid_uv {
                        [1.0, 1.0, 1.0, 1.0]
                    } else {
                        let u = w0 * v0.uv.x + w1 * v1.uv.x + w2 * v2.uv.x;
                        let v = w0 * v0.uv.y + w1 * v1.uv.y + w2 * v2.uv.y;
                        textures.sample(mesh.texture_id, u, v)
                    };
                    let vr = w0 * c0[0] + w1 * c1[0] + w2 * c2[0];
                    let vg = w0 * c0[1] + w1 * c1[1] + w2 * c2[1];
                    let vb = w0 * c0[2] + w1 * c1[2] + w2 * c2[2];
                    let va = w0 * c0[3] + w1 * c1[3] + w2 * c2[3];

                    let sr = vr * tex[0];
                    let sg = vg * tex[1];
                    let sb = vb * tex[2];
                    let sa = va * tex[3];
                    if sa <= 0.0 && sr <= 0.0 && sg <= 0.0 && sb <= 0.0 {
                        continue;
                    }

                    let dst = &mut fb[row_offset + px as usize];
                    let inv_sa = (1.0 - sa).clamp(0.0, 1.0);
                    dst[0] = (sr + dst[0] * inv_sa).clamp(0.0, 1.0);
                    dst[1] = (sg + dst[1] * inv_sa).clamp(0.0, 1.0);
                    dst[2] = (sb + dst[2] * inv_sa).clamp(0.0, 1.0);
                    dst[3] = (sa + dst[3] * inv_sa).clamp(0.0, 1.0);
                }
            }
        }
    }

    let mut out = Vec::with_capacity(width * height * 4);
    for px in fb {
        out.push((px[0] * 255.0).round() as u8);
        out.push((px[1] * 255.0).round() as u8);
        out.push((px[2] * 255.0).round() as u8);
        out.push((px[3] * 255.0).round() as u8);
    }
    out
}

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in rgba.chunks_exact(stride) {
        raw.push(0); // filter type 0 (None)
        raw.extend_from_slice(row);
    }

    // Standard zlib stream using uncompressed RFC 1951 stored deflate blocks.
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(65535);
        let is_final = offset + len == raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let l = len as u16;
        zlib.extend_from_slice(&l.to_le_bytes());
        zlib.extend_from_slice(&(!l).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut png = Vec::new();
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}
