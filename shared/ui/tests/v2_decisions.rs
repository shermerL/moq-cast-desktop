//! Focused regression tests for confirmed Desktop v0.9.0 UI/UX decisions (items 4–10, 12–14).

use std::borrow::Cow;

use egui::{
    Color32, Context, CursorIcon, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    Shape, StrokeKind, Theme, pos2, vec2,
};
use moqcast_ui::v2::codecs::{
    self, CodecCapabilitiesView, CodecCapabilityStatus, CodecCellId, CodecCellView,
    CodecDeveloperDetails, CodecDirection, CodecFormat, CodecPanelState, CodecProbeState,
    CodecRowView,
};
use moqcast_ui::v2::{
    self, Action, ActionTone, ContextCard, Metrics, NearbyDisplayIds, Palette, StatusTone,
    nearby_short_id,
};
use moqcast_ui::{NOTO_SANS_SC, PlayerInfoLocale, install_ui_font};

fn setup_ctx(dark: bool) -> Context {
    let ctx = Context::default();
    install_ui_font(&ctx, Cow::Borrowed(NOTO_SANS_SC));
    v2::install(&ctx);
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
    ctx.all_styles_mut(|style| {
        style.animation_time = 0.0;
    });
    ctx
}

fn collect_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::epaint::RectShape> {
    let mut out = Vec::new();
    fn visit(shape: &Shape, out: &mut Vec<egui::epaint::RectShape>) {
        match shape {
            Shape::Rect(r) => out.push(r.clone()),
            Shape::Vec(v) => {
                for s in v {
                    visit(s, out);
                }
            }
            _ => {}
        }
    }
    for clipped in shapes {
        visit(&clipped.shape, &mut out);
    }
    out
}

fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect, Color32, f32)> {
    let mut out = Vec::new();
    fn visit(shape: &Shape, clip: Rect, out: &mut Vec<(String, Rect, Color32, f32)>) {
        match shape {
            Shape::Text(text) => {
                let rect = text
                    .galley
                    .rect
                    .translate(text.pos.to_vec2())
                    .intersect(clip);
                let (color, size) = text
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|s| (s.format.color, s.format.font_id.size))
                    .unwrap_or((text.fallback_color, 0.0));
                out.push((text.galley.job.text.clone(), rect, color, size));
            }
            Shape::Vec(v) => {
                for s in v {
                    visit(s, clip, out);
                }
            }
            _ => {}
        }
    }
    for clipped in shapes {
        visit(&clipped.shape, clipped.clip_rect, &mut out);
    }
    out
}

#[test]
fn palette_light_colors_and_neutral_button_borders_match_approved_values() {
    let light = Palette::new(false);
    let dark = Palette::new(true);

    // Item 5: light theme "Available" green
    assert_eq!(light.success, Color32::from_rgb(0x1f, 0x7a, 0x4d));
    // Item 6: light theme supporting muted text
    assert_eq!(light.muted, Color32::from_rgb(0x52, 0x62, 0x6d));
    // Item 7: unified light theme accent across macOS, Windows, and Linux
    assert_eq!(light.accent, Color32::from_rgb(0x1d, 0x76, 0x70));
    // Item 8: neutral button resting border crisper than card border
    assert_eq!(light.neutral_border(), Color32::from_rgb(0xbf, 0xcb, 0xd2));
    assert_eq!(dark.neutral_border(), Color32::from_rgb(0x4a, 0x54, 0x57));
    assert_ne!(light.neutral_border(), light.border);
    assert_ne!(dark.neutral_border(), dark.border);
}

#[test]
fn relay_connect_button_uses_36pt_frame_40pt_hit_14pt_text_while_standard_actions_stay_40pt() {
    let ctx = setup_ctx(false);
    let size = vec2(600.0, 260.0);

    let run = |events: Vec<Event>| {
        let mut connect_resp = None;
        let mut standard_resp = None;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    connect_resp = Some(
                        Action {
                            label: "连接",
                            size: vec2(144.0, 40.0),
                            enabled: true,
                            tone: ActionTone::Primary,
                        }
                        .show_relay_connect(ui),
                    );
                    ui.add_space(16.0);
                    standard_resp = Some(
                        Action {
                            label: "开始共享…",
                            size: vec2(144.0, 40.0),
                            enabled: true,
                            tone: ActionTone::Primary,
                        }
                        .show(ui),
                    );
                });
            },
        );
        out.textures_delta.clear();
        (out, connect_resp.unwrap(), standard_resp.unwrap())
    };

    let (out, connect_resp, standard_resp) = run(vec![]);
    assert!((connect_resp.rect.height() - 40.0).abs() < 0.1);
    assert!((standard_resp.rect.height() - 40.0).abs() < 0.1);

    let rects = collect_rects(&out.shapes);
    let connect_visual = rects
        .iter()
        .find(|r| {
            r.fill != Color32::TRANSPARENT
                && (r.rect.left() - connect_resp.rect.left()).abs() < 0.5
                && (r.rect.width() - connect_resp.rect.width()).abs() < 0.5
        })
        .expect("connect button painted rect");
    assert!(
        (connect_visual.rect.height() - 36.0).abs() < 0.1,
        "expected 36pt outer frame, got {:?}",
        connect_visual.rect
    );
    assert!((connect_visual.rect.top() - (connect_resp.rect.top() + 2.0)).abs() < 0.1);
    assert!((connect_resp.rect.bottom() - (connect_visual.rect.bottom() + 2.0)).abs() < 0.1);

    let standard_visual = rects
        .iter()
        .find(|r| {
            r.fill != Color32::TRANSPARENT
                && (r.rect.left() - standard_resp.rect.left()).abs() < 0.5
                && (r.rect.top() - standard_resp.rect.top()).abs() < 0.5
                && (r.rect.width() - standard_resp.rect.width()).abs() < 0.5
        })
        .expect("standard button painted rect");
    assert!(
        (standard_visual.rect.height() - 40.0).abs() < 0.1,
        "standard button must remain 40pt, got {:?}",
        standard_visual.rect
    );

    let texts = collect_texts(&out.shapes);
    let connect_text = texts
        .iter()
        .find(|(text, ..)| text == "连接")
        .expect("connect label");
    assert!((connect_text.3 - 14.0).abs() < 0.1);

    // Top 2pt and bottom 2pt invisible hit margins must both activate the Relay Connect button.
    for point in [
        pos2(connect_resp.rect.center().x, connect_resp.rect.top() + 1.0),
        pos2(
            connect_resp.rect.center().x,
            connect_resp.rect.bottom() - 1.0,
        ),
    ] {
        run(vec![
            Event::PointerMoved(point),
            Event::PointerButton {
                pos: point,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        let (_, resp, _) = run(vec![Event::PointerButton {
            pos: point,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(
            resp.clicked(),
            "expected click inside 2pt margin at {point:?}"
        );
    }
}

#[test]
fn business_buttons_show_outer_2pt_focus_ring_on_tab_and_fill_feedback_on_press() {
    for dark in [false, true] {
        let p = Palette::new(dark);
        for (tone, expected_rest_border, expected_ring_color) in [
            (ActionTone::Primary, p.accent, p.accent),
            (ActionTone::Accent, p.accent, p.accent),
            (ActionTone::Neutral, p.neutral_border(), p.accent),
            (ActionTone::Danger, p.danger, p.danger),
        ] {
            let ctx = setup_ctx(dark);
            let size = vec2(480.0, 200.0);
            let run = |events: Vec<Event>| {
                let mut resp = None;
                let mut out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        events,
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            ui.add_space(16.0);
                            ui.horizontal(|ui| {
                                ui.add_space(16.0);
                                resp = Some(
                                    Action {
                                        label: "Action",
                                        size: vec2(120.0, 40.0),
                                        enabled: true,
                                        tone,
                                    }
                                    .show(ui),
                                );
                            });
                        });
                    },
                );
                out.textures_delta.clear();
                (out, resp.unwrap())
            };

            let (rest_out, rest_resp) = run(vec![]);
            let rest_rects = collect_rects(&rest_out.shapes);
            let rest_btn = rest_rects
                .iter()
                .find(|r| (r.rect.width() - rest_resp.rect.width()).abs() < 0.5)
                .expect("rest button shape");
            assert_eq!(rest_btn.stroke.color, expected_rest_border);
            assert!((rest_btn.stroke.width - 1.0).abs() < 0.1);
            assert!(
                !rest_rects
                    .iter()
                    .any(|r| r.fill == Color32::TRANSPARENT && r.stroke.width >= 2.0),
                "rest state must not paint a focus ring"
            );

            // Hover: zero size jump + pointing hand cursor
            let center = rest_resp.rect.center();
            let (hover_out, _) = run(vec![Event::PointerMoved(center)]);
            assert_eq!(
                hover_out.platform_output.cursor_icon,
                CursorIcon::PointingHand
            );
            let hover_btn = collect_rects(&hover_out.shapes)
                .into_iter()
                .find(|r| (r.rect.width() - rest_resp.rect.width()).abs() < 0.5)
                .expect("hover button shape");
            assert_eq!(hover_btn.rect, rest_btn.rect, "hover must not jump size");
            assert_ne!(hover_btn.fill, rest_btn.fill);

            // Press: deeper fill feedback
            let (press_out, _) = run(vec![
                Event::PointerMoved(center),
                Event::PointerButton {
                    pos: center,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]);
            let press_btn = collect_rects(&press_out.shapes)
                .into_iter()
                .find(|r| (r.rect.width() - rest_resp.rect.width()).abs() < 0.5)
                .expect("pressed button shape");
            assert_ne!(press_btn.fill, rest_btn.fill);
            assert_ne!(press_btn.fill, hover_btn.fill);

            // Release away, then Tab to focus
            run(vec![
                Event::PointerMoved(pos2(4.0, 4.0)),
                Event::PointerButton {
                    pos: pos2(4.0, 4.0),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]);
            run(vec![Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            let (focus_out, focus_resp) = run(vec![]);
            assert!(focus_resp.has_focus(), "Tab must focus the business button");
            let focus_rects = collect_rects(&focus_out.shapes);
            let focus_btn = focus_rects
                .iter()
                .find(|r| {
                    r.fill != Color32::TRANSPARENT
                        && (r.rect.width() - rest_resp.rect.width()).abs() < 0.5
                })
                .expect("focused button fill");
            assert_eq!(
                focus_btn.fill, rest_btn.fill,
                "keyboard focus must preserve rest fill instead of looking pressed"
            );
            let rings: Vec<_> = focus_rects
                .iter()
                .filter(|r| {
                    r.fill == Color32::TRANSPARENT
                        && (r.stroke.width - 2.0).abs() < 0.1
                        && r.stroke_kind == StrokeKind::Outside
                })
                .collect();
            assert_eq!(rings.len(), 1, "expected single-layer outer 2pt focus ring");
            assert_eq!(rings[0].stroke.color, expected_ring_color);
            assert_eq!(rings[0].rect, rest_btn.rect.expand(2.0));

            // Enter activates focused button
            let (_, enter_resp) = run(vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            assert!(enter_resp.clicked(), "Enter must activate focused button");
        }
    }
}

fn sample_codec_rows() -> [CodecRowView<'static>; 5] {
    let cell = |status| CodecCellView {
        status,
        spec: "1080p · 30 fps",
        reason: "Sample detail",
        paths: None,
        last_valid: None,
        developer: None,
    };
    [
        CodecRowView {
            format: CodecFormat::H264,
            encode: cell(CodecCapabilityStatus::Passed),
            decode: cell(CodecCapabilityStatus::Passed),
        },
        CodecRowView {
            format: CodecFormat::H265,
            encode: cell(CodecCapabilityStatus::BelowTarget),
            decode: cell(CodecCapabilityStatus::Passed),
        },
        CodecRowView {
            format: CodecFormat::Av1,
            encode: cell(CodecCapabilityStatus::Unavailable),
            decode: cell(CodecCapabilityStatus::Passed),
        },
        CodecRowView {
            format: CodecFormat::Vp8,
            encode: cell(CodecCapabilityStatus::Untested),
            decode: cell(CodecCapabilityStatus::Untested),
        },
        CodecRowView {
            format: CodecFormat::Vp9,
            encode: cell(CodecCapabilityStatus::Untested),
            decode: cell(CodecCapabilityStatus::Untested),
        },
    ]
}

#[test]
fn codec_table_uses_neutral_selection_light_green_available_and_full_36pt_hit_with_30pt_visual() {
    for dark in [false, true] {
        let ctx = setup_ctx(dark);
        let mut state = CodecPanelState::default();
        let size = vec2(680.0, 620.0);

        let run = |state: &mut CodecPanelState, events: Vec<Event>| {
            let mut action = None;
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        action = codecs::settings_detail_view(
                            ui,
                            &CodecCapabilitiesView {
                                locale: PlayerInfoLocale::Chinese,
                                default_format: CodecFormat::H264,
                                selectable_formats: &CodecFormat::ALL,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe: CodecProbeState::Completed,
                                rows: sample_codec_rows(),
                                session_busy: false,
                                developer_mode: true,
                            },
                            state,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            (out, action)
        };

        // Select AV1 ShareEncode (Unavailable) and inspect neutral slate fill/border
        state.selected = CodecCellId {
            format: CodecFormat::Av1,
            direction: CodecDirection::ShareEncode,
        };
        let (out, _) = run(&mut state, vec![]);
        let expected_bg = if dark {
            Color32::from_rgb(0x2b, 0x31, 0x33)
        } else {
            Color32::from_rgb(0xee, 0xf3, 0xf6)
        };
        let expected_bd = if dark {
            Color32::from_rgb(0x7f, 0x96, 0x9c)
        } else {
            Color32::from_rgb(0x4c, 0x62, 0x6e)
        };
        let sel_rect = collect_rects(&out.shapes)
            .into_iter()
            .find(|r| r.fill == expected_bg && r.stroke.color == expected_bd)
            .expect("selected cell must use neutral gray-blue fill and border");
        // Visual pill stays ~30pt tall inside >=36pt row (inset 3pt top & bottom).
        assert!(
            (29.0..=32.0).contains(&sel_rect.rect.height()),
            "selected visual height should be ~30pt, got {}",
            sel_rect.rect.height()
        );

        let texts = collect_texts(&out.shapes);
        if !dark {
            // Item 5: light theme "可用" uses #1F7A4D in normal cells
            let avail_normal = texts
                .iter()
                .find(|(t, ..)| t == "可用")
                .expect("normal Available cell");
            assert_eq!(avail_normal.2, Color32::from_rgb(0x1f, 0x7a, 0x4d));
        }

        // Select H.264 ShareEncode (Available) and verify light theme "可用" stays #1F7A4D inside neutral selected cell
        state.selected = CodecCellId {
            format: CodecFormat::H264,
            direction: CodecDirection::ShareEncode,
        };
        let (out_h264, _) = run(&mut state, vec![]);
        let h264_vis = collect_rects(&out_h264.shapes)
            .into_iter()
            .find(|r| r.fill == expected_bg && r.stroke.color == expected_bd)
            .expect("H.264 selected visual rect")
            .rect;
        if !dark {
            let texts_h264 = collect_texts(&out_h264.shapes);
            let avail_selected = texts_h264
                .iter()
                .find(|(t, rect, ..)| t == "可用" && h264_vis.contains(rect.center()))
                .expect("selected Available text");
            assert_eq!(avail_selected.2, Color32::from_rgb(0x1f, 0x7a, 0x4d));
        }

        // Item 14: verify full 36pt cell hit area with zero 6pt gap between H.264 (row 0) and H.265 (row 1).
        // Boundary between row 0 and row 1 is at h264_vis.bottom() + 3.0.
        let boundary_y = h264_vis.bottom() + 3.0;
        let col_x = h264_vis.center().x;

        // Click 1pt BELOW the boundary (inside row 1's top 3pt inset band, outside row 1's 30pt visual box!)
        let below = pos2(col_x, boundary_y + 1.0);
        run(
            &mut state,
            vec![
                Event::PointerMoved(below),
                Event::PointerButton {
                    pos: below,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let (_, action_below) = run(
            &mut state,
            vec![Event::PointerButton {
                pos: below,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(
            state.selected,
            CodecCellId {
                format: CodecFormat::H265,
                direction: CodecDirection::ShareEncode,
            },
            "1pt below boundary must hit H.265 row without dead zone"
        );
        assert!(
            action_below.is_none(),
            "clicking a cell must not change default format or trigger probe"
        );

        // Click 1pt ABOVE the boundary (inside row 0's bottom 3pt inset band, outside row 0's 30pt visual box!)
        let above = pos2(col_x, boundary_y - 1.0);
        run(
            &mut state,
            vec![
                Event::PointerMoved(above),
                Event::PointerButton {
                    pos: above,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let (_, action_above) = run(
            &mut state,
            vec![Event::PointerButton {
                pos: above,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(
            state.selected,
            CodecCellId {
                format: CodecFormat::H264,
                direction: CodecDirection::ShareEncode,
            },
            "1pt above boundary must hit H.264 row without dead zone"
        );
        assert!(
            action_above.is_none(),
            "clicking a cell must not change default format or trigger probe"
        );
    }
}

#[test]
fn nearby_short_id_derivation_collision_fallback_and_non_standard_compatibility() {
    assert_eq!(nearby_short_id("01234567897c2a91"), "7C2A91");
    assert_eq!(nearby_short_id("ABCDEF0123abcdef"), "ABCDEF");
    assert_eq!(nearby_short_id("remote-peer"), "remote-peer");
    assert_eq!(nearby_short_id("peer-01"), "peer-01");
    assert_eq!(nearby_short_id("01234567897c2a9"), "01234567897c2a9"); // 15 chars -> non-standard
    assert_eq!(nearby_short_id("01234567897c2a9z"), "01234567897c2a9z"); // non-hex -> non-standard

    // Distinct short codes stay 6-char uppercase
    let normal = NearbyDisplayIds::resolve(
        Some("11111111117c2a91"),
        ["2222222222a1b2c3", "3333333333deadbe"],
    );
    assert_eq!(normal.code("11111111117c2a91"), "7C2A91");
    assert_eq!(normal.code("2222222222a1b2c3"), "A1B2C3");
    assert_eq!(
        normal.fallback_peer_name("2222222222a1b2c3", true),
        "附近设备 · A1B2C3"
    );
    assert_eq!(
        normal.fallback_peer_name("2222222222a1b2c3", false),
        "Nearby device · A1B2C3"
    );

    // Peer-peer collision expands only the colliding peers, keeping local and others short
    let peer_collision = NearbyDisplayIds::resolve(
        Some("0000000000112233"),
        ["aaaa0000007c2a91", "bbbb0000007c2a91", "cccc000000445566"],
    );
    assert_eq!(peer_collision.code("0000000000112233"), "112233");
    assert_eq!(peer_collision.code("aaaa0000007c2a91"), "aaaa0000007c2a91");
    assert_eq!(peer_collision.code("bbbb0000007c2a91"), "bbbb0000007c2a91");
    assert_eq!(peer_collision.code("cccc000000445566"), "445566");

    // Local-peer collision expands both local and colliding peer
    let local_collision = NearbyDisplayIds::resolve(
        Some("aaaa0000007c2a91"),
        ["bbbb0000007c2a91", "cccc000000445566"],
    );
    assert_eq!(local_collision.code("aaaa0000007c2a91"), "aaaa0000007c2a91");
    assert_eq!(local_collision.code("bbbb0000007c2a91"), "bbbb0000007c2a91");
    assert_eq!(local_collision.code("cccc000000445566"), "445566");
}

#[test]
fn idle_local_context_card_omits_heading_and_shows_short_id_in_wide_and_narrow_viewports() {
    for width in [680.0, 1040.0] {
        let ctx = setup_ctx(false);
        let metrics = Metrics::for_width(width);
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 240.0))),
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    v2::context_card_with_hover(
                        ui,
                        ContextCard {
                            heading: "",
                            name: "这台设备",
                            identity: "7C2A91",
                            status: "空闲",
                            tone: StatusTone::Neutral,
                            action: "开始共享…",
                        },
                        "01234567897c2a91",
                        metrics,
                        true,
                    );
                });
            },
        );
        out.textures_delta.clear();
        let texts = collect_texts(&out.shapes);
        assert!(
            !texts
                .iter()
                .any(|(t, ..)| t == "本机" || t == "This computer")
        );
        assert!(
            texts
                .iter()
                .any(|(t, r, ..)| t == "这台设备" && r.is_positive())
        );
        assert!(
            texts
                .iter()
                .any(|(t, r, ..)| t == "空闲 · 7C2A91" && r.is_positive()),
            "expected short ID visible at width={width}, got {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|(t, r, ..)| t == "开始共享…" && r.is_positive())
        );
    }
}

#[test]
fn narrow_codec_detail_keeps_table_scroll_shows_jump_button_and_scrolls_to_detail_start() {
    let make_rows = |long_reason: &'static str, dev: bool| -> [CodecRowView<'static>; 5] {
        let details = dev.then_some(CodecDeveloperDetails {
            backend: Some("VideoToolbox"),
            execution: Some("Verified hardware"),
            adapter: Some("Apple GPU"),
            driver: None,
            profile: Some("Main · 8-bit"),
            spec: Some("1920x1080 @ 30 fps"),
            frames: Some(60),
            elapsed_ms: Some(1900),
            measured_fps: Some(31.5),
            payload_bytes: Some(1_048_576),
            bitrate_kbps: Some(4200),
            detail: Some("DETAIL_TELEMETRY_LINE"),
        });
        let cell = |status, reason| CodecCellView {
            status,
            spec: "1080p · 30 fps",
            reason,
            paths: None,
            last_valid: None,
            developer: details,
        };
        [
            CodecRowView {
                format: CodecFormat::H264,
                encode: cell(CodecCapabilityStatus::Passed, "H264 encode detail text."),
                decode: cell(CodecCapabilityStatus::Passed, "H264 decode detail text."),
            },
            CodecRowView {
                format: CodecFormat::H265,
                encode: cell(CodecCapabilityStatus::BelowTarget, long_reason),
                decode: cell(CodecCapabilityStatus::Passed, "H265 decode detail text."),
            },
            CodecRowView {
                format: CodecFormat::Av1,
                encode: cell(
                    CodecCapabilityStatus::Unavailable,
                    "AV1 encode unavailable.",
                ),
                decode: cell(CodecCapabilityStatus::Passed, "AV1 decode detail text."),
            },
            CodecRowView {
                format: CodecFormat::Vp8,
                encode: cell(CodecCapabilityStatus::Untested, "VP8 untested."),
                decode: cell(CodecCapabilityStatus::Untested, "VP8 decode untested."),
            },
            CodecRowView {
                format: CodecFormat::Vp9,
                encode: cell(CodecCapabilityStatus::Untested, "VP9 untested."),
                decode: cell(CodecCapabilityStatus::Untested, "VP9 decode untested."),
            },
        ]
    };

    // 1. Narrow 680x520 (Chinese & English): clicking a cell keeps table stationary; jump button appears,
    //    clicking it scrolls same ScrollArea to detail start and collapses the jump button.
    for (locale, jump_label, h265_title) in [
        (PlayerInfoLocale::Chinese, "查看说明 ↓", "H.265 · 共享编码"),
        (
            PlayerInfoLocale::English,
            "View details ↓",
            "H.265 · Share encode",
        ),
    ] {
        let ctx = setup_ctx(false);
        let size = vec2(680.0, 520.0);
        let mut state = CodecPanelState::default();
        let run = |state: &mut CodecPanelState, events: Vec<Event>| {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |root| {
                    v2::settings_dialog(root.ctx(), |ui| {
                        codecs::settings_detail_view(
                            ui,
                            &CodecCapabilitiesView {
                                locale,
                                default_format: CodecFormat::H264,
                                selectable_formats: &CodecFormat::ALL,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe: CodecProbeState::Completed,
                                rows: make_rows("H265 sustained below target.", false),
                                session_busy: false,
                                developer_mode: true,
                            },
                            state,
                        )
                    });
                },
            );
            out.textures_delta.clear();
            out
        };

        for _ in 0..3 {
            run(&mut state, vec![]);
        }
        let initial = run(&mut state, vec![]);
        let initial_texts = collect_texts(&initial.shapes);
        let h264_before = initial_texts
            .iter()
            .find(|(t, ..)| t == "H.264")
            .expect("H.264 row")
            .1;
        let h265_row = initial_texts
            .iter()
            .find(|(t, ..)| t == "H.265")
            .expect("H.265 row")
            .1;
        let enc_hdr = initial_texts
            .iter()
            .find(|(t, ..)| t == "共享编码" || t == "Share encode")
            .expect("encode header")
            .1;
        assert!(
            initial_texts
                .iter()
                .any(|(t, r, ..)| t == jump_label && r.is_positive()),
            "narrow window must show {jump_label}"
        );

        // Click H.265 ShareEncode cell -> table must NOT jump, detail updates to H.265
        let h265_cell = pos2(enc_hdr.center().x, h265_row.center().y);
        run(
            &mut state,
            vec![
                Event::PointerMoved(h265_cell),
                Event::PointerButton {
                    pos: h265_cell,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        run(
            &mut state,
            vec![Event::PointerButton {
                pos: h265_cell,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        let after_cell = run(&mut state, vec![]);
        let after_cell_texts = collect_texts(&after_cell.shapes);
        assert_eq!(
            state.selected,
            CodecCellId {
                format: CodecFormat::H265,
                direction: CodecDirection::ShareEncode,
            }
        );
        let h264_after_cell = after_cell_texts
            .iter()
            .find(|(t, ..)| t == "H.264")
            .expect("H.264 row after click")
            .1;
        assert!(
            (h264_after_cell.top() - h264_before.top()).abs() < 0.5,
            "clicking a cell must keep table scroll position stationary"
        );
        let jump_rect = after_cell_texts
            .iter()
            .find(|(t, r, ..)| t == jump_label && r.is_positive())
            .expect("jump button visible")
            .1;

        // Click "查看说明 ↓" / "View details ↓" -> scrolls same ScrollArea so detail card is visible & hides jump button
        let jump_pos = jump_rect.center();
        run(
            &mut state,
            vec![
                Event::PointerMoved(jump_pos),
                Event::PointerButton {
                    pos: jump_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        run(
            &mut state,
            vec![Event::PointerButton {
                pos: jump_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        for _ in 0..3 {
            run(&mut state, vec![]);
        }
        let scrolled = run(&mut state, vec![]);
        let scrolled_texts = collect_texts(&scrolled.shapes);
        assert!(
            scrolled_texts
                .iter()
                .any(|(t, r, ..)| t == h265_title && r.is_positive()),
            "detail heading {h265_title} must be visible after clicking {jump_label}"
        );
        assert!(
            scrolled_texts
                .iter()
                .any(|(t, r, ..)| t == "H265 sustained below target." && r.is_positive()),
            "detail reason must be visible after clicking {jump_label}"
        );
        assert!(
            !scrolled_texts.iter().any(|(t, ..)| t == jump_label),
            "{jump_label} must collapse once detail card is fully visible"
        );
    }

    // 2. Keyboard activation of "查看说明 ↓" in narrow window (Tab -> Enter)
    {
        let ctx = setup_ctx(false);
        let size = vec2(680.0, 520.0);
        let mut state = CodecPanelState::default();
        let run = |state: &mut CodecPanelState, events: Vec<Event>| {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |root| {
                    v2::settings_dialog(root.ctx(), |ui| {
                        codecs::settings_detail_view(
                            ui,
                            &CodecCapabilitiesView {
                                locale: PlayerInfoLocale::Chinese,
                                default_format: CodecFormat::H264,
                                selectable_formats: &CodecFormat::ALL,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe: CodecProbeState::Completed,
                                rows: make_rows("H265 detail.", false),
                                session_busy: false,
                                developer_mode: true,
                            },
                            state,
                        )
                    });
                },
            );
            out.textures_delta.clear();
            out
        };
        for _ in 0..3 {
            run(&mut state, vec![]);
        }
        // Tab through focusable controls until "查看说明 ↓" is focused (last button in dialog), then press Enter
        let mut focused_jump = false;
        for _ in 0..30 {
            run(
                &mut state,
                vec![Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            let out = run(&mut state, vec![]);
            let texts = collect_texts(&out.shapes);
            if let Some((_, jump_rect, ..)) = texts.iter().find(|(t, ..)| t == "查看说明 ↓") {
                let has_ring = collect_rects(&out.shapes).iter().any(|r| {
                    r.fill == Color32::TRANSPARENT
                        && (r.stroke.width - 2.0).abs() < 0.1
                        && r.stroke_kind == StrokeKind::Outside
                        && r.rect.contains(jump_rect.center())
                });
                if has_ring {
                    focused_jump = true;
                    break;
                }
            }
        }
        assert!(
            focused_jump,
            "Tab must reach 查看说明 ↓ with outer 2pt focus ring"
        );
        run(
            &mut state,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        for _ in 0..3 {
            run(&mut state, vec![]);
        }
        let after_enter = run(&mut state, vec![]);
        assert!(
            !collect_texts(&after_enter.shapes)
                .iter()
                .any(|(t, ..)| t == "查看说明 ↓"),
            "Enter on 查看说明 ↓ must scroll to detail and collapse the jump bar"
        );
    }

    // 3. Regular 1040x700 window (ordinary mode): detail is completely visible, jump bar stays hidden.
    {
        let ctx = setup_ctx(false);
        let size = vec2(1040.0, 760.0);
        let mut state = CodecPanelState::default();
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |root| {
                    v2::settings_dialog(root.ctx(), |ui| {
                        codecs::settings_detail_view(
                            ui,
                            &CodecCapabilitiesView {
                                locale: PlayerInfoLocale::Chinese,
                                default_format: CodecFormat::H264,
                                selectable_formats: &CodecFormat::ALL,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe: CodecProbeState::Completed,
                                rows: make_rows("Short detail.", false),
                                session_busy: false,
                                developer_mode: true,
                            },
                            &mut state,
                        )
                    });
                },
            );
            out.textures_delta.clear();
            let texts = collect_texts(&out.shapes);
            assert!(
                !texts.iter().any(|(t, ..)| t == "查看说明 ↓"),
                "regular window with fully visible detail must not show 查看说明 ↓"
            );
        }
    }

    // 4. Developer mode / long detail in narrow 680x520: clicking jump scrolls to START of detail card & collapses cleanly without oscillation.
    {
        let ctx = setup_ctx(true);
        let size = vec2(680.0, 520.0);
        let mut state = CodecPanelState {
            selected: CodecCellId {
                format: CodecFormat::H265,
                direction: CodecDirection::ShareEncode,
            },
        };
        let run = |state: &mut CodecPanelState, events: Vec<Event>| {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |root| {
                    v2::settings_dialog(root.ctx(), |ui| {
                        codecs::settings_detail_view(
                            ui,
                            &CodecCapabilitiesView {
                                locale: PlayerInfoLocale::Chinese,
                                default_format: CodecFormat::H264,
                                selectable_formats: &CodecFormat::ALL,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe: CodecProbeState::Completed,
                                rows: make_rows("Long developer mode detail explanation.", true),
                                session_busy: false,
                                developer_mode: true,
                            },
                            state,
                        )
                    });
                },
            );
            out.textures_delta.clear();
            out
        };
        for _ in 0..3 {
            run(&mut state, vec![]);
        }
        let before = run(&mut state, vec![]);
        let jump_pos = collect_texts(&before.shapes)
            .iter()
            .find(|(t, r, ..)| t == "查看说明 ↓" && r.is_positive())
            .expect("developer mode narrow window must show 查看说明 ↓")
            .1
            .center();
        run(
            &mut state,
            vec![
                Event::PointerMoved(jump_pos),
                Event::PointerButton {
                    pos: jump_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        run(
            &mut state,
            vec![Event::PointerButton {
                pos: jump_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        for _ in 0..4 {
            run(&mut state, vec![]);
        }
        // Check stability across 2 consecutive frames (zero oscillation!)
        for _ in 0..2 {
            let after = run(&mut state, vec![]);
            let texts = collect_texts(&after.shapes);
            assert!(
                texts
                    .iter()
                    .any(|(t, r, ..)| t == "H.265 · 共享编码" && r.is_positive()),
                "start of developer detail card must be visible after jump"
            );
            assert!(
                !texts.iter().any(|(t, ..)| t == "查看说明 ↓"),
                "jump bar must stay collapsed once positioned at start of long developer detail"
            );
        }
    }
}

#[test]
fn icon_button_keeps_fixed_40x40_outer_frame_on_hover_and_outer_2pt_focus_ring_on_tab() {
    for dark in [false, true] {
        let p = Palette::new(dark);
        let ctx = setup_ctx(dark);
        let size = vec2(260.0, 140.0);
        let run = |events: Vec<Event>| {
            let mut resp = None;
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            resp = Some(v2::icon_button(ui, v2::Icon::Close, "Close"));
                        });
                    });
                },
            );
            out.textures_delta.clear();
            (out, resp.unwrap())
        };

        let (rest_out, rest_resp) = run(vec![]);
        assert_eq!(rest_resp.rect.size(), vec2(40.0, 40.0));
        let rest_box = collect_rects(&rest_out.shapes)
            .into_iter()
            .find(|r| r.rect == rest_resp.rect)
            .expect("icon_button rest rect");
        assert_eq!(rest_box.stroke.color, p.neutral_border());
        assert_eq!(rest_box.stroke_kind, StrokeKind::Inside);

        // Hover keeps exact 40x40 outer frame with fill/stroke feedback inside fixed boundary
        let center = rest_resp.rect.center();
        let (hover_out, _) = run(vec![Event::PointerMoved(center)]);
        assert_eq!(
            hover_out.platform_output.cursor_icon,
            CursorIcon::PointingHand
        );
        let hover_box = collect_rects(&hover_out.shapes)
            .into_iter()
            .find(|r| r.rect == rest_resp.rect)
            .expect("icon_button hover rect must stay fixed 40x40");
        assert_eq!(hover_box.rect, rest_box.rect);
        assert_eq!(hover_box.stroke_kind, StrokeKind::Inside);
        assert_ne!(hover_box.fill, rest_box.fill);
        assert_eq!(hover_box.stroke.color, p.accent);

        // Press keeps exact 40x40 outer frame with deeper fill feedback
        let (press_out, _) = run(vec![
            Event::PointerMoved(center),
            Event::PointerButton {
                pos: center,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        let press_box = collect_rects(&press_out.shapes)
            .into_iter()
            .find(|r| r.rect == rest_resp.rect)
            .expect("icon_button pressed rect must stay fixed 40x40");
        assert_eq!(press_box.rect, rest_box.rect);
        assert_ne!(press_box.fill, hover_box.fill);

        // Release away, then Tab -> independent single-layer 2pt outer focus ring preserving rest fill
        run(vec![
            Event::PointerMoved(pos2(2.0, 2.0)),
            Event::PointerButton {
                pos: pos2(2.0, 2.0),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        run(vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        let (focus_out, focus_resp) = run(vec![]);
        assert!(focus_resp.has_focus());
        let focus_rects = collect_rects(&focus_out.shapes);
        let focus_box = focus_rects
            .iter()
            .find(|r| r.rect == rest_resp.rect && r.fill != Color32::TRANSPARENT)
            .expect("icon_button focused fill");
        assert_eq!(focus_box.fill, rest_box.fill);
        let rings: Vec<_> = focus_rects
            .iter()
            .filter(|r| {
                r.fill == Color32::TRANSPARENT
                    && (r.stroke.width - 2.0).abs() < 0.1
                    && r.stroke_kind == StrokeKind::Outside
            })
            .collect();
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0].rect, rest_resp.rect.expand(2.0));
        assert_eq!(rings[0].stroke.color, p.accent);
    }
}

#[test]
fn selected_codec_cell_steps_neutral_fill_across_rest_hover_press_release_and_leave() {
    for dark in [false, true] {
        let ctx = setup_ctx(dark);
        let p = Palette::new(dark);
        let size = vec2(680.0, 620.0);
        let target_cell = CodecCellId {
            format: CodecFormat::Av1,
            direction: CodecDirection::ShareEncode,
        };
        let mut state = CodecPanelState {
            selected: target_cell,
        };

        let (sel_rest, sel_hover, sel_press, sel_border) = if dark {
            (
                Color32::from_rgb(0x2b, 0x31, 0x33),
                Color32::from_rgb(0x33, 0x3b, 0x3e),
                Color32::from_rgb(0x3c, 0x46, 0x4a),
                Color32::from_rgb(0x7f, 0x96, 0x9c),
            )
        } else {
            (
                Color32::from_rgb(0xee, 0xf3, 0xf6),
                Color32::from_rgb(0xe3, 0xec, 0xf1),
                Color32::from_rgb(0xd7, 0xe3, 0xea),
                Color32::from_rgb(0x4c, 0x62, 0x6e),
            )
        };

        let run = |state: &mut CodecPanelState, events: Vec<Event>| {
            let mut action = None;
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        action = codecs::settings_detail_view(
                            ui,
                            &CodecCapabilitiesView {
                                locale: PlayerInfoLocale::Chinese,
                                default_format: CodecFormat::H264,
                                selectable_formats: &CodecFormat::ALL,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe: CodecProbeState::Completed,
                                rows: sample_codec_rows(),
                                session_busy: false,
                                developer_mode: true,
                            },
                            state,
                        );
                    });
                },
            );
            out.textures_delta.clear();
            (out, action)
        };

        // 1. Rest selected
        let (rest_out, _) = run(&mut state, vec![]);
        let rest_rect = collect_rects(&rest_out.shapes)
            .into_iter()
            .find(|r| r.fill == sel_rest && r.stroke.color == sel_border)
            .expect("rest selected cell fill")
            .rect;
        let center = rest_rect.center();

        // 2. Hover selected -> slightly deeper gray-blue, status color preserved
        let (hover_out, _) = run(&mut state, vec![Event::PointerMoved(center)]);
        assert!(
            collect_rects(&hover_out.shapes)
                .iter()
                .any(|r| r.rect == rest_rect && r.fill == sel_hover),
            "hovering selected cell must use hover gray-blue (dark={dark})"
        );
        let hover_text = collect_texts(&hover_out.shapes)
            .into_iter()
            .find(|(t, rect, ..)| t == "不可用" && rest_rect.contains(rect.center()))
            .expect("selected cell status text");
        assert_eq!(hover_text.2, p.danger);

        // 3. Press selected -> deepest gray-blue, status color preserved
        let (press_out, _) = run(
            &mut state,
            vec![
                Event::PointerMoved(center),
                Event::PointerButton {
                    pos: center,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert!(
            collect_rects(&press_out.shapes)
                .iter()
                .any(|r| r.rect == rest_rect && r.fill == sel_press),
            "pressing selected cell must use pressed gray-blue (dark={dark})"
        );
        let press_text = collect_texts(&press_out.shapes)
            .into_iter()
            .find(|(t, rect, ..)| t == "不可用" && rest_rect.contains(rect.center()))
            .expect("pressed selected cell status text");
        assert_eq!(press_text.2, p.danger);

        // 4. Release inside selected cell -> returns to hover fill, keeps same cell & detail
        let (release_out, release_action) = run(
            &mut state,
            vec![Event::PointerButton {
                pos: center,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(release_action.is_none());
        assert_eq!(state.selected, target_cell);
        assert!(
            collect_rects(&release_out.shapes)
                .iter()
                .any(|r| r.rect == rest_rect && r.fill == sel_hover),
            "releasing inside selected cell must return to hover fill (dark={dark})"
        );
        assert!(
            collect_texts(&release_out.shapes)
                .iter()
                .any(|(t, ..)| t == "AV1 · 共享编码"),
            "re-clicking selected cell must keep showing the same detail"
        );

        // 5. Move pointer outside -> returns to rest selected fill
        let (leave_out, _) = run(&mut state, vec![Event::PointerMoved(pos2(2.0, 2.0))]);
        assert!(
            collect_rects(&leave_out.shapes)
                .iter()
                .any(|r| r.rect == rest_rect && r.fill == sel_rest),
            "leaving selected cell must return to rest selected fill (dark={dark})"
        );
    }
}

#[test]
fn item_26_codec_matrix_composite_tab_group_and_arrow_navigation() {
    let ctx = setup_ctx(false);
    let p = Palette::new(false);
    let size = vec2(680.0, 520.0);
    let mut state = CodecPanelState::default();

    let make_rows = || -> [CodecRowView<'static>; 5] {
        let cell = |status, reason| CodecCellView {
            status,
            spec: "1080p · 30 fps",
            reason,
            paths: None,
            last_valid: None,
            developer: None,
        };
        [
            CodecRowView {
                format: CodecFormat::H264,
                encode: cell(CodecCapabilityStatus::Passed, "H264 encode ready"),
                decode: cell(CodecCapabilityStatus::Passed, "H264 decode ready"),
            },
            CodecRowView {
                format: CodecFormat::H265,
                encode: cell(CodecCapabilityStatus::BelowTarget, "H265 encode slow"),
                decode: cell(CodecCapabilityStatus::Passed, "H265 decode ready"),
            },
            CodecRowView {
                format: CodecFormat::Av1,
                encode: cell(CodecCapabilityStatus::Unavailable, "AV1 encode unavailable"),
                decode: cell(CodecCapabilityStatus::Passed, "AV1 decode ready"),
            },
            CodecRowView {
                format: CodecFormat::Vp9,
                encode: cell(CodecCapabilityStatus::Passed, "VP9 encode ready"),
                decode: cell(CodecCapabilityStatus::Passed, "VP9 decode ready"),
            },
            CodecRowView {
                format: CodecFormat::Vp8,
                encode: cell(CodecCapabilityStatus::Passed, "VP8 encode ready"),
                decode: cell(CodecCapabilityStatus::Passed, "VP8 decode ready"),
            },
        ]
    };

    let run = |state: &mut CodecPanelState, events: Vec<Event>| {
        let mut action = None;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |root| {
                v2::settings_dialog(root.ctx(), |ui| {
                    action = codecs::settings_detail_view(
                        ui,
                        &CodecCapabilitiesView {
                            locale: PlayerInfoLocale::Chinese,
                            default_format: CodecFormat::H264,
                            selectable_formats: &CodecFormat::ALL,
                            target_spec: "1080p · 30 fps",
                            target_fps: Some(30),
                            probe: CodecProbeState::Completed,
                            rows: make_rows(),
                            session_busy: false,
                            developer_mode: true,
                        },
                        state,
                    );
                });
            },
        );
        out.textures_delta.clear();
        (out, action)
    };

    let press_key = |state: &mut CodecPanelState, key: Key, modifiers: Modifiers| {
        let (out, action) = run(
            state,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
        );
        assert!(
            action.is_none(),
            "keyboard navigation inside codec table must not trigger default-format or probe action"
        );
        let (settled, settled_action) = run(state, vec![]);
        assert!(settled_action.is_none());
        let _ = out;
        settled
    };

    for _ in 0..3 {
        run(&mut state, vec![]);
    }
    let (base, _) = run(&mut state, vec![]);
    let base_texts = collect_texts(&base.shapes);
    let enc_hdr = base_texts
        .iter()
        .find(|(t, ..)| t == "共享编码")
        .expect("encode header")
        .1;
    let enc_x = enc_hdr.center().x;
    let dec_x = base_texts
        .iter()
        .find(|(t, ..)| t == "观看解码")
        .expect("decode header")
        .1
        .center()
        .x;
    let row_y = |fmt: &str| {
        base_texts
            .iter()
            .find(|(t, r, ..)| t == fmt && r.top() >= enc_hdr.bottom() - 1.0)
            .expect("format row")
            .1
            .center()
            .y
    };
    let h264_y_before = row_y("H.264");

    let has_cell_focus_ring = |out: &egui::FullOutput, x: f32, y: f32| {
        collect_rects(&out.shapes).iter().any(|r| {
            r.stroke.width == 2.0
                && r.stroke.color == p.accent
                && r.rect.contains(pos2(x, y))
                && r.rect.height() >= 24.0
                && r.rect.height() <= 38.0
        })
    };
    let any_cell_focus_ring = |out: &egui::FullOutput| {
        ["H.264", "H.265", "AV1", "VP9", "VP8"].iter().any(|fmt| {
            let y = row_y(fmt);
            has_cell_focus_ring(out, enc_x, y) || has_cell_focus_ring(out, dec_x, y)
        })
    };

    // 1. Tab into the codec matrix as a single Tab stop group
    let mut entered = None;
    for _ in 0..12 {
        let out = press_key(&mut state, Key::Tab, Modifiers::NONE);
        if has_cell_focus_ring(&out, enc_x, row_y("H.264")) {
            entered = Some(out);
            break;
        }
    }
    assert!(
        entered.is_some(),
        "Tab must enter codec matrix and focus selected cell (H.264 ShareEncode)"
    );

    // 2. Single Tab leaves the entire matrix (does NOT step through 10 cells!)
    let after_leave_tab = press_key(&mut state, Key::Tab, Modifiers::NONE);
    assert!(
        !any_cell_focus_ring(&after_leave_tab),
        "single Tab must exit the codec matrix group"
    );
    // Focus should land on the narrow jump button right after the matrix
    let jump_rect = collect_texts(&after_leave_tab.shapes)
        .into_iter()
        .find(|(t, ..)| t == "查看说明 ↓")
        .expect("jump button visible")
        .1;
    assert!(
        collect_rects(&after_leave_tab.shapes).iter().any(|r| {
            r.stroke.width == 2.0
                && r.stroke.color == p.accent
                && r.rect.contains(jump_rect.center())
        }),
        "Tab out of codec matrix should move focus to View details jump button"
    );

    // 3. Single Shift+Tab re-enters the codec matrix in reverse
    let reentered = press_key(&mut state, Key::Tab, Modifiers::SHIFT);
    assert!(
        has_cell_focus_ring(&reentered, enc_x, row_y("H.264")),
        "Shift+Tab must re-enter the codec matrix"
    );

    // 4. ArrowRight moves visible focus to H.264 WatchDecode without changing selection yet
    let after_right = press_key(&mut state, Key::ArrowRight, Modifiers::NONE);
    assert!(has_cell_focus_ring(&after_right, dec_x, row_y("H.264")));
    assert_eq!(
        state.selected,
        CodecCellId {
            format: CodecFormat::H264,
            direction: CodecDirection::ShareEncode,
        }
    );

    // 5. ArrowDown twice moves visible focus through H.265 to AV1 WatchDecode
    let after_down1 = press_key(&mut state, Key::ArrowDown, Modifiers::NONE);
    assert!(has_cell_focus_ring(&after_down1, dec_x, row_y("H.265")));
    let after_down2 = press_key(&mut state, Key::ArrowDown, Modifiers::NONE);
    assert!(has_cell_focus_ring(&after_down2, dec_x, row_y("AV1")));

    // 6. Enter selects focused cell (AV1 WatchDecode), updates detail without jumping scroll
    let after_enter = press_key(&mut state, Key::Enter, Modifiers::NONE);
    assert_eq!(
        state.selected,
        CodecCellId {
            format: CodecFormat::Av1,
            direction: CodecDirection::WatchDecode,
        }
    );
    let h264_y_after = collect_texts(&after_enter.shapes)
        .into_iter()
        .find(|(t, r, ..)| t == "H.264" && r.top() >= enc_hdr.bottom() - 1.0)
        .expect("H.264 row")
        .1
        .center()
        .y;
    assert!(
        (h264_y_after - h264_y_before).abs() < 0.5,
        "keyboard navigation & selection must preserve Item 15 stationary scroll"
    );

    // 7. ArrowLeft + ArrowUp moves focus to H.265 ShareEncode; Space selects it
    let after_left = press_key(&mut state, Key::ArrowLeft, Modifiers::NONE);
    assert!(has_cell_focus_ring(&after_left, enc_x, row_y("AV1")));
    let after_up = press_key(&mut state, Key::ArrowUp, Modifiers::NONE);
    assert!(has_cell_focus_ring(&after_up, enc_x, row_y("H.265")));
    let after_space = press_key(&mut state, Key::Space, Modifiers::NONE);
    assert_eq!(
        state.selected,
        CodecCellId {
            format: CodecFormat::H265,
            direction: CodecDirection::ShareEncode,
        }
    );
    assert!(has_cell_focus_ring(&after_space, enc_x, row_y("H.265")));

    // 8. Shift+Tab exits the matrix backwards
    let after_shift_tab = press_key(&mut state, Key::Tab, Modifiers::SHIFT);
    assert!(
        !any_cell_focus_ring(&after_shift_tab),
        "Shift+Tab must exit the codec matrix backwards"
    );
}

#[test]
fn item_27_28_relay_connected_bar_middle_elide_copy_keyboard_and_2s_feedback() {
    // 1. Sanitizer strips credentials, path, query, and fragment while keeping scheme://host[:port]
    assert_eq!(
        v2::relay_server_summary(
            "moqt://user:secret@studio-east.production.relay.singapore.example.org:4443/private/room?token=xyz#frag"
        ),
        "moqt://studio-east.production.relay.singapore.example.org:4443"
    );
    assert_eq!(
        v2::relay_server_summary("https://[::1]:4443/scope?k=v"),
        "https://[::1]:4443"
    );

    let raw_url = "moqt://user:secret@studio-east.production.relay.singapore.example.org:4443/private/room?token=xyz#frag";
    let clean = "moqt://studio-east.production.relay.singapore.example.org:4443";

    for (chinese, feedback_text, status_text, disc_text) in [
        (true, "✓ 已复制到粘贴板", "已连接", "断开"),
        (false, "✓ Copied to clipboard", "Connected", "Disconnect"),
    ] {
        let ctx = setup_ctx(false);
        let p = Palette::new(false);
        let size = vec2(520.0, 140.0);
        let run_at = |time: f64, events: Vec<Event>| {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        v2::relay_connected_bar(
                            ui,
                            v2::RelayConnectedBar {
                                id: egui::Id::new("test-relay-copy"),
                                status_label: status_text,
                                server: raw_url,
                                copied_feedback: feedback_text,
                                copy_hint: if chinese {
                                    "点击复制服务器地址"
                                } else {
                                    "Click to copy server address"
                                },
                                copy_a11y_label: if chinese {
                                    "复制 Relay 服务器地址"
                                } else {
                                    "Copy Relay server address"
                                },
                            },
                            |ui| {
                                let _ = (Action {
                                    label: disc_text,
                                    size: vec2(84.0, 40.0),
                                    enabled: true,
                                    tone: ActionTone::Danger,
                                })
                                .show(ui);
                            },
                        );
                    });
                },
            );
            out.textures_delta.clear();
            out
        };

        let base = run_at(1.0, vec![]);
        let texts = collect_texts(&base.shapes);
        let (displayed_addr, addr_rect, ..) = texts
            .iter()
            .find(|(t, ..)| t.starts_with("moqt://"))
            .expect("elided relay address text")
            .clone();
        assert!(
            displayed_addr.contains('…'),
            "long address must middle-elide at narrow width, got {displayed_addr:?}"
        );
        assert!(
            displayed_addr.ends_with(":4443"),
            "middle-elided address must preserve trailing port, got {displayed_addr:?}"
        );
        assert!(!displayed_addr.contains("secret") && !displayed_addr.contains("token"));

        let disc_rect = texts
            .iter()
            .find(|(t, ..)| t == disc_text)
            .expect("disconnect label")
            .1;
        assert!(
            addr_rect.right() < disc_rect.left() - 16.0,
            "address + copy icon must leave room for Disconnect button"
        );
        assert!(
            !texts.iter().any(|(t, ..)| t == feedback_text),
            "copy feedback must be hidden before copy"
        );

        // Hover shows full clean summary without credentials/path/query
        let pos = addr_rect.center();
        run_at(1.2, vec![Event::PointerMoved(pos)]);
        run_at(2.2, vec![]);
        let hovered = run_at(2.25, vec![]);
        let hover_texts = collect_texts(&hovered.shapes);
        assert!(
            hover_texts.iter().any(|(t, ..)| t.contains(clean)),
            "hovering must show full clean server summary"
        );
        assert!(
            !hover_texts
                .iter()
                .any(|(t, ..)| t.contains("secret") || t.contains("token")),
            "hover tooltip must never expose credentials or query"
        );

        // Single click copies clean summary, shows 2s feedback beside status without moving address/Disconnect
        run_at(
            2.4,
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
        let clicked = run_at(
            2.45,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(
            clicked.platform_output.commands.iter().any(|cmd| matches!(
                cmd,
                egui::OutputCommand::CopyText(text) if text == clean
            )),
            "clicking address must copy full untruncated server summary"
        );
        let clicked_texts = collect_texts(&clicked.shapes);
        let fb_rect = clicked_texts
            .iter()
            .find(|(t, ..)| t == feedback_text)
            .expect("copy feedback must appear immediately")
            .1;
        let status_rect = clicked_texts
            .iter()
            .find(|(t, ..)| t == status_text)
            .expect("status text")
            .1;
        assert!(
            fb_rect.left() > status_rect.right(),
            "feedback must appear to the right of status text"
        );
        let addr_after = clicked_texts
            .iter()
            .find(|(t, ..)| t == &displayed_addr)
            .expect("address after copy")
            .1;
        let disc_after = clicked_texts
            .iter()
            .find(|(t, ..)| t == disc_text)
            .expect("disconnect after copy")
            .1;
        assert!((addr_after.left() - addr_rect.left()).abs() < 0.5);
        assert!((addr_after.top() - addr_rect.top()).abs() < 0.5);
        assert!((disc_after.left() - disc_rect.left()).abs() < 0.5);
        assert!((disc_after.top() - disc_rect.top()).abs() < 0.5);

        // Still visible at +1.5s
        let still_visible = run_at(3.95, vec![Event::PointerMoved(pos2(2.0, 2.0))]);
        assert!(
            collect_texts(&still_visible.shapes)
                .iter()
                .any(|(t, ..)| t == feedback_text)
        );

        // Keyboard focus via Tab -> outer 2pt ring, Enter & Space re-copy and reset the 2s timer
        let mut focused = false;
        for step in 0..4 {
            let t = 4.0 + step as f64 * 0.05;
            run_at(
                t,
                vec![Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            let settled = run_at(t + 0.01, vec![]);
            if collect_rects(&settled.shapes).iter().any(|r| {
                r.stroke.width == 2.0
                    && r.stroke.color == p.accent
                    && r.stroke_kind == StrokeKind::Outside
                    && r.rect.contains(addr_rect.center())
            }) {
                focused = true;
                break;
            }
        }
        assert!(
            focused,
            "Tab must focus unified address+copy target with 2pt outer ring"
        );

        // Press Enter at t=4.3 -> restarts 2s timer (now expires at 6.3)
        let enter_out = run_at(
            4.3,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(
            enter_out
                .platform_output
                .commands
                .iter()
                .any(|cmd| matches!(
                    cmd,
                    egui::OutputCommand::CopyText(text) if text == clean
                )),
            "Enter must copy full server summary"
        );
        // At t=5.8 (past original 4.45 expiry, within reset 6.3) -> still visible!
        let reset_visible = run_at(5.8, vec![]);
        assert!(
            collect_texts(&reset_visible.shapes)
                .iter()
                .any(|(t, ..)| t == feedback_text),
            "repeat copy via Enter must restart the 2s timer"
        );

        // Press Space at t=5.9 -> copies again and resets timer to 7.9
        let space_out = run_at(
            5.9,
            vec![Event::Key {
                key: Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(
            space_out
                .platform_output
                .commands
                .iter()
                .any(|cmd| matches!(
                    cmd,
                    egui::OutputCommand::CopyText(text) if text == clean
                )),
            "Space must copy full server summary"
        );
        // At t=8.0 (> 5.9 + 2.0) -> feedback disappears
        let expired = run_at(8.0, vec![]);
        assert!(
            !collect_texts(&expired.shapes)
                .iter()
                .any(|(t, ..)| t == feedback_text),
            "copy feedback must disappear after 2 seconds"
        );
    }
}

#[test]
fn item_29_textfield_outer_right_edge_aligns_with_separator_and_keeps_padding() {
    let ctx = setup_ctx(false);
    let p = Palette::new(false);
    let mut prefix = "screen".to_owned();
    let mut field_rect = Rect::NOTHING;
    let mut sep_rect = Rect::NOTHING;
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(680.0, 260.0))),
            ..Default::default()
        },
        |root| {
            egui::CentralPanel::default().show(root, |ui| {
                p.card().inner_margin(16).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    field_rect = (v2::TextField {
                        id: egui::Id::new("item-29-prefix"),
                        label: "发布前缀",
                        hint: "screen",
                        enabled: true,
                        error: None,
                    })
                    .show(ui, &mut prefix)
                    .rect;
                    sep_rect = ui.separator().rect;
                });
            });
        },
    );
    out.textures_delta.clear();
    assert!(
        (field_rect.right() - sep_rect.right()).abs() <= 1.0,
        "TextField right edge ({}) must align with separator right edge ({})",
        field_rect.right(),
        sep_rect.right()
    );
    let text_rect = collect_texts(&out.shapes)
        .into_iter()
        .find(|(t, ..)| t == "screen")
        .expect("prefix value text")
        .1;
    assert!(
        text_rect.left() >= field_rect.left() + 10.0,
        "TextField must preserve inner left text padding"
    );
}

#[test]
fn item_30_readonly_badges_only_session_override_has_soft_fill() {
    let ctx = setup_ctx(false);
    let p = Palette::new(false);
    let mut state = CodecPanelState::default();
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 680.0))),
            ..Default::default()
        },
        |root| {
            egui::CentralPanel::default().show(root, |ui| {
                v2::disclosure_with_badge(
                    ui,
                    egui::Id::new("item-30-pin"),
                    "证书校验",
                    Some("已设置"),
                    false,
                    |_| {},
                );
                let _ = codecs::share_format_picker(
                    ui,
                    &codecs::ShareFormatView {
                        locale: PlayerInfoLocale::Chinese,
                        default_format: CodecFormat::H264,
                        session_format: CodecFormat::Av1,
                        selectable_formats: &CodecFormat::ALL,
                        enabled: true,
                        recovery: None,
                        can_retry: false,
                    },
                );
                let _ = codecs::settings_detail_view(
                    ui,
                    &CodecCapabilitiesView {
                        locale: PlayerInfoLocale::Chinese,
                        default_format: CodecFormat::H264,
                        selectable_formats: &CodecFormat::ALL,
                        target_spec: "1080p · 30 fps",
                        target_fps: Some(30),
                        probe: CodecProbeState::Completed,
                        rows: CodecRowView::all_untested("1080p · 30 fps"),
                        session_busy: false,
                        developer_mode: true,
                    },
                    &mut state,
                );
            });
        },
    );
    out.textures_delta.clear();
    let texts = collect_texts(&out.shapes);
    let rects = collect_rects(&out.shapes);

    let session_only = texts
        .iter()
        .find(|(t, ..)| t == "仅本场")
        .expect("仅本场 badge")
        .1;
    let pin_set = texts
        .iter()
        .find(|(t, ..)| t == "已设置")
        .expect("已设置 label")
        .1;
    let video_spec = texts
        .iter()
        .find(|(t, ..)| t == "1080p · 30 fps")
        .expect("1080p · 30 fps label")
        .1;

    // Only "仅本场" has a compact soft-filled badge rect around it
    assert!(
        rects.iter().any(|r| {
            r.fill == p.soft
                && r.rect.contains(session_only.center())
                && r.rect.height() <= 28.0
                && r.rect.width() <= 140.0
        }),
        "仅本场 must keep soft fill pill background"
    );
    assert!(
        !rects.iter().any(|r| {
            r.fill != Color32::TRANSPARENT
                && r.rect.contains(pin_set.center())
                && r.rect.height() <= 28.0
                && r.rect.width() <= 140.0
        }),
        "证书指纹 已设置 must render as plain text without pill fill"
    );
    assert!(
        !rects.iter().any(|r| {
            (r.fill != Color32::TRANSPARENT || r.stroke.width > 0.0)
                && r.rect.contains(video_spec.center())
                && r.rect.height() <= 28.0
                && r.rect.width() <= 180.0
        }),
        "视频规格 1080p · 30 fps must render as plain text without pill fill or border"
    );
}

#[test]
fn item_31_codec_dropdowns_right_aligned_stable_width_and_empty_copy() {
    let ctx = setup_ctx(false);
    let size = vec2(720.0, 560.0);

    let measure_combo = |selectable: &[CodecFormat],
                         selected: CodecFormat,
                         locale: PlayerInfoLocale,
                         settings_mode: bool|
     -> (Rect, f32) {
        let mut state = CodecPanelState::default();
        let mut row_right = 0.0;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    row_right = ui.available_rect_before_wrap().right();
                    if settings_mode {
                        let _ = codecs::settings_detail_view(
                            ui,
                            &CodecCapabilitiesView {
                                locale,
                                default_format: selected,
                                selectable_formats: selectable,
                                target_spec: "1080p · 30 fps",
                                target_fps: Some(30),
                                probe: CodecProbeState::Completed,
                                rows: CodecRowView::all_untested("1080p · 30 fps"),
                                session_busy: false,
                                developer_mode: false,
                            },
                            &mut state,
                        );
                    } else {
                        let _ = codecs::share_format_picker(
                            ui,
                            &codecs::ShareFormatView {
                                locale,
                                default_format: CodecFormat::H264,
                                session_format: selected,
                                selectable_formats: selectable,
                                enabled: true,
                                recovery: None,
                                can_retry: false,
                            },
                        );
                    }
                });
            },
        );
        out.textures_delta.clear();
        let expected_label = if selectable.is_empty() {
            if locale == PlayerInfoLocale::Chinese {
                "无可用格式"
            } else {
                "No available format"
            }
        } else {
            selected.label()
        };
        let label_rect = collect_texts(&out.shapes)
            .into_iter()
            .find(|(t, ..)| t == expected_label)
            .expect("combo selected label")
            .1;
        let combo_rect = collect_rects(&out.shapes)
            .into_iter()
            .find(|r| {
                r.rect.contains(label_rect.center())
                    && r.rect.height() >= 34.0
                    && r.rect.height() <= 46.0
                    && r.rect.width() <= 320.0
            })
            .expect("combo outer rect")
            .rect;
        (combo_rect, row_right)
    };

    // Both Settings "默认共享格式" and Pre-share "视频格式" stay identical width across options & right-aligned
    for settings_mode in [true, false] {
        let (h264_rect, row_right) = measure_combo(
            &CodecFormat::ALL,
            CodecFormat::H264,
            PlayerInfoLocale::Chinese,
            settings_mode,
        );
        for fmt in [
            CodecFormat::H265,
            CodecFormat::Av1,
            CodecFormat::Vp9,
            CodecFormat::Vp8,
        ] {
            let (rect, _) = measure_combo(
                &CodecFormat::ALL,
                fmt,
                PlayerInfoLocale::Chinese,
                settings_mode,
            );
            assert!(
                (rect.width() - h264_rect.width()).abs() < 0.5,
                "combo width must stay stable switching to {:?} (settings={settings_mode})",
                fmt
            );
            assert!(
                (rect.right() - h264_rect.right()).abs() < 0.5,
                "combo right edge must stay anchored switching to {:?}",
                fmt
            );
        }
        if !settings_mode {
            assert!(
                (h264_rect.right() - row_right).abs() <= 2.0,
                "pre-share video format combo must align right"
            );
        }

        // Empty state sizes to localized zh / en copy without clipping
        let (empty_zh, _) = measure_combo(
            &[],
            CodecFormat::H264,
            PlayerInfoLocale::Chinese,
            settings_mode,
        );
        let (empty_en, _) = measure_combo(
            &[],
            CodecFormat::H264,
            PlayerInfoLocale::English,
            settings_mode,
        );
        assert!(
            empty_en.width() > empty_zh.width(),
            "English empty copy should reserve more width than Chinese empty copy"
        );
    }
}

#[test]
fn item_32_dark_live_indicator_uses_f25548_on_dark_surface_only() {
    let dark_live = Color32::from_rgb(0xf2, 0x55, 0x48);
    let light_live = Color32::from_rgb(0xd9, 0x2d, 0x20);
    assert_eq!(Palette::new(true).live(), dark_live);
    assert_eq!(Palette::new(false).live(), light_live);
    // Danger action palette must remain distinct from LIVE red
    assert_eq!(
        Palette::new(true).danger,
        Color32::from_rgb(0xff, 0xb0, 0xa9)
    );

    // Verify WCAG contrast of #F25548 on dark card #222526 is ~4.53:1 (>= 4.5)
    let rel_lum = |c: Color32| {
        let lin = |ch: u8| {
            let v = f64::from(ch) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    };
    let l1 = rel_lum(dark_live);
    let l2 = rel_lum(Palette::new(true).surface);
    let ratio = (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05);
    assert!(
        (4.50..=4.58).contains(&ratio),
        "expected ~4.53:1 contrast on #222526, got {ratio:.2}:1"
    );

    for (dark, fullscreen, expected_color) in [
        (false, false, light_live),
        (true, false, dark_live),
        (false, true, dark_live),
    ] {
        let ctx = setup_ctx(dark);
        let mut chrome = v2::WatchChrome::default();
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 580.0));
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                time: Some(1.0),
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    let _ = chrome.show(
                        ui,
                        viewport,
                        fullscreen,
                        v2::WatchPhase::Live,
                        PlayerInfoLocale::Chinese,
                        moqcast_ui::PlayerInfoSnapshot {
                            developer_mode: false,
                            stats: None,
                            generation: 1,
                            source: Some("Studio Mac"),
                            frame: None,
                            resolution: Some((1920, 1080)),
                            video_codec: Some("avc1"),
                            decoder: Some("videotoolbox"),
                            requested_policy: Some("auto"),
                            execution: None,
                            awaiting_backend: false,
                            presentation: None,
                            hardware_refused: false,
                            audio_state: moqcast_ui::PlayerAudioState::Ready,
                            audio_codec: Some("opus"),
                            audio_sample_rate: Some(48_000),
                            audio_channels: Some(2),
                        },
                    );
                });
            },
        );
        out.textures_delta.clear();
        let live_text_color = collect_texts(&out.shapes)
            .into_iter()
            .find(|(t, ..)| t == "LIVE")
            .expect("LIVE label")
            .2;
        assert_eq!(
            live_text_color, expected_color,
            "LIVE text color mismatch (dark={dark}, fullscreen={fullscreen})"
        );
        let has_live_dot = out.shapes.iter().any(|s| {
            matches!(
                &s.shape,
                egui::Shape::Circle(c) if c.fill == expected_color && (c.radius - 3.5).abs() < 0.1
            )
        });
        assert!(
            has_live_dot,
            "LIVE dot must paint with {expected_color:?} (dark={dark}, fullscreen={fullscreen})"
        );
    }
}
