//! Render the real macOS pages against disconnected snapshots, without network side effects.
use super::*;

pub(in crate::app) fn app() -> (MoqCastApp, impl FnMut() -> bool) {
    let (runtime, commands) = RuntimeOwner::isolated_for_ui_test();
    let diagnostics = moqcast_diagnostics::init(moqcast_diagnostics::Config::without_file(
        crate::build_info::diagnostics(),
        "UI fixture",
    ));
    let app = MoqCastApp {
        page: Page::Nearby,
        #[cfg(target_arch = "aarch64")]
        slides: Default::default(),
        #[cfg(target_arch = "aarch64")]
        slide_view: Default::default(),
        format: Default::default(),
        relay_ui: relay::Ui::default(),
        locale: Locale::English,
        developer_mode: false,
        diagnostics: diagnostics::DiagnosticsUi::new(diagnostics.handle(), false),
        detail_peer: None,
        settings_open: false,
        invite: Default::default(),
        theme_preference: egui::ThemePreference::Light,
        command_error: false,
        confirm_turn_off_nearby: false,
        nearby_action_pending: None,
        runtime,
        system_lifecycle: None,
        player: player::Player::default(),
        video: None,
        lower: Default::default(),
        capture_picker: None,
        capture_permission: CapturePermission::Denied,
        picker_kind: capture_picker::Kind::default(),
        picker_pending: false,
        picker_error: false,
    };
    (app, commands)
}

fn snapshot(count: usize) -> AppSnapshot {
    let mut s = AppSnapshot::default();
    s.runtime.begin(RuntimePhase::Ready);
    s.discovery.begin(DiscoveryPhase::Scanning);
    s.session.begin(SessionPhase::Listening);
    s.local_device_name = Some("VeryLongNameWithoutSpaces中文中文".repeat(6));
    for n in 0..count {
        s.peers.insert(
            format!("peer-{n:02}"),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: n as u64 + 1,
                discovered: true,
                session: if n % 2 == 0 {
                    PeerSession::Connected
                } else {
                    PeerSession::Connecting
                },
            },
        );
    }
    s
}

fn render(
    ctx: &egui::Context,
    app: &mut MoqCastApp,
    snapshot: &AppSnapshot,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |root| {
            app.desktop_shell(root, snapshot);
            app.show_turn_off_nearby_confirmation(root.ctx());
        },
    );
    output.textures_delta.clear();
    output
}

fn painted(output: &egui::FullOutput, label: &str) -> egui::Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.job.text == label => Some(
                text.galley
                    .rect
                    .translate(text.pos.to_vec2())
                    .intersect(shape.clip_rect),
            ),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing painted label {label}"))
}

#[test]
fn relay_closed_after_media_cleanup_keeps_error_and_return_action_visible() {
    let (mut app, _commands) = app();
    app.page = Page::Watch;
    let mut s = snapshot(0);
    let generation = s.relay.lifecycle.begin(crate::relay::Phase::Failed);
    s.media_source = crate::runtime::MediaSource::Relay(crate::relay::Selection {
        generation,
        path: "withdrawn".into(),
        revision: 1,
    });
    s.media_error = Some("Relay disconnected".into());
    s.relay.lifecycle.begin(crate::relay::Phase::Failed);
    s.relay.error = Some("A different connection failed".into());
    assert!(s.media_owner.is_none());
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let size = egui::vec2(1040.0, 700.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&output, "Relay disconnected. Go back and reconnect.").is_positive());
    app.developer_mode = true;
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&output, "Relay disconnected").is_positive());
    assert!(painted(&output, "Return to Relay").is_positive());
    assert_eq!(app.watch_return_page(&s), Page::Relay);
}

#[test]
fn ended_watch_returns_to_its_source_and_still_releases_the_owner() {
    for reason in [
        crate::runtime::WatchEnd::CatalogEnded,
        crate::runtime::WatchEnd::Withdrawn,
    ] {
        let (mut app, mut commands) = app();
        app.page = Page::Watch;
        let mut s = snapshot(0);
        s.media_owner = Some(MediaOwner::Watch);
        s.media.begin(MediaPhase::WatchEnded(reason));
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let size = egui::vec2(1040.0, 700.0);
        for _ in 0..3 {
            render(&ctx, &mut app, &s, size, vec![]);
        }
        let output = render(&ctx, &mut app, &s, size, vec![]);
        assert!(painted(&output, "Playback ended").is_positive());
        if reason == crate::runtime::WatchEnd::Withdrawn {
            assert!(painted(&output, "This broadcast is no longer available.").is_positive());
        }
        let pos = painted(&output, "Return to Nearby").center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app,
                &s,
                size,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(app.page, Page::Nearby);
        assert!(commands());
        assert!(!commands());
    }
}

#[test]
fn real_pages_keep_primary_actions_inside_the_viewport() {
    let (mut app, _commands) = app();
    for width in [680.0, 919.0, 920.0, 1040.0, 1440.0] {
        for dark in [false, true] {
            for scale in [1.0, 2.0] {
                let ctx = egui::Context::default();
                install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
                moqcast_ui::v2::install(&ctx);
                ctx.set_theme(if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                });
                ctx.set_pixels_per_point(scale);
                let size = egui::vec2(width, 520.0);
                for count in [0, 1, 40] {
                    let snapshot = snapshot(count);
                    for page in [Page::Nearby, Page::ScreenShare] {
                        app.page = page;
                        for _ in 0..3 {
                            render(&ctx, &mut app, &snapshot, size, vec![]);
                        }
                        {
                            let mut output = render(&ctx, &mut app, &snapshot, size, vec![]);
                            let label = if page == Page::Nearby {
                                "Share…"
                            } else {
                                "Start sharing"
                            };
                            let rect = painted(&output, label);
                            assert!(rect.is_positive(), "{label} at {width}/{scale}/{count}");
                            assert!(
                                egui::Rect::from_min_size(egui::Pos2::ZERO, size)
                                    .contains_rect(rect),
                                "{label} {rect:?} at width={width} scale={scale} count={count} page={page:?}"
                            );
                            if page == Page::Nearby {
                                assert!(rect.bottom() < painted(&output, "Turn off Nearby").top());
                            }
                            if page == Page::Nearby && count == 0 {
                                let label = "Open MoQCast on another device on this network";
                                let shape = output
                                    .shapes
                                    .iter()
                                    .find_map(|shape| match &shape.shape {
                                        egui::epaint::Shape::Text(text)
                                            if text.galley.job.text == label =>
                                        {
                                            Some((
                                                text.galley.rect.translate(text.pos.to_vec2()),
                                                shape.clip_rect,
                                            ))
                                        }
                                        _ => None,
                                    })
                                    .expect("empty state explanation must be painted");
                                assert!(
                                    shape.1.contains_rect(shape.0),
                                    "empty explanation clipped at {width}: {:?}",
                                    shape
                                );
                            }
                            output.textures_delta.clear();
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn overflow_list_reaches_last_device_and_settings_keep_close_visible() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, _commands) = app();
    let s = snapshot(40);
    let size = egui::vec2(680.0, 520.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![])
            .textures_delta
            .clear();
    }
    let events = vec![
        egui::Event::PointerMoved(egui::pos2(320.0, 360.0)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(0.0, -10000.0),
            modifiers: Default::default(),
        },
    ];
    render(&ctx, &mut app, &s, size, events)
        .textures_delta
        .clear();
    // Egui consumes smooth wheel input over several frames; no wall-clock sleep is needed.
    let mut output = render(&ctx, &mut app, &s, size, vec![]);
    for _ in 0..40 {
        output.textures_delta.clear();
        output = render(&ctx, &mut app, &s, size, vec![]);
    }
    assert!(painted(&output, "Nearby device · peer-39").is_positive());
    output.textures_delta.clear();
    app.settings_open = true;
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    for _ in 0..3 {
        let mut output = render(&ctx, &mut app, &s, size, vec![]);
        assert!(painted(&output, "Settings").is_positive());
        assert!(painted(&output, "Settings").bottom() < size.y);
        output.textures_delta.clear();
    }
}

#[test]
fn details_errors_and_player_navigation_preserve_reachable_actions() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, mut commands) = app();
    let mut s = snapshot(1);
    let size = egui::vec2(680.0, 520.0);
    app.detail_peer = Some("peer-00".into());
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&output, "Device details").is_positive());
    app.detail_peer = None;
    app.page = Page::ScreenShare;
    app.picker_error = true;
    app.command_error = true;
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&output, "Start sharing").is_positive());
    app.command_error = false;
    app.page = Page::Watch;
    s.media_owner = Some(MediaOwner::Watch);
    s.media.begin(MediaPhase::Watching);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&output, "Waiting for video").is_positive());
    let point = painted(&output, "Nearby").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert_eq!(app.page, Page::Nearby);
    assert!(!commands(), "navigation must not issue any media command");
    assert!(
        !app.command_error,
        "returning to Nearby must not send a stop command"
    );
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&output, "Share…").is_positive());
}

#[test]
fn settings_expose_log_export_without_scrolling_or_developer_mode() {
    for locale in [Locale::English, Locale::Chinese] {
        for developer in [false, true] {
            let ctx = egui::Context::default();
            install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
            moqcast_ui::v2::install(&ctx);
            let (mut app, _commands) = app();
            app.settings_open = true;
            app.locale = locale;
            app.developer_mode = developer;
            let size = egui::vec2(680.0, 520.0);
            let s = snapshot(0);
            for _ in 0..3 {
                render(&ctx, &mut app, &s, size, vec![]);
            }
            let output = render(&ctx, &mut app, &s, size, vec![]);
            for label in match locale {
                Locale::English => ["Export local logs", "Developer mode", "Settings"],
                Locale::Chinese => ["导出本地日志", "开发者模式", "设置"],
            } {
                let shape = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::epaint::Shape::Text(text) if text.galley.job.text == label => Some((
                            text.galley.rect.translate(text.pos.to_vec2()),
                            shape.clip_rect,
                        )),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label}, developer={developer}"));
                assert!(shape.1.contains_rect(shape.0), "clipped {label}: {shape:?}");
                assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(shape.0));
            }
        }
    }
}

#[test]
fn long_playback_error_keeps_recovery_action_visible() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, _commands) = app();
    let mut s = snapshot(0);
    s.media_owner = Some(MediaOwner::Watch);
    s.media.begin(MediaPhase::Failed);
    s.media_error = Some("A detailed media failure with a long explanation.\n".repeat(30));
    app.page = Page::Watch;
    let size = egui::vec2(680.0, 520.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    let button = painted(&output, "Stop and return");
    assert!(button.is_positive());
    assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(button));
}

#[test]
fn failed_watch_keeps_recovery_until_stop_is_accepted() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, mut commands) = app();
    app.page = Page::Watch;
    let mut snapshot = snapshot(0);
    snapshot.media_owner = Some(MediaOwner::Watch);
    snapshot.media.begin(MediaPhase::Failed);
    let size = egui::vec2(680.0, 520.0);
    let mut queued = 0;
    while app.runtime.set_playback_volume(1, 50) {
        queued += 1;
    }
    assert!(queued > 0);
    for _ in 0..3 {
        render(&ctx, &mut app, &snapshot, size, vec![]);
    }
    for retry in [false, true] {
        let output = render(&ctx, &mut app, &snapshot, size, vec![]);
        if retry {
            assert!(painted(&output, "The action could not be sent. Try again.").is_positive());
            for _ in 0..queued {
                assert!(commands());
            }
        }
        let pos = painted(&output, "Stop and return").center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app,
                &snapshot,
                size,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        if retry {
            assert_eq!(app.page, Page::Nearby);
            assert!(commands());
            assert!(!commands());
        } else {
            assert_eq!(app.page, Page::Watch);
            assert!(app.command_error);
        }
    }
}

#[test]
fn dialog_close_icons_only_dismiss_their_surface() {
    for surface in 0..3 {
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let (mut app, mut commands) = app();
        let s = snapshot(1);
        match surface {
            0 => app.settings_open = true,
            1 => app.detail_peer = Some("peer-00".into()),
            _ => app.confirm_turn_off_nearby = true,
        }
        let size = egui::vec2(680.0, 520.0);
        for _ in 0..3 {
            render(&ctx, &mut app, &s, size, vec![]);
        }
        let output = render(&ctx, &mut app, &s, size, vec![]);
        let close_texture = ctx
            .data(|data| data.get_temp::<egui::TextureHandle>(egui::Id::new("v2-icon-close")))
            .expect("close texture")
            .id();
        let icon = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Mesh(mesh) if mesh.texture_id == close_texture => {
                    Some(mesh.calc_bounds())
                }
                _ => None,
            })
            .expect("dialog must have a close image");
        assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(icon));
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app,
                &s,
                size,
                vec![
                    egui::Event::PointerMoved(icon.center()),
                    egui::Event::PointerButton {
                        pos: icon.center(),
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(!app.settings_open && app.detail_peer.is_none() && !app.confirm_turn_off_nearby);
        assert!(
            !commands(),
            "closing a dialog must not send network or media commands"
        );
    }
}

#[test]
fn scanning_uses_success_indicator_and_listener_failure_is_not_healthy() {
    let (mut app, _commands) = app();
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    ctx.set_theme(egui::Theme::Light);
    let size = egui::vec2(1040.0, 700.0);
    let mut s = snapshot(0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::epaint::Shape::Circle(circle) if circle.fill == moqcast_ui::v2::Palette::new(false).success)),
        "healthy discovery needs the S2 green indicator");
    s.session.begin(SessionPhase::Failed);
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&output, "Discovering; device connections unavailable").is_positive());
}

#[test]
fn player_is_a_dedicated_canvas_without_the_discovery_footer() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, _commands) = app();
    app.page = Page::Watch;
    let mut s = snapshot(1);
    s.media_owner = Some(MediaOwner::Watch);
    s.media.begin(MediaPhase::PreparingWatch);
    let size = egui::vec2(680.0, 520.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let labels: Vec<_> = out
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        !labels.contains(&"Turn off Nearby"),
        "player must not nest inside discovery chrome"
    );
    assert!(
        !labels.contains(&"Preparing video"),
        "waiting uses only a centered spinner"
    );
    assert!(painted(&out, "Nearby").is_positive());
}

#[test]
fn sharing_keeps_audio_and_primary_action_visible_at_minimum_size() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, _commands) = app();
    app.page = Page::ScreenShare;
    let s = snapshot(0);
    let size = egui::vec2(680.0, 520.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    for label in ["Share system audio", "Start sharing"] {
        let bounds = painted(&out, label);
        assert!(
            bounds.is_positive(),
            "{label} must be visible without scrolling"
        );
        assert!(bounds.bottom() < size.y);
    }
}

#[test]
fn nearby_format_hint_tracks_live_declarations_without_starting_a_share() {
    use mdns_avcaps::{Capabilities, VideoCodec};
    let _ = crate::nearby_media::local();
    let (mut app, mut commands) = app();
    app.page = Page::ScreenShare;
    let mut s = snapshot(2);
    s.discovery.begin(DiscoveryPhase::Ready);
    s.peers.get_mut("peer-00").unwrap().capabilities =
        Some(Capabilities::new().recv_video([VideoCodec::H264]));
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let size = egui::vec2(680.0, 520.0);
    let hint = "H.264 (listed by 1 nearby receiver) · 1 unknown";
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&out, hint).is_positive());
    assert!(painted(&out, "Share system audio").is_positive());
    assert!(painted(&out, "Start sharing").is_positive());
    s.peers.get_mut("peer-00").unwrap().discovered = false;
    let out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&out, "Playback formats unknown for 1 device").is_positive());
    s.discovery.begin(DiscoveryPhase::Failed);
    let out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(!out.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(t) if t.galley.job.text.contains("Playback formats unknown"))));
    s.discovery.begin(DiscoveryPhase::Ready);
    app.page = Page::RelayShare;
    let out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(!out.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(t) if t.galley.job.text.contains("Playback formats unknown"))));
    assert!(!app.format.needs_save());
    assert!(!commands());
}

#[test]
fn sharing_can_enable_nearby_without_leaving_source_setup() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, mut commands) = app();
    app.page = Page::ScreenShare;
    app.capture_permission = CapturePermission::Allowed;
    let mut s = AppSnapshot::default();
    s.runtime.begin(RuntimePhase::Ready);
    s.discovery.begin(DiscoveryPhase::Stopped);
    s.session.begin(SessionPhase::Stopped);
    let size = egui::vec2(680.0, 520.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let point = painted(&out, "Turn on Nearby").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert_eq!(app.page, Page::ScreenShare);
    assert!(
        commands(),
        "the visible recovery action sends a runtime command"
    );
}

#[test]
fn pending_nearby_off_disables_new_watch_before_runtime_acknowledges() {
    for (pending, discovered, available) in [
        (false, true, true),
        (true, true, true),
        (false, false, true),
        (true, false, true),
        (false, false, false),
    ] {
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let (mut app, mut commands) = app();
        let mut s = snapshot(1);
        s.peers.get_mut("peer-00").unwrap().discovered = discovered;
        s.remote_screens.insert(
            crate::contract::screen_path("peer-00"),
            crate::remote::ScreenView {
                revision: 0,
                peer_id: "peer-00".into(),
                availability: if available {
                    ScreenAvailability::Available
                } else {
                    ScreenAvailability::Withdrawn
                },
            },
        );
        if pending {
            app.nearby_action_pending = Some(NearbyActionPending {
                action: NearbyAction::TurnOff,
                discovery_generation: s.discovery.generation(),
            });
        }
        let size = egui::vec2(1040.0, 700.0);
        render(&ctx, &mut app, &s, size, vec![]);
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let pos = painted(&out, "Watch").center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app,
                &s,
                size,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let expected = available && !pending;
        assert_eq!(
            commands(),
            expected,
            "pending={pending} discovered={discovered} available={available}"
        );
        assert_eq!(app.page, if expected { Page::Watch } else { Page::Nearby });
    }
}

#[test]
fn pending_nearby_off_disables_new_share_before_runtime_acknowledges() {
    for pending in [false, true] {
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let (mut app, mut commands) = app();
        let mut s = snapshot(0);
        app.page = Page::ScreenShare;
        app.capture_permission = CapturePermission::Allowed;
        s.share_selection = Some(crate::publication::Selection::Display {
            display_id: 1,
            primary: true,
            label: "Display".into(),
        });
        if pending {
            app.request_turn_off_nearby(&s);
            assert!(commands());
        }
        let size = egui::vec2(1040.0, 700.0);
        render(&ctx, &mut app, &s, size, vec![]);
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let pos = painted(&out, "Start sharing").center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app,
                &s,
                size,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(commands(), !pending, "pending={pending}");
    }
}

#[test]
fn return_to_owned_player_survives_lost_and_pending_off_without_media_commands() {
    for phase in [
        MediaPhase::PreparingWatch,
        MediaPhase::Watching,
        MediaPhase::Stopping,
        MediaPhase::Failed,
    ] {
        let (mut app, mut commands) = app();
        let mut s = snapshot(1);
        s.peers.get_mut("peer-00").unwrap().discovered = false;
        s.media_owner = Some(MediaOwner::Watch);
        s.media_peer = Some("peer-00".into());
        s.media.begin(phase);
        app.request_turn_off_nearby(&s);
        assert!(commands());
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let size = egui::vec2(1040.0, 700.0);
        render(&ctx, &mut app, &s, size, vec![]);
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let pos = painted(&out, "Return").center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app,
                &s,
                size,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(app.page, Page::Watch);
        assert!(
            !commands(),
            "return must not start or stop media: {phase:?}"
        );
    }
}

#[test]
fn nearby_off_acknowledgement_allows_reopening_without_clearing_early() {
    let (mut app, mut commands) = app();
    let mut s = snapshot(0);
    app.request_turn_off_nearby(&s);
    assert!(commands());
    reconcile_nearby_action(&mut app.nearby_action_pending, &s);
    assert!(app.nearby_action_pending.is_some());
    s.nearby_stopping = true;
    reconcile_nearby_action(&mut app.nearby_action_pending, &s);
    assert!(app.nearby_action_pending.is_some());
    s.nearby_stopping = false;
    s.discovery.begin(DiscoveryPhase::Stopped);
    reconcile_nearby_action(&mut app.nearby_action_pending, &s);
    assert!(app.nearby_action_pending.is_none());
    app.request_turn_on_nearby(&s);
    assert!(commands());
    assert!(app.nearby_action_pending.is_some());
    s.discovery.begin(DiscoveryPhase::Starting);
    reconcile_nearby_action(&mut app.nearby_action_pending, &s);
    assert!(app.nearby_action_pending.is_none());
}

#[test]
fn presentation_failure_reaches_its_session_when_commands_are_full() {
    let (failed_app, _commands) = app();
    while failed_app
        .runtime
        .stop_watching(AppSnapshot::default().media.generation())
    {}
    let (failure, receiver) = tokio::sync::watch::channel(None::<String>);
    let mut frame = crate::playback::Frame::from_video(
        moq_video::Frame::new(
            moq_net::Timestamp::ZERO,
            moq_video::Surface::I420(
                moq_video::I420::new(moq_video::Size::new(2, 2), vec![128; 6]).unwrap(),
            ),
        ),
        crate::playback::FrameIdentity {
            view_generation: 7,
            decoder_generation: 1,
            sequence: 1,
        },
        None,
        0,
        false,
    )
    .unwrap();
    frame.presentation_error = Some(failure);
    MoqCastApp::fail_video(&frame, &anyhow::anyhow!("injected renderer failure"));
    assert_eq!(
        receiver.borrow().as_deref(),
        Some("injected renderer failure")
    );
    assert!(
        !failed_app.command_error,
        "a reported renderer failure is not a rejected command"
    );
    // A retained frame's callback must not enqueue an unscoped stop for a new watch.
    drop(receiver);
    let (_next_app, mut next_commands) = app();
    MoqCastApp::fail_video(&frame, &anyhow::anyhow!("late renderer failure"));
    assert!(!next_commands(), "old frame must not stop the new playback");
}

#[test]
fn player_stop_rejection_and_retry() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, mut commands) = app();
    app.page = Page::Watch;
    let mut s = snapshot(1);
    s.media.begin(MediaPhase::Watching);
    s.media_owner = Some(MediaOwner::Watch);
    let size = egui::vec2(1040.0, 700.0);
    let mut queued = 0;
    while app.runtime.set_playback_volume(1, 50) {
        queued += 1;
    }
    assert!(queued > 0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let output = render(&ctx, &mut app, &s, size, vec![]);
    let stop = painted(&output, "Stop watching").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(stop),
                egui::Event::PointerButton {
                    pos: stop,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(app.command_error, "rejected Stop has no feedback");
    let output = render(&ctx, &mut app, &s, size, vec![]);
    assert!(
        painted(
            &output,
            "The action could not be sent. Check service status before trying again."
        )
        .is_positive()
    );
    assert_eq!(s.media.phase(), MediaPhase::Watching);
    assert_eq!(app.page, Page::Watch);
    for _ in 0..queued {
        assert!(commands());
    }
    assert!(!commands());
    let stop = painted(&output, "Stop watching").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(stop),
                egui::Event::PointerButton {
                    pos: stop,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(!app.command_error);
    assert!(commands());
    assert!(!commands());
    assert_eq!(s.media.phase(), MediaPhase::Watching);
}

#[test]
fn player_stop_rejection_with_closed_runtime_is_visible() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, commands) = app();
    drop(commands);
    app.page = Page::Watch;
    let mut snapshot = snapshot(1);
    snapshot.media.begin(MediaPhase::Watching);
    snapshot.media_owner = Some(MediaOwner::Watch);
    let size = egui::vec2(1040.0, 700.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &snapshot, size, vec![]);
    }
    let output = render(&ctx, &mut app, &snapshot, size, vec![]);
    let stop = painted(&output, "Stop watching").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &snapshot,
            size,
            vec![
                egui::Event::PointerMoved(stop),
                egui::Event::PointerButton {
                    pos: stop,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(app.command_error);
    let output = render(&ctx, &mut app, &snapshot, size, vec![]);
    assert!(
        painted(
            &output,
            "The action could not be sent. Check service status before trying again."
        )
        .is_positive()
    );
    assert_eq!(app.page, Page::Watch);
    assert_eq!(snapshot.media.phase(), MediaPhase::Watching);
}

#[test]
fn relay_navigation_preserves_media_and_nearby_off_does_not_confirm_relay_stop() {
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let (mut app, mut commands) = app();
    let mut s = snapshot(0);
    let generation = s.relay.lifecycle.begin(crate::relay::Phase::Connected);
    s.relay.server = "moqt://localhost:4443".into();
    s.relay.entries.insert("test/screen".into(), 1);
    s.media_source = crate::runtime::MediaSource::Relay(crate::relay::Selection {
        generation,
        path: "test/screen".into(),
        revision: 1,
    });
    s.media_owner = Some(MediaOwner::Watch);
    s.media_path = Some("test/screen".into());
    s.media.begin(MediaPhase::Watching);
    app.page = Page::Watch;
    let size = egui::vec2(1040.0, 700.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let point = painted(&out, "Relay").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert_eq!(app.page, Page::Relay);
    assert!(!commands());
    app.page = Page::Nearby;
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let point = painted(&out, "Turn off Nearby").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(!app.confirm_turn_off_nearby);
    assert!(commands());
    assert!(!commands());
}

#[test]
fn relay_empty_and_pending_states_do_not_claim_directory_completion() {
    for dark in [false, true] {
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let (mut app, mut commands) = app();
        app.page = Page::Relay;
        let mut s = snapshot(0);
        s.relay.lifecycle.begin(crate::relay::Phase::Connected);
        s.relay.server = "moqt://localhost:4443".into();
        let size = egui::vec2(1040.0, 700.0);
        for _ in 0..3 {
            render(&ctx, &mut app, &s, size, vec![]);
        }
        let out = render(&ctx, &mut app, &s, size, vec![]);
        assert!(painted(&out, "No broadcasts found at the moment").is_positive());
        assert!(painted(&out, "Disconnect").bottom() < size.y);
        assert!(!commands());
    }
}

#[test]
fn relay_recovery_click_respects_owner_and_queue_refusal() {
    for (owns_watch, full_queue) in [(true, true), (true, false), (false, false)] {
        let (mut app, mut received) = app();
        let mut s = snapshot(0);
        let generation = s.relay.lifecycle.begin(crate::relay::Phase::Failed);
        s.media_source = crate::runtime::MediaSource::Relay(crate::relay::Selection {
            generation,
            path: "ended".into(),
            revision: 1,
        });
        s.relay.error = Some("Connection closed".into());
        if owns_watch {
            s.media_owner = Some(MediaOwner::Watch);
            s.media.begin(MediaPhase::Failed);
        }
        if full_queue {
            while app.runtime.stop_watching(s.media.generation()) {}
        }
        app.page = Page::Watch;
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let size = egui::vec2(680.0, 520.0);
        let label = if owns_watch {
            "Stop and return"
        } else {
            "Return to Relay"
        };
        for _ in 0..3 {
            render(&ctx, &mut app, &s, size, vec![]);
        }
        let point = painted(&render(&ctx, &mut app, &s, size, vec![]), label).center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app,
                &s,
                size,
                vec![
                    egui::Event::PointerMoved(point),
                    egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(app.command_error, full_queue);
        assert_eq!(app.page, if full_queue { Page::Watch } else { Page::Relay });
        if !full_queue {
            assert_eq!(received(), owns_watch);
            assert!(!received());
        }
    }
}

#[test]
fn relay_directory_sharing_owns_one_stop_and_one_management_action() {
    let (mut app, mut commands) = app();
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    app.page = Page::Relay;
    app.relay_ui.prefix = "demo-desk".into();
    let mut s = snapshot(0);
    let connection = s.relay.lifecycle.begin(crate::relay::Phase::Connected);
    s.media_owner = Some(MediaOwner::Share);
    s.media_source = crate::runtime::MediaSource::RelayShare(connection);
    s.media.begin(MediaPhase::Sharing);
    s.relay.entries.insert("remote-desk/session".into(), 1);
    let size = egui::vec2(680.0, 520.0);
    for _ in 0..3 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&out, "Disconnect").bottom() < painted(&out, "Manage sharing").top());
    assert!(painted(&out, "Sharing · demo-desk").is_positive());
    assert!(painted(&out, "Shared broadcasts").top() < painted(&out, "Watch").top());
    let count = |label| {
        out.shapes
            .iter()
            .filter(
                |shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.job.text == label),
            )
            .count()
    };
    assert_eq!(count("Stop"), 1);
    assert_eq!(count("Manage sharing"), 1);
    assert_eq!(count("Return"), 0);
    let pos = painted(&out, "Stop").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(commands());
    assert!(!commands());
    assert_eq!(app.page, Page::Relay);
}

#[test]
fn developer_settings_fit_the_window_and_log_actions_follow_reading_order() {
    for size in [egui::vec2(1040.0, 700.0), egui::vec2(680.0, 520.0)] {
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let (mut app, _commands) = app();
        app.settings_open = true;
        let s = snapshot(0);
        let id = egui::Id::new("v2-settings");
        let mut heights = Vec::new();
        for developer in [false, true, false] {
            app.developer_mode = developer;
            for _ in 0..4 {
                render(&ctx, &mut app, &s, size, vec![]);
            }
            let out = render(&ctx, &mut app, &s, size, vec![]);
            let rect = ctx.memory(|m| m.area_rect(id)).unwrap();
            assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(rect));
            heights.push(rect.height());
            assert!(painted(&out, "Appearance").height() > 12.0);
            assert!(
                painted(&out, "Export local logs").right() < painted(&out, "Open folder").left()
            );
            assert!(painted(&out, "System").right() < painted(&out, "Light").left());
            assert!(painted(&out, "Light").right() < painted(&out, "Dark").left());
            if developer {
                assert!(
                    painted(&out, "Open logs").height() > 12.0,
                    "developer log action is clipped at {size:?}, dialog heights {heights:?}"
                );
            }
        }
        assert!(
            heights[1] > heights[0] && heights[0] == heights[2],
            "{size:?}: {heights:?}"
        );
    }
}

#[test]
fn relay_watch_return_follows_the_exact_directory_selection() {
    for (page, revision, replace_connection, row_returns) in [
        (Page::Relay, Some(17), false, true),
        (Page::Relay, None, false, false),
        (Page::Relay, Some(18), false, false),
        (Page::Relay, Some(17), true, false),
        (Page::Nearby, Some(17), false, false),
    ] {
        let (mut app, mut commands) = app();
        app.page = page;
        let mut s = snapshot(0);
        let generation = s.relay.lifecycle.begin(crate::relay::Phase::Connected);
        let path = "same-name";
        s.media_owner = Some(MediaOwner::Watch);
        s.media_source = crate::runtime::MediaSource::Relay(crate::relay::Selection {
            generation,
            path: path.into(),
            revision: 17,
        });
        s.media_path = Some(path.into());
        s.media
            .begin(if revision == Some(17) && !replace_connection {
                MediaPhase::Watching
            } else {
                MediaPhase::WatchEnded(crate::runtime::WatchEnd::Withdrawn)
            });
        if replace_connection {
            s.relay.lifecycle.begin(crate::relay::Phase::Connected);
        }
        if let Some(revision) = revision {
            s.relay.entries.insert(path.into(), revision);
        }
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let size = egui::vec2(1040.0, 700.0);
        let click = |app: &mut MoqCastApp, pos| {
            for pressed in [true, false] {
                render(
                    &ctx,
                    app,
                    &s,
                    size,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        for _ in 0..3 {
            render(&ctx, &mut app, &s, size, vec![]);
        }
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let count = |label| {
            out.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == label)).count()
        };
        assert_eq!(count("Return to player"), usize::from(row_returns));
        assert_eq!(count("Return"), usize::from(!row_returns));
        assert_eq!(count("Stop"), 1);
        if page == Page::Relay && revision.is_some() && !row_returns {
            click(&mut app, painted(&out, "Watch").center());
            assert_eq!(app.page, page);
            assert!(!commands(), "a replaced entry cannot start a second watch");
        }
        click(
            &mut app,
            painted(
                &out,
                if row_returns {
                    "Return to player"
                } else {
                    "Return"
                },
            )
            .center(),
        );
        assert_eq!(app.page, Page::Watch);
        assert!(!commands(), "navigation uses the existing watch");
        app.page = page;
        render(&ctx, &mut app, &s, size, vec![]);
        click(&mut app, painted(&out, "Stop").center());
        assert!(commands());
        assert!(!commands());
    }
}

#[test]
fn mac_relay_saved_tab_skip_and_right_aligned_36pt_connect_button() {
    #[derive(Default)]
    struct MemStorage(std::collections::HashMap<String, String>);
    impl eframe::Storage for MemStorage {
        fn get_string(&self, k: &str) -> Option<String> {
            self.0.get(k).cloned()
        }
        fn set_string(&mut self, k: &str, v: String) {
            self.0.insert(k.into(), v);
        }
        fn remove_string(&mut self, k: &str) {
            self.0.remove(k);
        }
        fn flush(&mut self) {}
    }

    let (mut app, _commands) = app();
    app.locale = Locale::Chinese;
    app.page = Page::Relay;
    let mut storage = MemStorage::default();
    app.relay_ui = relay::Ui::from_storage(Some(&storage));
    let s = snapshot(0);
    let ctx = egui::Context::default();
    install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
    moqcast_ui::v2::install(&ctx);
    let size = egui::vec2(1040.0, 700.0);

    for _ in 0..2 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    // Type a valid Relay URL via real keyboard input into the address field
    ctx.memory_mut(|m| m.request_focus(egui::Id::new("relay-address")));
    render(
        &ctx,
        &mut app,
        &s,
        size,
        vec![egui::Event::Text("https://relay.example".into())],
    );
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let save_pos = painted(&out, "保存").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(save_pos),
                egui::Event::PointerButton {
                    pos: save_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    app.relay_ui.memory.flush(Some(&mut storage));
    let saved_out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&saved_out, "✓ 已保存").is_positive());

    // Tab from address field skips the static saved label
    ctx.memory_mut(|m| m.request_focus(egui::Id::new("relay-address")));
    render(&ctx, &mut app, &s, size, vec![]);
    render(
        &ctx,
        &mut app,
        &s,
        size,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    render(&ctx, &mut app, &s, size, vec![]);
    assert_ne!(
        ctx.memory(|m| m.focused()),
        Some(egui::Id::new("relay-address"))
    );

    // Connect button is right-aligned with 36pt outer frame and 40pt hit target
    let connect_text = painted(&saved_out, "连接");
    let card = saved_out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r) if r.rect.width() > 500.0 && r.rect.height() > 150.0 => {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("Relay card");
    assert!(connect_text.center().x > card.center().x);
    let connect_frame = saved_out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if r.fill != egui::Color32::TRANSPARENT
                    && r.rect.contains(connect_text.center())
                    && r.rect.width() < 240.0 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("Connect button rect");
    assert!((connect_frame.height() - 36.0).abs() < 0.2);

    // Editing to a new valid URL via keyboard restores Save without changing persisted record
    ctx.memory_mut(|m| m.request_focus(egui::Id::new("relay-address")));
    render(
        &ctx,
        &mut app,
        &s,
        size,
        vec![egui::Event::Text(".org".into())],
    );
    let edited_out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&edited_out, "保存").is_positive());
    app.relay_ui.memory.flush(Some(&mut storage));
    assert_eq!(
        storage.0.get("moqcast.relay.server.v1").map(String::as_str),
        Some("https://relay.example")
    );
}

#[test]
fn mac_nearby_idle_neutral_turn_off_and_short_ids_with_collision_and_narrow_viewport() {
    let (mut app, _commands) = app();
    app.locale = Locale::Chinese;
    let ctx = egui::Context::default();
    install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
    moqcast_ui::v2::install(&ctx);
    ctx.set_theme(egui::Theme::Light);

    let mut s = snapshot(0);
    s.local_device_name = Some("这台设备".into());
    s.local_peer_id = Some("00112233447c2a91".into());
    s.peers.insert(
        "aaaa00000012ab34".into(),
        PeerSnapshot {
            capabilities: None,
            bandwidth: Default::default(),
            ordinal: 1,
            discovered: true,
            session: PeerSession::Connected,
        },
    );

    let p = moqcast_ui::v2::Palette::new(false);
    for size in [egui::vec2(1040.0, 700.0), egui::vec2(680.0, 520.0)] {
        for _ in 0..2 {
            render(&ctx, &mut app, &s, size, vec![]);
        }
        let out = render(&ctx, &mut app, &s, size, vec![]);
        // Item 12: no separate "本机" heading row
        assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text == "本机")));
        // Item 13: local card & remote list both show uppercase last-6 short IDs in wide and narrow
        assert!(painted(&out, "空闲 · 7C2A91").is_positive());
        assert!(painted(&out, "附近设备 · 12AB34").is_positive());

        // Item 11: list heading is above the device list card
        let heading = painted(&out, "附近设备");
        assert!(painted(&out, "显示二维码").left() > heading.right());
        let first_peer = painted(&out, "附近设备 · 12AB34");
        assert!(heading.bottom() < first_peer.top());

        // Item 3 + Item 8: idle "关闭附近设备" uses Neutral border (#BFCBD2), not Danger
        let off_text = painted(&out, "关闭附近设备");
        let off_rect = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r)
                    if r.fill != egui::Color32::TRANSPARENT
                        && r.rect.contains(off_text.center())
                        && r.rect.width() < 260.0 =>
                {
                    Some(r.clone())
                }
                _ => None,
            })
            .expect("Turn off Nearby button rect");
        assert_eq!(off_rect.stroke.color, p.neutral_border());
        assert_eq!(off_rect.fill, p.hover);
    }

    // Item 3: when actively sharing on Nearby, "关闭附近设备" switches to Danger
    s.media_owner = Some(MediaOwner::Share);
    s.media.begin(MediaPhase::Sharing);
    let active_out = render(&ctx, &mut app, &s, egui::vec2(1040.0, 700.0), vec![]);
    let off_text = painted(&active_out, "关闭附近设备");
    let active_rect = active_out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if r.fill != egui::Color32::TRANSPARENT
                    && r.rect.contains(off_text.center())
                    && r.rect.width() < 260.0 =>
            {
                Some(r.clone())
            }
            _ => None,
        })
        .expect("active Turn off Nearby button rect");
    assert_eq!(active_rect.stroke.color, p.danger);

    // Item 13: collision expands colliding rows to full ID while non-colliding peer stays short
    s.media_owner = None;
    s.media.begin(MediaPhase::Idle);
    s.peers.insert(
        "bbbb0000007c2a91".into(),
        PeerSnapshot {
            capabilities: None,
            bandwidth: Default::default(),
            ordinal: 2,
            discovered: true,
            session: PeerSession::Connected,
        },
    );
    let col_out = render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    assert!(painted(&col_out, "空闲 · 00112233447c2a91").is_positive());
    assert!(painted(&col_out, "附近设备 · bbbb0000007c2a91").is_positive());
    assert!(painted(&col_out, "附近设备 · 12AB34").is_positive());

    // Details dialog still shows full unmodified peer ID
    app.detail_peer = Some("aaaa00000012ab34".into());
    for _ in 0..2 {
        render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    }
    let detail_out = render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    assert!(painted(&detail_out, "aaaa00000012ab34").is_positive());

    // Restarting Nearby updates the local card short ID cleanly
    app.detail_peer = None;
    s.local_peer_id = None;
    let off_id_out = render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    assert!(painted(&off_id_out, "空闲").is_positive());
    s.local_peer_id = Some("ffff00000099aa88".into());
    let restarted_out = render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    assert!(painted(&restarted_out, "空闲 · 99AA88").is_positive());
    assert!(painted(&restarted_out, "附近设备 · 7C2A91").is_positive());
}

#[test]
fn mac_relay_connected_status_bar_uses_soft_tint_in_light_and_dark() {
    for (dark, expected_fill) in [
        (false, egui::Color32::from_rgb(0xe8, 0xf7, 0xf7)),
        (true, egui::Color32::from_rgb(0x29, 0x3e, 0x3a)),
    ] {
        let (mut app, _commands) = app();
        app.locale = Locale::Chinese;
        app.page = Page::Relay;
        let mut s = snapshot(0);
        s.relay.lifecycle.begin(crate::relay::Phase::Connected);
        s.relay.server = "moqt://relay.example:4443".into();
        let ctx = egui::Context::default();
        install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        moqcast_ui::v2::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let size = egui::vec2(1040.0, 700.0);
        for _ in 0..2 {
            render(&ctx, &mut app, &s, size, vec![]);
        }
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let p = moqcast_ui::v2::Palette::new(dark);
        let status_pos = painted(&out, "已连接").center();
        assert!(painted(&out, "moqt://relay.example:4443").is_positive());
        let disconnect_rect = painted(&out, "断开");
        assert!(disconnect_rect.is_positive());
        assert!(
            out.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(r) if r.fill == expected_fill && r.rect.contains(status_pos))),
            "macOS connected status bar must fill {expected_fill:?} (dark={dark})"
        );
        // Item 24 B: idle connected Relay Disconnect uses red text + red border (Danger tone)
        let disconnect_text_color = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.job.text == "断开" => {
                    Some(t.galley.job.sections[0].format.color)
                }
                _ => None,
            })
            .expect("Disconnect text color");
        assert_eq!(disconnect_text_color, p.danger);
        assert!(
            out.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(r)
                    if r.fill == p.danger_soft
                        && r.stroke.color == p.danger
                        && r.rect.contains(disconnect_rect.center()))),
            "macOS idle Relay Disconnect must use danger fill and border (dark={dark})"
        );
    }

    // Item 24 B: idle click disconnects directly without confirmation
    let (mut app_idle, mut commands) = self::app();
    app_idle.locale = Locale::Chinese;
    app_idle.page = Page::Relay;
    let mut s = snapshot(0);
    s.relay.lifecycle.begin(crate::relay::Phase::Connected);
    s.relay.server = "moqt://relay.example:4443".into();
    let ctx = egui::Context::default();
    install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
    moqcast_ui::v2::install(&ctx);
    let size = egui::vec2(1040.0, 700.0);
    let out = render(&ctx, &mut app_idle, &s, size, vec![]);
    let pos = painted(&out, "断开").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app_idle,
            &s,
            size,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(commands(), "idle Relay Disconnect must disconnect directly");
    let after_idle = render(&ctx, &mut app_idle, &s, size, vec![]);
    assert!(
        !after_idle.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("停止并断开"))),
        "idle Relay Disconnect must not open confirmation modal"
    );

    // Item 25 A: active Relay watch Disconnect confirmation uses "停止并断开" / "Stop and disconnect"
    for (locale, expected_confirm, expected_body_part) in [
        (Locale::Chinese, "停止并断开", "这会停止当前 Relay 观看"),
        (
            Locale::English,
            "Stop and disconnect",
            "This stops Relay playback",
        ),
    ] {
        let (mut app_watch, mut commands) = self::app();
        app_watch.locale = locale;
        app_watch.page = Page::Relay;
        let mut s = snapshot(0);
        let gen_id = s.relay.lifecycle.begin(crate::relay::Phase::Connected);
        s.relay.server = "moqt://relay.example:4443".into();
        s.media_source = crate::runtime::MediaSource::Relay(crate::relay::Selection {
            generation: gen_id,
            path: "test/screen".into(),
            revision: 1,
        });
        s.media_owner = Some(MediaOwner::Watch);
        s.media.begin(MediaPhase::Watching);
        let ctx = egui::Context::default();
        install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        moqcast_ui::v2::install(&ctx);
        let out = render(&ctx, &mut app_watch, &s, size, vec![]);
        let disc_label = if locale == Locale::Chinese {
            "断开"
        } else {
            "Disconnect"
        };
        let pos = painted(&out, disc_label).center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut app_watch,
                &s,
                size,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(
            !commands(),
            "active watch Disconnect must open confirmation first"
        );
        for _ in 0..2 {
            render(&ctx, &mut app_watch, &s, size, vec![]);
        }
        let modal = render(&ctx, &mut app_watch, &s, size, vec![]);
        assert!(
            painted(&modal, expected_confirm).is_positive(),
            "watch disconnect modal must show {expected_confirm}"
        );
        assert!(
            modal.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if t.galley.job.text.contains(expected_body_part))),
            "watch disconnect modal must keep contextual watch explanation"
        );
    }
}

#[test]
fn mac_relay_draft_uses_single_form_card_and_right_aligned_audio_switch() {
    let (mut app, mut commands) = app();
    app.locale = Locale::Chinese;
    app.page = Page::RelayShare;
    app.capture_permission = CapturePermission::Allowed;
    app.relay_ui.prefix = "screen".into();
    let mut s = snapshot(0);
    s.relay.lifecycle.begin(crate::relay::Phase::Connected);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
    moqcast_ui::v2::install(&ctx);
    ctx.set_theme(egui::Theme::Light);
    let p = moqcast_ui::v2::Palette::new(false);
    let size = egui::vec2(1040.0, 760.0);
    for _ in 0..2 {
        render(&ctx, &mut app, &s, size, vec![]);
    }
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let prefix = painted(&out, "发布路径前缀");
    let source = painted(&out, "共享来源");
    let audio_label = painted(&out, "共享系统声音");
    let form_card = out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if r.fill == p.surface
                    && r.rect.contains(prefix.center())
                    && r.rect.contains(source.center())
                    && r.rect.contains(audio_label.center()) =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("macOS Relay draft must place prefix, source, and encoding/audio in one card");
    assert!(prefix.bottom() < source.top() && source.bottom() < audio_label.top());
    // Item 29 B: Relay prefix TextField right edge aligns flush with the separator right edge below it
    let prefix_val = painted(&out, "screen");
    let prefix_field_rect = out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if r.rect.contains(prefix_val.center())
                    && r.rect.height() >= 36.0
                    && r.rect.height() <= 52.0 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("macOS Relay prefix TextField rect");
    let expected_inner_right = form_card.right() - 16.0;
    assert!(
        (prefix_field_rect.right() - expected_inner_right).abs() <= 2.0,
        "prefix input right ({}) must align with form card inner right / separator ({expected_inner_right})",
        prefix_field_rect.right()
    );
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let sw = tree
        .nodes
        .iter()
        .map(|(_, node)| node)
        .find(|node| {
            node.role() == egui::accesskit::Role::CheckBox && node.label() == Some("共享系统声音")
        })
        .and_then(|node| node.bounds())
        .expect("macOS Relay system audio switch bounds");
    assert!((sw.x0 as f32) > audio_label.right());
    assert!((sw.x1 as f32) > form_card.center().x);

    // Item 21 B: Start sharing is right-aligned to the form right edge
    let start_label = painted(&out, "开始共享");
    let start_btn = out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if r.rect.contains(start_label.center()) && r.rect.width() < 260.0 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("Start sharing button rect");
    assert!((start_btn.right() - form_card.right()).abs() <= 2.0);

    // Item 23 A: disabled Start sharing shows next step ONLY on hover, hides on leave, never starts on click
    assert!(
        !out.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("请先选择共享来源"))),
        "disabled hint must not be persistently shown before hover"
    );
    let hover_run =
        |app: &mut MoqCastApp, snap: &AppSnapshot, time: f64, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |root| {
                    app.desktop_shell(root, snap);
                },
            );
            out.textures_delta.clear();
            out
        };
    let pos = start_btn.center();
    hover_run(&mut app, &s, 1.0, vec![egui::Event::PointerMoved(pos)]);
    hover_run(&mut app, &s, 2.0, vec![]);
    let hovered = hover_run(&mut app, &s, 2.05, vec![]);
    assert!(
        hovered.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("请先选择共享来源"))),
        "hovering disabled Start sharing must show missing-source hint"
    );
    for pressed in [true, false] {
        hover_run(
            &mut app,
            &s,
            2.1,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert!(
        !commands(),
        "clicking disabled Start sharing must not start"
    );
    let left = hover_run(
        &mut app,
        &s,
        2.5,
        vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
    );
    assert!(
        !left.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("请先选择共享来源"))),
        "leaving disabled Start sharing must dismiss tooltip"
    );

    // Item 22 B: enabled rest state uses soft cyan fill + accent text/border in light and dark themes
    app.picker_kind = capture_picker::Kind::Display;
    s.share_selection = Some(crate::publication::Selection::Display {
        display_id: 1,
        primary: true,
        label: "Display".into(),
    });
    for dark in [false, true] {
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let p = moqcast_ui::v2::Palette::new(dark);
        let base = if dark { 4.0 } else { 3.0 };
        hover_run(
            &mut app,
            &s,
            base,
            vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
        );
        let enabled_out = hover_run(
            &mut app,
            &s,
            base + 0.2,
            vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
        );
        let (btn_pos, btn_text_color) = enabled_out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.job.text == "开始共享" => Some((
                    t.galley.rect.translate(t.pos.to_vec2()).center(),
                    t.galley.job.sections[0].format.color,
                )),
                _ => None,
            })
            .expect("enabled Start sharing label");
        assert_eq!(btn_text_color, p.accent);
        assert!(
            enabled_out.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(r)
                    if r.fill == p.soft
                        && r.stroke.color == p.accent
                        && r.rect.contains(btn_pos))),
            "enabled Start sharing must use Primary soft fill and accent border (dark={dark})"
        );
    }
}

#[test]
fn watching_the_current_publication_dispatches_immediately_in_either_mode() {
    for developer_mode in [false, true] {
        let (mut app, mut commands) = app();
        let mut s = snapshot(1);
        app.developer_mode = developer_mode;
        let path = crate::contract::screen_path("peer-00");
        s.remote_screens.insert(
            path.clone(),
            crate::remote::ScreenView {
                revision: 1,
                peer_id: "peer-00".into(),
                availability: ScreenAvailability::Available,
            },
        );
        let stale = app
            .nearby_watch_intent(&s, "peer-00".into(), path.clone())
            .unwrap();
        s.remote_screens.get_mut(&path).unwrap().revision = 2;
        app.request_media(stale, &s);
        assert_eq!(app.page, Page::Nearby);
        assert!(!commands());

        let current = app.nearby_watch_intent(&s, "peer-00".into(), path).unwrap();
        app.request_media(current, &s);
        assert_eq!(app.page, Page::Watch);
        assert!(commands());
        assert!(!commands());
    }
}

#[test]
fn changing_the_send_limit_invalidates_the_old_share_request() {
    for page in [Page::ScreenShare, Page::RelayShare] {
        let (mut app, mut commands) = app();
        app.capture_permission = CapturePermission::Allowed;
        app.page = page;
        app.relay_ui.prefix = "screen".into();
        let mut s = snapshot(0);
        s.relay.lifecycle.begin(crate::relay::Phase::Connected);
        s.share_selection = Some(crate::publication::Selection::Display {
            display_id: 2,
            primary: true,
            label: "Test".into(),
        });
        let original = app.share_intent(&s).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        moqcast_ui::v2::install(&ctx);
        let size = egui::vec2(1040.0, 700.0);
        for choice in ["1080p", "720p"] {
            render(&ctx, &mut app, &s, size, vec![]);
            let out = render(&ctx, &mut app, &s, size, vec![]);
            let rect = painted(&out, choice);
            assert!(rect.is_positive());
            let pos = rect.center();
            for pressed in [true, false] {
                render(
                    &ctx,
                    &mut app,
                    &s,
                    size,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        }
        assert_eq!(
            app.format.video().limit,
            crate::video_format::ResolutionLimit::P720
        );
        app.request_media(original, &s);
        assert!(!commands());
        app.request_media(app.share_intent(&s).unwrap(), &s);
        assert!(commands());
    }
}

#[test]
fn sharing_a_valid_source_dispatches_immediately_in_either_mode() {
    for developer_mode in [false, true] {
        for page in [Page::ScreenShare, Page::RelayShare] {
            let (mut app, mut commands) = app();
            let mut s = snapshot(0);
            app.developer_mode = developer_mode;
            app.capture_permission = CapturePermission::Allowed;
            app.page = page;
            app.relay_ui.prefix = "fixture".into();
            s.relay.lifecycle.begin(crate::relay::Phase::Connected);
            assert!(app.share_intent(&s).is_none());
            s.share_selection = Some(crate::publication::Selection::Display {
                display_id: 2,
                primary: true,
                label: "Test".into(),
            });
            let intent = app.share_intent(&s).unwrap();
            let mut changed = s.clone();
            changed.share_system_audio = !s.share_system_audio;
            app.request_media(intent.clone(), &changed);
            assert!(!commands());
            if page == Page::RelayShare {
                let mut reconnected = s.clone();
                reconnected
                    .relay
                    .lifecycle
                    .begin(crate::relay::Phase::Connected);
                app.request_media(intent.clone(), &reconnected);
                assert!(!commands());
            }
            app.request_media(intent, &s);
            assert!(commands());
            assert!(!commands());
            assert_eq!(
                app.relay_ui.publish_pending.is_some(),
                page == Page::RelayShare
            );
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn slides_are_local_and_hidden_during_screen_sharing() {
    let (mut app, mut commands) = app();
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    let size = egui::vec2(680., 520.);
    let mut state = snapshot(0);
    let header = render(&ctx, &mut app, &state, size, vec![]);
    let pos = painted(&header, "Slides").center();
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            &state,
            size,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    assert_eq!(app.page, Page::Slides);
    let preview = render(&ctx, &mut app, &state, size, vec![]);
    assert!(painted(&preview, "Open PDF").is_positive());
    state.media_owner = Some(MediaOwner::Share);
    state.media.begin(MediaPhase::Sharing);
    let sharing = render(&ctx, &mut app, &state, size, vec![]);
    assert!(painted(&sharing, "Stop screen sharing before previewing a PDF.").is_positive());
    assert!(!commands());
}
