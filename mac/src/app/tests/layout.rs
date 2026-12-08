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
        format: Default::default(),
        relay_ui: relay::Ui::default(),
        locale: Locale::English,
        developer_mode: false,
        diagnostics: diagnostics::DiagnosticsUi::new(diagnostics.handle(), false),
        detail_peer: None,
        settings_open: false,
        theme_preference: egui::ThemePreference::Light,
        command_error: false,
        confirm_turn_off_nearby: false,
        nearby_action_pending: None,
        runtime,
        system_lifecycle: None,
        player: player::Player::default(),
        video: None,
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
    assert!(painted(&output, "Nearby device 40").is_positive());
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
        egui::epaint::Shape::Circle(circle) if circle.fill == egui::Color32::from_rgb(0x40,0xa6,0x6d))),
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
            moq_video::Surface::I420(
                moq_video::I420::new(moq_video::Size::new(2, 2), vec![128; 6]).unwrap(),
            ),
            moq_tokio::moq_net::Timestamp::ZERO,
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
