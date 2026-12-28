use super::*;
fn fixture() -> (MoqCastApp, tokio::sync::mpsc::Receiver<UserCommand>) {
    let (runtime, commands) = RuntimeHandle::isolated_for_ui_test();
    let diagnostics = moqcast_diagnostics::init(moqcast_diagnostics::Config::without_file(
        moqcast_diagnostics::BuildInfo::new("test"),
        "UI fixture",
    ));
    (
        MoqCastApp {
            page: Page::Nearby,
            format: Default::default(),
            relay_ui: Default::default(),
            selected_peer: None,
            settings_open: false,
            #[cfg(target_os = "linux")]
            invite: Default::default(),
            confirm_nearby_off: false,
            nearby_turn_off_pending: false,
            theme_preference: egui::ThemePreference::Light,
            locale: Locale::English,
            system_audio: false,
            selected_source: None,
            developer_mode: false,
            local_device_name: "LongLocalDeviceName中文".repeat(10),
            diagnostics: diagnostics::DiagnosticsUi::new(diagnostics.handle(), false),
            runtime,
            command_error: None,
            playback_texture: None,
            playback_identity: None,
            lower: Default::default(),
            player: player::LivePlayer::default(),
        },
        commands,
    )
}
fn render(
    ctx: &egui::Context,
    app: &mut MoqCastApp,
    s: &AppSnapshot,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |root| app.desktop_shell(root, s),
    );
    out.textures_delta.clear();
    out
}
fn painted(out: &egui::FullOutput, label: &str) -> egui::Rect {
    out.shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => Some(
                text.galley
                    .rect
                    .translate(text.pos.to_vec2())
                    .intersect(shape.clip_rect),
            ),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing label {label}"))
}
#[test]
fn page_matrix_preserves_primary_actions_and_log_export() {
    let (mut app, _commands) = fixture();
    let s = AppSnapshot {
        sources: SourceCatalog::Portal,
        ..Default::default()
    };
    for width in [680.0, 919.0, 920.0, 1440.0] {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            theme::configure(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let size = egui::vec2(width, 640.0);
            for page in [Page::Nearby, Page::ScreenShare, Page::Relay, Page::Watch] {
                app.page = page;
                app.settings_open = false;
                let out = render(&ctx, &mut app, &s, size, vec![]);
                let label = match page {
                    Page::Nearby => "Turn on Nearby",
                    Page::ScreenShare => "Turn on Nearby",
                    Page::Watch => app.locale.open_nearby(),
                    Page::Relay => "Connect",
                    Page::RelayShare => unreachable!(),
                };
                let rect = painted(&out, label);
                assert!(rect.is_positive() && rect.bottom() <= size.y);
            }
            app.page = Page::Nearby;
            app.settings_open = true;
            render(&ctx, &mut app, &s, size, vec![]);
            let out = render(&ctx, &mut app, &s, size, vec![]);
            assert!(painted(&out, app.locale.export_logs()).is_positive());
            assert!(!app.developer_mode);
        }
    }
}
#[test]
fn back_to_nearby_keeps_media_running() {
    let (mut app, mut commands) = fixture();
    let s = AppSnapshot {
        media: MediaState::PreparingView {
            path: crate::screen_path::for_peer("peer"),
        },
        ..Default::default()
    };
    app.page = Page::Watch;
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let size = egui::vec2(680.0, 640.0);
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let pos = painted(&out, "Nearby").center();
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
    assert_eq!(app.page, Page::Nearby);
    assert!(commands.try_recv().is_err());
}

#[test]
fn shutdown_snapshot_disables_nearby_toggle_and_reports_progress() {
    let (mut app, mut commands) = fixture();
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let size = egui::vec2(1040.0, 640.0);
    let s = AppSnapshot {
        discovery: DiscoveryState::Ready,
        local_peer_id: Some("local".into()),
        lan_stopping: true,
        ..Default::default()
    };
    let out = render(&ctx, &mut app, &s, size, vec![]);
    assert!(painted(&out, "Turning off Nearby").is_positive());
    let pos = painted(&out, "Turning off").center();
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
    assert!(commands.try_recv().is_err());
}

#[test]
fn nearby_identity_is_visible_without_opening_details() {
    let (mut app, _commands) = fixture();
    let mut snapshot = AppSnapshot::default();
    snapshot.peers.insert(
        "remote-peer".into(),
        PeerSnapshot {
            capabilities: None,
            bandwidth: Default::default(),
            name: "Remote device".into(),
            endpoints: vec![],
            fingerprint_pinned: true,
            dial_role: DialRole::Inbound,
            discovery: PeerDiscoveryState::Found,
            transport: TransportState::Waiting,
            screen: ScreenAvailability::Unavailable,
        },
    );
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let out = render(&ctx, &mut app, &snapshot, egui::vec2(1040.0, 640.0), vec![]);
    assert!(painted(&out, "Device ID: remote-peer").is_positive());
}

#[test]
fn rendering_after_nearby_off_does_not_restart_discovery() {
    let (mut app, mut commands) = fixture();
    app.send(UserCommand::StopDiscovery);
    assert!(matches!(
        commands.try_recv(),
        Ok(UserCommand::StopDiscovery)
    ));
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    for page in [Page::Nearby, Page::ScreenShare, Page::Nearby] {
        app.page = page;
        render(
            &ctx,
            &mut app,
            &AppSnapshot::default(),
            egui::vec2(1040.0, 640.0),
            vec![],
        );
    }
    while let Ok(command) = commands.try_recv() {
        assert!(!matches!(
            command,
            UserCommand::StartDiscovery | UserCommand::RetryDiscovery
        ));
    }
}

#[test]
fn nearby_highlights_only_playing_not_preparing_or_stopping() {
    for media in [
        MediaState::PreparingView {
            path: crate::screen_path::for_peer("peer"),
        },
        MediaState::Viewing {
            path: crate::screen_path::for_peer("peer"),
        },
        MediaState::StoppingView {
            path: crate::screen_path::for_peer("peer"),
        },
    ] {
        let (mut app, mut commands) = fixture();
        app.nearby_turn_off_pending = true;
        let mut s = AppSnapshot {
            media: media.clone(),
            local_peer_id: Some("local".into()),
            discovery: DiscoveryState::Ready,
            ..Default::default()
        };
        s.peers.insert(
            "peer".into(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                name: "Computer".into(),
                endpoints: vec![],
                fingerprint_pinned: true,
                dial_role: DialRole::Outbound,
                discovery: PeerDiscoveryState::Lost,
                transport: TransportState::Connected,
                screen: ScreenAvailability::Available,
            },
        );
        let ctx = egui::Context::default();
        theme::configure(&ctx);
        ctx.set_theme(egui::Theme::Light);
        let out = render(&ctx, &mut app, &s, egui::vec2(1040.0, 700.0), vec![]);
        let highlighted = out.shapes.iter().any(|shape| {
            matches!(&shape.shape,
            egui::Shape::Rect(rect) if rect.fill == moqcast_ui::v2::Palette::new(false).soft
                && rect.rect.width() > 400.0 && rect.rect.height() < 100.0)
        });
        assert_eq!(
            highlighted,
            matches!(media, MediaState::Viewing { .. }),
            "{media:?}"
        );
        let size = egui::vec2(1040.0, 700.0);
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let pos = painted(&out, "Return to player").center();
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
            commands.try_recv().is_err(),
            "return must not start or stop media"
        );
    }
}

#[test]
fn pending_nearby_off_disables_new_watch_before_runtime_acknowledges() {
    check_pending_off(Page::Nearby);
}

#[test]
fn pending_nearby_off_disables_new_share_before_runtime_acknowledges() {
    check_pending_off(Page::ScreenShare);
}

fn check_pending_off(page: Page) {
    for (pending, discovered, available) in [
        (false, true, true),
        (true, true, true),
        (false, false, true),
        (true, false, true),
        (false, false, false),
    ] {
        let (mut app, mut commands) = fixture();
        app.page = page;
        let mut s = AppSnapshot {
            local_peer_id: Some("local".into()),
            discovery: DiscoveryState::Ready,
            sources: SourceCatalog::Portal,
            ..Default::default()
        };
        s.peers.insert(
            "peer".into(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                name: "Computer".into(),
                endpoints: vec![],
                fingerprint_pinned: true,
                dial_role: DialRole::Outbound,
                discovery: if discovered {
                    PeerDiscoveryState::Found
                } else {
                    PeerDiscoveryState::Lost
                },
                transport: TransportState::Connected,
                screen: if available {
                    ScreenAvailability::Available
                } else {
                    ScreenAvailability::Withdrawn
                },
            },
        );
        s.update_remote_screen(crate::screen_path::for_peer("peer"), available);
        if pending {
            app.send(UserCommand::StopDiscovery);
            assert!(matches!(
                commands.try_recv(),
                Ok(UserCommand::StopDiscovery)
            ));
        }
        let ctx = egui::Context::default();
        theme::configure(&ctx);
        let size = egui::vec2(1040.0, 700.0);
        render(&ctx, &mut app, &s, size, vec![]);
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let label = if page == Page::Nearby {
            app.locale.watch()
        } else {
            "Start sharing"
        };
        let pos = painted(&out, label).center();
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
        assert_eq!(
            commands.try_recv().is_ok(),
            !pending && (page != Page::Nearby || available),
            "{page:?} pending={pending} discovered={discovered} available={available}"
        );
    }
}

#[test]
fn nearby_pending_intent_clears_after_cleanup_and_is_not_set_on_queue_failure() {
    let (mut app, mut commands) = fixture();
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let size = egui::vec2(1040.0, 700.0);
    let mut s = AppSnapshot {
        local_peer_id: Some("local".into()),
        discovery: DiscoveryState::Ready,
        ..Default::default()
    };
    app.send(UserCommand::StopDiscovery);
    assert!(matches!(
        commands.try_recv(),
        Ok(UserCommand::StopDiscovery)
    ));
    render(&ctx, &mut app, &s, size, vec![]);
    assert!(app.nearby_turn_off_pending);
    s.lan_stopping = true;
    s.local_peer_id = None;
    render(&ctx, &mut app, &s, size, vec![]);
    assert!(app.nearby_turn_off_pending);
    s.lan_stopping = false;
    s.discovery = DiscoveryState::Idle;
    render(&ctx, &mut app, &s, size, vec![]);
    assert!(!app.nearby_turn_off_pending);
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let pos = painted(&out, "Turn on Nearby").center();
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
    assert!(matches!(
        commands.try_recv(),
        Ok(UserCommand::StartDiscovery)
    ));
    drop(commands);
    app.send(UserCommand::StopDiscovery);
    assert!(app.command_error.is_some());
    assert!(!app.nearby_turn_off_pending);
}

#[test]
fn nearby_off_during_startup_waits_for_terminal_discovery_state() {
    let (mut app, mut commands) = fixture();
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let mut s = AppSnapshot {
        discovery: DiscoveryState::Scanning,
        ..Default::default()
    };
    app.send(UserCommand::StopDiscovery);
    assert!(matches!(
        commands.try_recv(),
        Ok(UserCommand::StopDiscovery)
    ));
    let size = egui::vec2(1040.0, 700.0);
    render(&ctx, &mut app, &s, size, vec![]);
    assert!(
        app.nearby_turn_off_pending,
        "startup without a local ID is not a shutdown acknowledgement"
    );
    s.lan_stopping = true;
    s.discovery = DiscoveryState::Idle;
    render(&ctx, &mut app, &s, size, vec![]);
    assert!(app.nearby_turn_off_pending);
    s.lan_stopping = false;
    s.discovery = DiscoveryState::Error;
    render(&ctx, &mut app, &s, size, vec![]);
    assert!(
        !app.nearby_turn_off_pending,
        "completed cleanup errors must not lock the retry action"
    );
}

#[test]
fn relay_share_status_waits_for_the_local_video_rendition() {
    let (mut app, _commands) = fixture();
    app.page = Page::RelayShare;
    let mut snapshot = AppSnapshot::default();
    let connection = snapshot
        .relay
        .lifecycle
        .begin(crate::relay::Phase::Connected);
    snapshot.route = crate::relay::MediaRoute::Publishing {
        connection,
        path: "test/fixture".into(),
    };
    let ctx = egui::Context::default();
    moqcast_ui::v2::install(&ctx);
    for (phase, visible) in [
        (MediaState::PreparingPublish, false),
        (MediaState::Publishing, true),
        (MediaState::StoppingPublish, false),
    ] {
        snapshot.media = phase;
        let out = render(&ctx, &mut app, &snapshot, egui::vec2(1040.0, 700.0), vec![]);
        let rendered=out.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text=="Sharing locally · Relay visibility unconfirmed"));
        assert_eq!(rendered, visible);
    }
}

#[test]
fn terminal_watch_returns_only_after_its_stop_is_queued() {
    let (mut app, mut commands) = fixture();
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let size = egui::vec2(1040.0, 700.0);
    let mut state = AppSnapshot::default();
    let connection = state.relay.lifecycle.begin(crate::relay::Phase::Connected);
    let route = crate::relay::MediaRoute::Watching(
        crate::relay::Selection {
            generation: connection,
            path: "fixture".into(),
            revision: 2,
        },
        7,
    );
    state.route = route.clone();
    state.view_generation = 7;
    state.prepare_view("fixture");
    state
        .end_view(crate::app::RemoteViewEnd::Withdrawn)
        .unwrap();
    app.page = Page::Watch;
    let output = render(&ctx, &mut app, &state, size, vec![]);
    painted(&output, "Playback ended");
    painted(&output, "This broadcast is no longer available.");
    let pos = painted(&output, "Stop and return").center();
    let click = |app: &mut MoqCastApp, state: &AppSnapshot, pos| {
        for pressed in [true, false] {
            render(
                &ctx,
                app,
                state,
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
    };
    while app
        .runtime
        .try_send(UserCommand::RefreshCaptureSources)
        .is_ok()
    {}
    click(&mut app, &state, pos);
    assert_eq!(app.page, Page::Watch);
    while commands.try_recv().is_ok() {}
    click(&mut app, &state, pos);
    assert_eq!(
        commands.try_recv().unwrap(),
        UserCommand::Relay(crate::relay::Command::Stop(route))
    );
    assert_eq!(app.page, Page::Relay);
    state.begin_stop_view().unwrap();
    state.finish_stop_view().unwrap();
    app.page = Page::Watch;
    let pos = painted(
        &render(&ctx, &mut app, &state, size, vec![]),
        "Back to Relay",
    )
    .center();
    click(&mut app, &state, pos);
    assert!(commands.try_recv().is_err());
    assert_eq!(app.page, Page::Relay);
}

#[test]
fn waiting_for_another_video_track_clears_the_uploaded_texture() {
    let (mut app, _commands) = fixture();
    let ctx = egui::Context::default();
    let mut state = AppSnapshot::default();
    state.prepare_view("fixture");
    state.view_generation = 7;
    state.finish_view().unwrap();
    let frame = crate::runtime::PlaybackFrame {
        #[cfg(target_os = "linux")]
        nearby: None,
        timestamp_us: None,
        identity: PlaybackFrameIdentity {
            view_generation: 7,
            decoder_generation: 1,
            sequence: 1,
        },
        width: 1,
        height: 1,
        rgba: vec![64, 64, 64, 255],
    };
    app.sync_playback_frame(&ctx, &state, Some(&frame));
    assert!(app.playback_texture.is_some());
    assert_eq!(app.playback_identity, Some(frame.identity));
    state.set_remote_video("fixture", Default::default());
    app.sync_playback_frame(&ctx, &state, None);
    assert!(app.playback_texture.is_none() && app.playback_identity.is_none());
}

#[test]
fn home_navigation_opens_the_relay_directory_and_preserves_the_selected_revision() {
    let (mut app, mut commands) = fixture();
    let mut state = AppSnapshot::default();
    let generation = state.relay.lifecycle.begin(crate::relay::Phase::Connected);
    state.relay.server = "relay.example".into();
    state.relay.entries.insert("screen/blue".into(), 9);
    state.relay.version = Some("internal-version".into());
    let ctx = egui::Context::default();
    let size = egui::vec2(680.0, 520.0);
    for label in ["Relay", "Watch"] {
        let out = render(&ctx, &mut app, &state, size, vec![]);
        let target = painted(&out, label);
        if label == "Relay" {
            assert!(
                target.bottom() <= 56.0,
                "transport switch belongs in the home header"
            );
        } else {
            assert_eq!(app.page, Page::Relay);
            assert!(painted(&out, "screen/blue").right() < target.left());
            assert!(painted(&out, "Connected").bottom() < painted(&out, "Shared broadcasts").top());
            assert!(!out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "internal-version")));
        }
        let pos = target.center();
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
    }
    assert!(
        matches!(commands.try_recv(), Ok(UserCommand::Relay(crate::relay::Command::Watch(s)))
        if s.generation == generation && s.path == "screen/blue" && s.revision == 9)
    );
}

#[test]
fn linux_player_information_shows_the_last_audio_row_above_the_toolbar() {
    let (mut app, _) = fixture();
    app.page = Page::Watch;
    let s = AppSnapshot {
        media: MediaState::Viewing {
            path: "screen/blue".into(),
        },
        remote_audio: RemoteAudioSnapshot {
            phase: RemoteAudioPhase::PcmSubmitted,
            codec: Some("Opus".into()),
            sample_rate: Some(48000),
            channels: Some(2),
            ..Default::default()
        },
        ..Default::default()
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let size = egui::vec2(680.0, 520.0);
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let bounds = out
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(_, n)| {
            (n.label() == Some("Playback information"))
                .then(|| n.bounds())
                .flatten()
        })
        .expect("accessible player information button");
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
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
    let out = render(&ctx, &mut app, &s, size, vec![]);
    let audio = painted(&out, "48 kHz · 2 channels");
    assert!(audio.is_positive() && audio.bottom() < size.y - 52.0);
}

#[test]
fn relay_publication_card_manages_and_stops_the_current_owner() {
    let (mut app, mut commands) = fixture();
    app.page = Page::Relay;
    let mut s = AppSnapshot::default();
    let connection = s.relay.lifecycle.begin(crate::relay::Phase::Connected);
    s.route = crate::relay::MediaRoute::Publishing {
        connection,
        path: "demo/scene-a".into(),
    };
    s.media = MediaState::Publishing;
    let ctx = egui::Context::default();
    let size = egui::vec2(680.0, 520.0);
    for label in ["Manage sharing", "Stop"] {
        app.page = Page::Relay;
        let out = render(&ctx, &mut app, &s, size, vec![]);
        let positions = out
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == label))
            .count();
        assert_eq!(positions, 1, "the local card owns {label}");
        let pos = painted(&out, label).center();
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
        if label == "Manage sharing" {
            assert_eq!(app.page, Page::RelayShare);
            assert!(
                commands.try_recv().is_err(),
                "opening a live publication must not refresh its source"
            );
        } else {
            assert_eq!(
                commands.try_recv().unwrap(),
                UserCommand::Relay(crate::relay::Command::Stop(s.route.clone()))
            );
        }
    }
}

#[test]
fn relay_watch_directory_keeps_stop_and_has_one_return_for_the_current_owner() {
    for listed_revision in [Some(4), None, Some(5)] {
        let (mut app, mut commands) = fixture();
        let mut snapshot = AppSnapshot::default();
        let connection = snapshot
            .relay
            .lifecycle
            .begin(crate::relay::Phase::Connected);
        let selection = crate::relay::Selection {
            generation: connection,
            path: "screen/blue".into(),
            revision: 4,
        };
        snapshot.view_generation = 7;
        snapshot.route =
            crate::relay::MediaRoute::Watching(selection.clone(), snapshot.view_generation);
        let listed = listed_revision == Some(selection.revision);
        snapshot.media = if listed {
            MediaState::Viewing {
                path: selection.path.clone(),
            }
        } else {
            MediaState::EndedView {
                path: selection.path.clone(),
                reason: RemoteViewEnd::Withdrawn,
            }
        };
        if let Some(revision) = listed_revision {
            snapshot
                .relay
                .entries
                .insert(selection.path.clone(), revision);
        }
        let ctx = egui::Context::default();
        let size = egui::vec2(1040.0, 700.0);
        for label in ["Return to player", "Stop"] {
            app.page = Page::Relay;
            let out = render(&ctx, &mut app, &snapshot, size, vec![]);
            let count = out
                .shapes
                .iter()
                .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == label))
                .count();
            assert_eq!(count, 1, "{label} for listed revision {listed_revision:?}");
            let pos = painted(&out, label).center();
            let in_directory = pos.y > painted(&out, "Shared broadcasts").bottom();
            assert_eq!(in_directory, label == "Return to player" && listed);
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
            if label == "Return to player" {
                assert_eq!(app.page, Page::Watch);
            } else {
                assert_eq!(app.page, Page::Relay);
                assert_eq!(
                    commands.try_recv().unwrap(),
                    UserCommand::Relay(crate::relay::Command::Stop(snapshot.route.clone()))
                );
            }
            assert!(commands.try_recv().is_err());
        }
    }
}

#[test]
fn linux_nearby_idle_neutral_heading_above_card_no_local_heading_and_short_ids() {
    let (mut app, _commands) = fixture();
    app.locale = Locale::Chinese;
    app.local_device_name = "这台设备".into();
    let mut s = AppSnapshot {
        discovery: DiscoveryState::Ready,
        local_peer_id: Some("00112233447c2a91".into()),
        ..Default::default()
    };
    // Peer without friendly name (name == id, as produced by mDNS discovery)
    s.peers.insert(
        "aaaa00000012ab34".into(),
        PeerSnapshot {
            capabilities: None,
            bandwidth: Default::default(),
            name: "aaaa00000012ab34".into(),
            endpoints: vec![],
            fingerprint_pinned: true,
            dial_role: DialRole::Inbound,
            discovery: PeerDiscoveryState::Found,
            transport: TransportState::Connected,
            screen: ScreenAvailability::Available,
        },
    );
    // Peer with friendly name: must keep short ID visible even in narrow viewport
    s.peers.insert(
        "cccc00000099ff00".into(),
        PeerSnapshot {
            capabilities: None,
            bandwidth: Default::default(),
            name: "会议室电脑".into(),
            endpoints: vec![],
            fingerprint_pinned: true,
            dial_role: DialRole::Inbound,
            discovery: PeerDiscoveryState::Found,
            transport: TransportState::Waiting,
            screen: ScreenAvailability::Unavailable,
        },
    );
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    ctx.set_theme(egui::Theme::Light);
    let p = moqcast_ui::v2::Palette::new(false);

    let idle = app.locale.media_idle();
    for size in [egui::vec2(1040.0, 700.0), egui::vec2(680.0, 520.0)] {
        let out = render(&ctx, &mut app, &s, size, vec![]);
        assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text == "本机")));
        assert!(painted(&out, &format!("{idle} · 7C2A91")).is_positive());
        assert!(painted(&out, "附近设备 · 12AB34").is_positive());
        assert!(painted(&out, "会议室电脑").is_positive());
        if size.x < 920.0 {
            assert!(
                out.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Text(t) if t.galley.job.text.contains("99FF00"))),
                "narrow Linux row with friendly name must preserve short ID"
            );
        } else {
            assert!(painted(&out, "设备 ID: 99FF00").is_positive());
        }

        // Item 11: heading above list card
        let heading = painted(&out, "附近设备");
        #[cfg(target_os = "linux")]
        assert!(painted(&out, "显示二维码").left() > heading.right());
        let peer = painted(&out, "附近设备 · 12AB34");
        let card = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r) if r.fill == p.surface && r.rect.contains(peer.center()) => {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Nearby list card");
        assert!(heading.bottom() <= card.top());

        // Item 3: idle "关闭附近设备" uses Neutral border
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
            .expect("Turn off Nearby rect");
        assert_eq!(off_rect.stroke.color, p.neutral_border());
    }

    // Item 3: active Nearby sharing switches "关闭附近设备" to Danger
    s.media = MediaState::Publishing;
    let sharing_out = render(&ctx, &mut app, &s, egui::vec2(1040.0, 700.0), vec![]);
    let off_text = painted(&sharing_out, "关闭附近设备");
    let sharing_rect = sharing_out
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
        .expect("active Turn off Nearby rect");
    assert_eq!(sharing_rect.stroke.color, p.danger);
    s.media = MediaState::Idle;

    // Collision expands colliding local + peer rows to full ID while keeping others short
    s.peers.insert(
        "bbbb0000007c2a91".into(),
        PeerSnapshot {
            capabilities: None,
            bandwidth: Default::default(),
            name: "bbbb0000007c2a91".into(),
            endpoints: vec![],
            fingerprint_pinned: true,
            dial_role: DialRole::Inbound,
            discovery: PeerDiscoveryState::Found,
            transport: TransportState::Connected,
            screen: ScreenAvailability::Unavailable,
        },
    );
    let col = render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    assert!(painted(&col, &format!("{idle} · 00112233447c2a91")).is_positive());
    assert!(painted(&col, "附近设备 · bbbb0000007c2a91").is_positive());
    assert!(painted(&col, "附近设备 · 12AB34").is_positive());

    // Details dialog provides the full unmodified ID
    app.selected_peer = Some("aaaa00000012ab34".into());
    for _ in 0..2 {
        render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    }
    let details = render(&ctx, &mut app, &s, egui::vec2(680.0, 520.0), vec![]);
    assert!(painted(&details, "aaaa00000012ab34").is_positive());
}

#[test]
#[cfg(target_os = "linux")]
fn nearby_format_hint_uses_current_receivers_and_follows_peer_loss() {
    use mdns_avcaps::{Capabilities, VideoCodec};
    let _ = crate::nearby_media::local();
    let (mut app, mut commands) = fixture();
    app.page = Page::ScreenShare;
    app.locale = Locale::Chinese;
    let mut state = AppSnapshot {
        sources: SourceCatalog::Portal,
        local_peer_id: Some("local".into()),
        discovery: DiscoveryState::Ready,
        ..Default::default()
    };
    state.upsert_peer(DiscoveredPeer {
        id: "peer".into(),
        name: "peer".into(),
        endpoints: vec![],
        fingerprint_pinned: true,
        dial_role: DialRole::Outbound,
    });
    state.peers.get_mut("peer").unwrap().capabilities =
        Some(Capabilities::new().send_video([VideoCodec::H264]));
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let size = egui::vec2(1040.0, 700.0);
    let out = render(&ctx, &mut app, &state, size, vec![]);
    assert!(painted(&out, "1 台接收格式未知").is_positive());
    state.peers.get_mut("peer").unwrap().capabilities =
        Some(Capabilities::new().recv_video([VideoCodec::H264]));
    let out = render(&ctx, &mut app, &state, size, vec![]);
    let hint = "H.264（1 台附近设备声明可接收）";
    assert!(painted(&out, hint).is_positive());
    state.mark_peer_lost("peer");
    let out = render(&ctx, &mut app, &state, size, vec![]);
    assert!(!out.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(t) if t.galley.job.text == hint)));
    assert!(!app.format.needs_save());
    assert!(commands.try_recv().is_err());
}

#[test]
fn relay_publish_command_uses_the_selected_resolution() {
    let (mut app, mut commands) = fixture();
    app.page = Page::RelayShare;
    app.relay_ui.prefix = "screen".into();
    let mut state = AppSnapshot {
        sources: SourceCatalog::Portal,
        ..Default::default()
    };
    state.relay.lifecycle.begin(crate::relay::Phase::Connected);
    let ctx = egui::Context::default();
    theme::configure(&ctx);
    let size = egui::vec2(1040.0, 760.0);
    for label in ["1080p", "720p", "Start sharing"] {
        let output = render(&ctx, &mut app, &state, size, vec![]);
        let rect = painted(&output, label);
        assert!(rect.is_positive(), "{label} should be visible");
        let pos = rect.center();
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
    }
    let UserCommand::StartRelayShare { video, .. } = commands.try_recv().unwrap() else {
        panic!("expected a Relay share");
    };
    assert_eq!(video.limit, crate::video_format::ResolutionLimit::P720);
}

#[test]
fn linux_relay_draft_uses_single_form_card_and_right_aligned_audio_switch() {
    let (mut app, mut commands) = fixture();
    app.page = Page::RelayShare;
    app.locale = Locale::English;
    app.relay_ui.prefix = "screen".into();
    let mut s = AppSnapshot {
        sources: SourceCatalog::Portal,
        ..Default::default()
    };
    s.relay.lifecycle.begin(crate::relay::Phase::Connected);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    theme::configure(&ctx);
    let size = egui::vec2(1040.0, 760.0);
    let run_at = |app: &mut MoqCastApp, snap: &AppSnapshot, time: f64, events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(time),
                events,
                ..Default::default()
            },
            |root| app.desktop_shell(root, snap),
        );
        out.textures_delta.clear();
        out
    };
    ctx.set_theme(egui::Theme::Light);
    let p = moqcast_ui::v2::Palette::new(false);
    let out = run_at(&mut app, &s, 0.0, vec![]);

    let prefix = painted(&out, "Publication prefix");
    let source = painted(&out, "Share source");
    let audio_label = painted(&out, app.locale.system_audio());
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
        .expect("Linux Relay draft must place prefix, source, and encoding/audio in one card");
    assert!(prefix.bottom() < source.top() && source.bottom() < audio_label.top());

    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let sw = tree
        .nodes
        .iter()
        .map(|(_, node)| node)
        .find(|node| {
            node.role() == egui::accesskit::Role::CheckBox
                && node.label() == Some(app.locale.system_audio())
        })
        .and_then(|node| node.bounds())
        .expect("Linux Relay system audio switch bounds");
    assert!((sw.x0 as f32) > audio_label.right());
    assert!((sw.x1 as f32) > form_card.center().x);

    // Item 21 B: Start sharing right-aligned to the form right edge
    let start_label = painted(&out, "Start sharing");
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

    // Item 22 B: enabled rest state uses soft cyan fill + accent text/border in light & dark
    for dark in [false, true] {
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let p = moqcast_ui::v2::Palette::new(dark);
        let base = if dark { 0.6 } else { 0.2 };
        run_at(
            &mut app,
            &s,
            base,
            vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
        );
        let themed = run_at(
            &mut app,
            &s,
            base + 0.2,
            vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
        );
        let (btn_pos, btn_text_color) = themed
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Start sharing" => Some((
                    t.galley.rect.translate(t.pos.to_vec2()).center(),
                    t.galley.job.sections[0].format.color,
                )),
                _ => None,
            })
            .expect("enabled Start sharing label");
        assert_eq!(btn_text_color, p.accent);
        assert!(
            themed.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Rect(r)
                    if r.fill == p.soft
                        && r.stroke.color == p.accent
                        && r.rect.contains(btn_pos))),
            "enabled Start sharing must use Primary soft fill and accent border (dark={dark})"
        );
    }

    // Item 23 A: when no source is selected, hint appears only on hover and click never starts
    ctx.set_theme(egui::Theme::Light);
    s.sources = SourceCatalog::Ready(vec![]);
    app.selected_source = None;
    let disabled_out = run_at(
        &mut app,
        &s,
        1.0,
        vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
    );
    assert!(
        !disabled_out
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("Select a sharing source first"))),
        "disabled hint must not be shown before hover"
    );
    let pos = start_btn.center();
    run_at(&mut app, &s, 1.2, vec![egui::Event::PointerMoved(pos)]);
    run_at(&mut app, &s, 2.2, vec![]);
    let hovered = run_at(&mut app, &s, 2.25, vec![]);
    assert!(
        hovered.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("Select a sharing source first"))),
        "hovering disabled Start sharing must display missing-source hint"
    );
    for pressed in [true, false] {
        run_at(
            &mut app,
            &s,
            2.3,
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
        commands.try_recv().is_err(),
        "clicking disabled Start sharing must not start"
    );
    let left = run_at(
        &mut app,
        &s,
        2.8,
        vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
    );
    assert!(
        !left.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(t) if t.galley.job.text.contains("Select a sharing source first"))),
        "leaving disabled Start sharing must dismiss tooltip"
    );
}

#[test]
fn settings_codec_entry_opens_sharing_preferences_in_both_modes() {
    for developer in [false, true] {
        let (mut app, mut commands) = fixture();
        app.settings_open = true;
        app.developer_mode = developer;
        let state = AppSnapshot::default();
        let ctx = egui::Context::default();
        theme::configure(&ctx);
        let size = egui::vec2(1040.0, 800.0);
        render(&ctx, &mut app, &state, size, vec![]);
        let out = render(&ctx, &mut app, &state, size, vec![]);
        let pos = painted(&out, "Video codecs").center();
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
        assert!(app.format.detail_open());
        render(&ctx, &mut app, &state, size, vec![]);
        let out = render(&ctx, &mut app, &state, size, vec![]);
        assert!(painted(&out, "Default sharing format").is_positive());
        assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.job.text == "Run check"
        )));
        assert!(commands.try_recv().is_err());
    }
}
