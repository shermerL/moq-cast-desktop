//! Device actions derived from the runtime's independent discovery and media state.
use super::super::{AppSnapshot, Locale, MediaState, PeerSnapshot};
use eframe::egui;
use moqcast_ui::v2::{self, Palette, StatusTone};

pub(in crate::app) enum NearbyAction {
    #[cfg(target_os = "linux")]
    Invite,
    Details(String),
    Watch(String),
}
fn owns_playback(snapshot: &AppSnapshot, id: &str) -> bool {
    if snapshot.route.is_relay() {
        return false;
    }
    match &snapshot.media {
        MediaState::PreparingView { path }
        | MediaState::Viewing { path }
        | MediaState::StoppingView { path } => *path == crate::screen_path::for_peer(id),
        _ => false,
    }
}
fn can_watch(snapshot: &AppSnapshot, id: &str) -> bool {
    snapshot.can_watch(&crate::screen_path::for_peer(id))
}
pub(in crate::app) fn peer_status(
    snapshot: &AppSnapshot,
    id: &str,
    peer: &PeerSnapshot,
    locale: Locale,
) -> (StatusTone, &'static str) {
    if owns_playback(snapshot, id) {
        return match snapshot.media {
            MediaState::PreparingView { .. } => (StatusTone::Busy, locale.preparing_view()),
            MediaState::StoppingView { .. } => (StatusTone::Busy, locale.stopping_view()),
            _ => (StatusTone::Active, locale.viewing_screen()),
        };
    }
    use moqcast_lan_state::Status;
    let status = peer.facts().status();
    let tone = match status {
        Status::Available | Status::Connected => StatusTone::Active,
        Status::Connecting => StatusTone::Busy,
        Status::Failed | Status::Rejected => StatusTone::Error,
        _ => StatusTone::Neutral,
    };
    (tone, status.label(locale == Locale::Chinese))
}

pub(in crate::app) fn show(
    ui: &mut egui::Ui,
    locale: Locale,
    snapshot: &AppSnapshot,
    display_ids: &v2::NearbyDisplayIds,
    compact: bool,
    stopping: bool,
) -> Option<NearbyAction> {
    let p = Palette::for_ui(ui);
    let mut result = None;
    let visible_peers: Vec<(&String, &PeerSnapshot)> = snapshot
        .peers
        .iter()
        .filter(|(_, peer)| peer.facts().visible())
        .collect();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(locale.nearby())
                .size(16.0)
                .variation(b"wght", 600.0),
        );
        ui.label(
            egui::RichText::new(visible_peers.len().to_string())
                .size(12.0)
                .color(p.muted),
        );
        #[cfg(target_os = "linux")]
        if snapshot.invite_id(stopping).is_some() && v2::qr_button(ui, locale == Locale::Chinese) {
            result = Some(NearbyAction::Invite);
        }
    });
    ui.add_space(12.0);
    p.card()
        .inner_margin(v2::NearbyList::margin(compact))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical()
                .id_salt("v2-nearby-list")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if visible_peers.is_empty() {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            let (_, rect) = ui.allocate_space(egui::vec2(32.0, 32.0));
                            v2::monitor(ui, rect, p.muted);
                            let label = if snapshot.discovery.is_active() {
                                locale.no_devices()
                            } else {
                                locale.text(
                                    "发现同一网络的设备",
                                    "Discover devices on the same network",
                                )
                            };
                            ui.label(egui::RichText::new(label).color(p.muted));
                        });
                        ui.add_space(24.0);
                    }
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mut rows = v2::NearbyList::default();
                    for (id, peer) in visible_peers {
                        let current = owns_playback(snapshot, id);
                        let (tone, status) = peer_status(snapshot, id, peer, locale);
                        let has_friendly_name = !peer.name.trim().is_empty() && peer.name != *id;
                        let code = display_ids.code(id);
                        let name = if has_friendly_name {
                            peer.name.clone()
                        } else {
                            display_ids.fallback_peer_name(id, locale == Locale::Chinese)
                        };
                        let subtitle = format!("{}: {code}", locale.text("设备 ID", "Device ID"));
                        let row_status = if compact && has_friendly_name && !code.is_empty() {
                            format!("{status} · {code}")
                        } else {
                            status.to_owned()
                        };
                        let response = rows.row(
                            ui,
                            v2::NearbyRow {
                                id: egui::Id::new(("v2-peer", id)),
                                name: &name,
                                subtitle: &subtitle,
                                status: &row_status,
                                tone,
                                current: current
                                    && matches!(snapshot.media, MediaState::Viewing { .. }),
                                watch_label: locale.watch(),
                                watch_enabled: !stopping && can_watch(snapshot, id),
                                details_label: locale.device_details(),
                                compact,
                            },
                        );
                        if response.details {
                            result = Some(NearbyAction::Details(id.clone()));
                        }
                        if response.watch {
                            result = Some(NearbyAction::Watch(id.clone()));
                        }
                    }
                });
        });
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        DialRole, DiscoveryState, PeerDiscoveryState, ScreenAvailability, TransportState,
    };

    fn peer() -> PeerSnapshot {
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
        }
    }

    #[test]
    fn discovery_loss_keeps_valid_route_watchable_until_shutdown() {
        let p = peer();
        let mut s = AppSnapshot {
            local_peer_id: Some("local".into()),
            discovery: DiscoveryState::Ready,
            ..Default::default()
        };
        s.peers.insert("peer".into(), p.clone());
        s.update_remote_screen(crate::screen_path::for_peer("peer"), true);
        assert!(can_watch(&s, "peer"));
        assert_eq!(peer_status(&s, "peer", &p, Locale::English).1, "Available");
        s.lan_stopping = true;
        assert!(!can_watch(&s, "peer"));
        s.lan_stopping = false;
        s.media = MediaState::Publishing;
        assert!(!can_watch(&s, "peer"));
    }

    #[test]
    fn unrelated_inbound_does_not_enable_watch_without_a_route() {
        let mut s = AppSnapshot {
            local_peer_id: Some("local".into()),
            discovery: DiscoveryState::Ready,
            inbound_session_count: 1,
            ..Default::default()
        };
        s.peers.insert("peer".into(), peer());
        assert!(!can_watch(&s, "peer"));
    }

    #[test]
    fn preparing_is_not_reported_as_playing_and_return_does_not_restart() {
        let p = peer();
        let s = AppSnapshot {
            media: MediaState::PreparingView {
                path: crate::screen_path::for_peer("peer"),
            },
            ..Default::default()
        };
        assert!(owns_playback(&s, "peer"));
        assert!(!owns_playback(&s, "other"));
        assert_eq!(
            peer_status(&s, "peer", &p, Locale::English).1,
            Locale::English.preparing_view()
        );
        assert!(!can_watch(&s, "peer"));
    }
}
