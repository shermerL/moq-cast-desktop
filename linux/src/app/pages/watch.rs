//! Remote screen playback page.

use eframe::egui;
use moqcast_ui::{PlayerFrameSample, v2};

use super::super::player::{LivePlayer, PlayerAction, PlayerMode, PlayerPlayback};
use super::super::{AppSnapshot, Locale, MediaState, UserCommand};

pub(in crate::app) enum WatchAction {
    Quality(v2::WatchQuality),
    Command(UserCommand),
    Return { stop: bool },
}

pub(in crate::app) fn show(
    ui: &mut egui::Ui,
    locale: Locale,
    snapshot: &AppSnapshot,
    frame: Option<PlayerFrameSample>,
    playback: Option<&egui::TextureHandle>,
    stats: &moqcast_playback_stats::PlaybackStats,
    player: &mut LivePlayer,
) -> Option<WatchAction> {
    match &snapshot.media {
        MediaState::PreparingView { path } => player
            .show(
                ui,
                locale,
                PlayerPlayback {
                    generation: snapshot.view_generation,
                    frame,
                    stats,
                    video: &snapshot.remote_video,
                },
                PlayerMode::Preparing {
                    device: device_name(snapshot, path, locale),
                    audio: &snapshot.remote_audio,
                },
                playback,
            )
            .map(|action| player_action(action, snapshot.view_generation)),
        MediaState::Viewing { path } | MediaState::StoppingView { path } => player
            .show(
                ui,
                locale,
                PlayerPlayback {
                    generation: snapshot.view_generation,
                    frame,
                    stats,
                    video: &snapshot.remote_video,
                },
                PlayerMode::Viewing {
                    device: device_name(snapshot, path, locale),
                    stopping: matches!(snapshot.media, MediaState::StoppingView { .. }),
                    audio: &snapshot.remote_audio,
                },
                playback,
            )
            .map(|action| player_action(action, snapshot.view_generation)),
        _ => {
            let failed = snapshot.watch_error.is_some();
            let owns_watch = matches!(
                snapshot.media,
                MediaState::FailedView { .. } | MediaState::EndedView { .. }
            );
            let unsupported = crate::app::media_diagnostics::incompatible_watch(
                snapshot.watch_error.as_deref(),
                locale == Locale::Chinese,
                snapshot.route.is_relay(),
            );
            v2::canvas_message(
                ui,
                v2::CanvasMessage {
                    title: if let Some((ref title, _)) = unsupported {
                        title
                    } else if failed {
                        locale.text("播放失败", "Playback failed")
                    } else {
                        locale.text("播放已结束", "Playback ended")
                    },
                    detail: if unsupported.is_some() {
                        ""
                    } else if failed {
                        crate::app::media_diagnostics::watch_failure_detail(
                            snapshot.watch_error.as_deref(),
                            locale == Locale::Chinese,
                            player.developer_mode,
                        )
                    } else if matches!(
                        snapshot.media,
                        MediaState::EndedView {
                            reason: crate::app::RemoteViewEnd::Withdrawn,
                            ..
                        }
                    ) {
                        locale.text(
                            "当前共享已不可用。",
                            "This broadcast is no longer available.",
                        )
                    } else {
                        ""
                    },
                    action: if let Some((_, action)) = unsupported {
                        action
                    } else if owns_watch {
                        locale.text("停止并返回", "Stop and return")
                    } else if snapshot.route.is_relay() {
                        locale.text("返回 Relay", "Back to Relay")
                    } else {
                        locale.open_nearby()
                    },
                },
            )
            .clicked()
            .then_some(WatchAction::Return { stop: owns_watch })
        }
    }
}

fn player_action(action: PlayerAction, generation: u64) -> WatchAction {
    WatchAction::Command(match action {
        PlayerAction::Quality(action) => return WatchAction::Quality(action),
        PlayerAction::StopWatching => UserCommand::StopWatching { generation },
        PlayerAction::SetVolume {
            generation,
            percent,
        } => UserCommand::SetPlaybackVolume {
            generation,
            percent,
        },
    })
}

pub(in crate::app) fn device_name<'a>(
    snapshot: &'a AppSnapshot,
    path: &str,
    locale: Locale,
) -> &'a str {
    if let crate::relay::MediaRoute::Watching(selection, _) = &snapshot.route {
        return &selection.path;
    }
    snapshot
        .peers
        .iter()
        .find(|(peer_id, _)| crate::screen_path::for_peer(peer_id) == path)
        .map(|(_, peer)| peer.name.as_str())
        .unwrap_or_else(|| locale.nearby_device())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        DialRole, PeerDiscoveryState, PeerSnapshot, ScreenAvailability, TransportState,
    };

    #[test]
    fn player_device_name_uses_public_device_copy_instead_of_the_screen_path() {
        let mut snapshot = AppSnapshot::default();
        snapshot.peers.insert(
            "peer-a".to_owned(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                name: "Office display".to_owned(),
                endpoints: Vec::new(),
                fingerprint_pinned: true,
                dial_role: DialRole::Outbound,
                discovery: PeerDiscoveryState::Found,
                transport: TransportState::Connected,
                screen: ScreenAvailability::Available,
            },
        );

        assert_eq!(
            device_name(
                &snapshot,
                &crate::screen_path::for_peer("peer-a"),
                Locale::English
            ),
            "Office display"
        );
        assert_eq!(
            device_name(&snapshot, "unknown", Locale::English),
            "Nearby device"
        );
    }
}
