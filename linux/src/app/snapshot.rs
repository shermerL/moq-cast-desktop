//! Immutable UI snapshots and guarded lifecycle transitions.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::screen_path;

/// Local discovery lifecycle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DiscoveryState {
    /// Discovery is not running.
    #[default]
    Idle,
    /// The runtime is browsing for LAN peers.
    Scanning,
    /// Discovery is active and one or more peers are available.
    Ready,
    /// Discovery is active but no peers are currently available.
    Empty,
    /// Discovery could not remain active.
    Error,
}

impl DiscoveryState {
    /// Whether an mDNS browser and listener should still be running.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Scanning | Self::Ready | Self::Empty)
    }
}

/// Whether a peer is currently present in mDNS.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PeerDiscoveryState {
    /// The peer is currently advertised.
    Found,
    /// The advertisement was withdrawn while transport or media state may remain active.
    #[default]
    Lost,
}

/// Transport lifecycle for one discovered peer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TransportState {
    /// No exact outbound session is currently available.
    #[default]
    Waiting,
    /// The deterministic outbound session is being established.
    Connecting,
    /// The peer has an established outbound session.
    Connected,
    /// The most recent outbound connection attempt ended.
    Failed,
}

/// Deterministic connection direction for one discovered peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialRole {
    /// This desktop owns the exact outbound session and can report its state.
    Outbound,
    /// The remote peer is expected to dial; any inbound session remains unattributed.
    Inbound,
}

/// Availability of a peer's screen broadcast.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ScreenAvailability {
    /// No screen announcement has been observed.
    #[default]
    Unavailable,
    /// A remote screen broadcast is currently announced.
    Available,
    /// A previously announced screen broadcast was withdrawn.
    Withdrawn,
}

/// Source-side evidence that an accepted watch has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteViewEnd {
    CatalogEof,
    Withdrawn,
}

/// Screen media lifecycle. Publishing and viewing share this single state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MediaState {
    /// No local publication or remote playback exists.
    #[default]
    Idle,
    /// Portal selection or encoder setup is in progress.
    PreparingPublish,
    /// Encoded local frames are being published.
    Publishing,
    /// Local capture and encoding are stopping.
    StoppingPublish,
    /// A remote screen subscription is being prepared.
    PreparingView { path: String },
    /// One remote screen is being viewed.
    Viewing { path: String },
    /// A remote source ended cleanly or withdrew. The watch still owns the return action.
    EndedView { path: String, reason: RemoteViewEnd },
    /// Playback resources have failed; the user still owns the recovery action.
    FailedView { path: String },
    /// The remote screen subscription is stopping.
    StoppingView { path: String },
}

/// Remote audio progress for the active screen viewer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RemoteAudioPhase {
    /// No remote viewer owns audio resources.
    #[default]
    Idle,
    /// The viewer is waiting for an audio catalog decision.
    Pending,
    /// The current catalog has no supported local audio rendition.
    NoAudio,
    /// A supported local audio track has been selected.
    TrackSelected,
    /// The decoder produced PCM for the selected track.
    PcmDecoded,
    /// A PCM submission call returned successfully.
    PcmSubmitted,
    /// Remote audio failed while video playback remained active.
    Failed,
}

/// Latest remote audio status for the active screen viewer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteAudioSnapshot {
    /// Current audio pipeline phase.
    pub phase: RemoteAudioPhase,
    /// Selected track name, when one exists.
    pub track: Option<String>,
    /// Selected codec string, when one exists.
    pub codec: Option<String>,
    /// Decoded sample rate in samples per second.
    pub sample_rate: Option<u32>,
    /// Decoded channel count.
    pub channels: Option<u32>,
    /// Most recent audio-only failure.
    pub last_error: Option<String>,
}

/// Latest remote video decoder selection for the active screen viewer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteVideoSnapshot {
    /// Codec of the currently selected video track.
    pub codec: Option<String>,
    /// Backend that owns the current video decoder.
    pub decoder: Option<String>,
}

/// Discovery details used to update one peer row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredPeer {
    /// Peer identifier for the current discovery generation.
    pub id: String,
    /// Human-readable peer label.
    pub name: String,
    /// Resolved candidate endpoints in dial order.
    pub endpoints: Vec<String>,
    /// Whether outbound TLS will pin an advertised certificate fingerprint.
    pub fingerprint_pinned: bool,
    /// Deterministic dial direction derived from the active mDNS discovery.
    pub dial_role: DialRole,
}

/// Combined discovery, transport, and screen state for one known peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerSnapshot {
    pub(crate) capabilities: Option<mdns_avcaps::Capabilities>,
    pub(crate) bandwidth: moqcast_lan_state::bandwidth::View,
    /// Human-readable peer label.
    pub name: String,
    /// Resolved candidate endpoints in dial order.
    pub endpoints: Vec<String>,
    /// Whether outbound TLS will pin an advertised certificate fingerprint.
    pub fingerprint_pinned: bool,
    /// Which side owns dialing for this peer id pair.
    pub dial_role: DialRole,
    /// Current mDNS availability.
    pub discovery: PeerDiscoveryState,
    /// Exact outbound transport state, when this side owns dialing.
    pub transport: TransportState,
    /// Current remote screen availability.
    pub screen: ScreenAvailability,
}

impl PeerSnapshot {
    /// Shared device projection; anonymous inbound sessions never imply peer attribution.
    pub fn facts(&self) -> moqcast_lan_state::Peer {
        use moqcast_lan_state::Connection;
        let connection = if self.dial_role != DialRole::Outbound {
            Connection::Unknown
        } else {
            match self.transport {
                TransportState::Waiting => Connection::Unknown,
                TransportState::Connecting => Connection::Connecting,
                TransportState::Connected => Connection::Connected,
                TransportState::Failed => Connection::Failed,
            }
        };
        moqcast_lan_state::Peer {
            discovered: self.discovery == PeerDiscoveryState::Found,
            connection,
            available: self.screen == ScreenAvailability::Available,
        }
    }
}

/// One remote screen path retained across announcement withdrawal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteScreenSnapshot {
    /// Identity of the announcement, including another publication at the same path.
    pub(crate) revision: u64,
    /// Peer id encoded in the screen broadcast path.
    pub peer_id: String,
    /// Current announcement state.
    pub availability: ScreenAvailability,
}

/// The latest runtime state consumed by the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppSnapshot {
    /// Current manual connection and its remote directory.
    pub relay: crate::relay::Snapshot,
    /// Transport and identity of the last admitted media operation.
    pub route: crate::relay::MediaRoute,
    /// Current discovery lifecycle.
    pub discovery: DiscoveryState,
    /// Local shutdown blocks new commands independently of discovery results.
    pub lan_stopping: bool,
    /// Current local mDNS peer id, when services are active.
    pub local_peer_id: Option<String>,
    /// Currently discovered or connected peers keyed by the current mDNS id.
    pub peers: BTreeMap<String, PeerSnapshot>,
    /// Authorized inbound sessions whose remote mDNS identity is unavailable.
    pub inbound_session_count: usize,
    /// Remote screen directory keyed by complete broadcast path.
    pub remote_screens: BTreeMap<String, RemoteScreenSnapshot>,
    /// Current screen media lifecycle.
    pub media: MediaState,
    /// Capture sources available in the current desktop session.
    pub sources: super::SourceCatalog,
    /// Generation of the current or most recently started remote playback.
    pub view_generation: u64,
    /// Terminal error for the latest watch, retained until the next watch begins.
    pub watch_error: Option<String>,
    /// Generation and cause of the latest encoder-open failure.
    pub failed_encoder: Option<crate::video_format::FailedEncoder>,
    /// Current publication lost its audio source while video continues.
    pub publish_audio_error: Option<String>,
    /// Remote audio progress for the current viewer.
    pub remote_audio: RemoteAudioSnapshot,
    /// Remote video decoder metadata for the current viewer.
    pub remote_video: RemoteVideoSnapshot,
    /// Most recent user-facing runtime failure.
    pub last_error: Option<String>,
}

/// A rejected lifecycle transition.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum StateError {
    /// New media operations require an active local LAN owner.
    #[error("nearby services are not ready for new media")]
    LanNotReady,
    /// Another publication or playback already owns the screen media slot.
    #[error("screen media is already active")]
    MediaAlreadyActive,
    /// The selected remote screen is not currently available.
    #[error("the selected remote screen is not available")]
    ScreenNotAvailable,
    /// No active local publication can be stopped.
    #[error("screen publishing is not active")]
    PublishNotActive,
    /// The current local publication is already stopping.
    #[error("screen publishing is already stopping")]
    PublishAlreadyStopping,
    /// No active remote screen playback can be stopped.
    #[error("remote screen playback is not active")]
    ViewNotActive,
    /// A completion event arrived for the wrong lifecycle phase.
    #[error("the lifecycle completion does not match the current state")]
    UnexpectedCompletion,
}

impl AppSnapshot {
    /// Admission is tied to the local LAN owner, not to a global peer count.
    pub fn access(&self) -> moqcast_lan_state::Access {
        moqcast_lan_state::Access {
            ready: self.local_peer_id.is_some()
                && !self.lan_stopping
                && self.discovery != DiscoveryState::Idle,
            media_idle: self.media == MediaState::Idle,
        }
    }
    /// Watch an existing directory route even when its advertisement disappeared.
    pub fn can_watch(&self, path: &str) -> bool {
        self.access().watch(
            self.remote_screens
                .get(path)
                .is_some_and(|screen| screen.availability == ScreenAvailability::Available),
        )
    }

    /// Begin discovery without changing established mesh or media state.
    pub fn start_discovery(&mut self) {
        self.discovery = DiscoveryState::Scanning;
        self.last_error = None;
    }

    /// Stop discovery while retaining rows backed by active transport or media state.
    pub fn stop_discovery(&mut self) {
        self.discovery = DiscoveryState::Idle;
        self.mark_all_peers_lost();
    }

    /// Mark the initial browse window complete when nothing was found.
    pub fn finish_initial_scan(&mut self) {
        if self.discovery == DiscoveryState::Scanning {
            self.discovery = if self.has_found_peers() {
                DiscoveryState::Ready
            } else {
                DiscoveryState::Empty
            };
        }
    }

    /// Insert or refresh one discovered peer without replacing transport state.
    pub fn upsert_peer(&mut self, peer: DiscoveredPeer) {
        let screen = self
            .remote_screens
            .get(&screen_path::for_peer(&peer.id))
            .map_or(ScreenAvailability::Unavailable, |screen| {
                screen.availability.clone()
            });
        self.peers
            .entry(peer.id)
            .and_modify(|current| {
                current.name.clone_from(&peer.name);
                current.endpoints.clone_from(&peer.endpoints);
                current.fingerprint_pinned = peer.fingerprint_pinned;
                current.dial_role.clone_from(&peer.dial_role);
                current.discovery = PeerDiscoveryState::Found;
                current.screen.clone_from(&screen);
            })
            .or_insert_with(|| PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                name: peer.name,
                endpoints: peer.endpoints,
                fingerprint_pinned: peer.fingerprint_pinned,
                dial_role: peer.dial_role,
                discovery: PeerDiscoveryState::Found,
                transport: TransportState::Waiting,
                screen,
            });
        if self.discovery.is_active() {
            self.discovery = DiscoveryState::Ready;
        }
    }

    /// Mark one peer absent without discarding active transport or screen state.
    pub fn mark_peer_lost(&mut self, peer_id: &str) {
        if let Some(peer) = self.peers.get_mut(peer_id) {
            peer.discovery = PeerDiscoveryState::Lost;
            peer.capabilities = None;
            peer.endpoints.clear();
        }
        self.prune_inactive_peer(peer_id);
        if self.discovery.is_active() && !self.has_found_peers() {
            self.discovery = DiscoveryState::Empty;
        }
    }

    /// Record that discovery stopped unexpectedly.
    pub fn fail_discovery(&mut self, error: impl Into<String>) {
        self.discovery = DiscoveryState::Error;
        self.mark_all_peers_lost();
        self.last_error = Some(error.into());
    }

    /// Update one exact outbound transport without affecting other peers.
    pub fn set_transport(&mut self, peer_id: &str, transport: TransportState) {
        if let Some(peer) = self.peers.get_mut(peer_id) {
            if transport != TransportState::Connected {
                peer.bandwidth = Default::default();
            }
            peer.transport = transport;
        }
        self.prune_inactive_peer(peer_id);
    }

    /// Update the aggregate count of authorized inbound sessions.
    pub fn set_inbound_session_count(&mut self, count: usize) {
        self.inbound_session_count = count;
        self.prune_inactive_peers();
    }

    /// Apply one remote screen announcement or withdrawal.
    pub fn update_remote_screen(&mut self, path: String, available: bool) -> bool {
        self.update_remote_announcement(path, available, false)
    }

    pub(crate) fn update_remote_announcement(
        &mut self,
        path: String,
        available: bool,
        replaced: bool,
    ) -> bool {
        let Some(peer_id) = screen_path::peer_id(&path).map(str::to_owned) else {
            return false;
        };
        if self.local_peer_id.as_deref() == Some(peer_id.as_str()) {
            return false;
        }

        let availability = if available {
            ScreenAvailability::Available
        } else {
            ScreenAvailability::Withdrawn
        };
        if !replaced
            && self.remote_screens.get(&path).is_some_and(|screen| {
                screen.peer_id == peer_id && screen.availability == availability
            })
        {
            return false;
        }
        self.remote_screens.insert(
            path.clone(),
            RemoteScreenSnapshot {
                revision: moqcast_lan_state::next_announcement_revision(),
                peer_id: peer_id.clone(),
                availability: availability.clone(),
            },
        );
        if available {
            // A route can arrive after Lost; it is not proof of discovery or peer identity.
            self.peers
                .entry(peer_id.clone())
                .or_insert_with(|| PeerSnapshot {
                    capabilities: None,
                    bandwidth: Default::default(),
                    name: peer_id.clone(),
                    endpoints: Vec::new(),
                    fingerprint_pinned: false,
                    dial_role: DialRole::Inbound,
                    discovery: PeerDiscoveryState::Lost,
                    transport: TransportState::Waiting,
                    screen: availability.clone(),
                });
        }
        let peer_exists = if let Some(peer) = self.peers.get_mut(&peer_id) {
            peer.screen = availability;
            true
        } else {
            false
        };
        if peer_exists {
            self.prune_inactive_peer(&peer_id);
        }
        true
    }

    /// Begin preparing a local screen publication.
    pub fn begin_publish(&mut self) -> Result<(), StateError> {
        if !self.access().ready {
            return Err(StateError::LanNotReady);
        }
        if !self.access().publish() {
            return Err(StateError::MediaAlreadyActive);
        }
        self.media = MediaState::PreparingPublish;
        self.last_error = None;
        Ok(())
    }

    /// Mark the prepared local publication as active.
    pub fn finish_publish(&mut self) -> Result<(), StateError> {
        if self.media != MediaState::PreparingPublish {
            return Err(StateError::UnexpectedCompletion);
        }
        self.media = MediaState::Publishing;
        Ok(())
    }

    /// Return a failed local publication to idle.
    pub fn fail_publish(&mut self, error: impl Into<String>) -> Result<(), StateError> {
        if !matches!(
            self.media,
            MediaState::PreparingPublish | MediaState::Publishing
        ) {
            return Err(StateError::UnexpectedCompletion);
        }
        self.media = MediaState::Idle;
        self.last_error = Some(error.into());
        Ok(())
    }

    /// Return a completed local publication to idle.
    pub fn end_publish(&mut self) -> Result<(), StateError> {
        if !matches!(
            self.media,
            MediaState::Publishing | MediaState::PreparingPublish
        ) {
            return Err(StateError::UnexpectedCompletion);
        }
        self.media = MediaState::Idle;
        Ok(())
    }

    /// Begin stopping an active local screen publication.
    pub fn begin_stop_publish(&mut self) -> Result<(), StateError> {
        match self.media {
            MediaState::Publishing | MediaState::PreparingPublish => {
                self.media = MediaState::StoppingPublish;
                Ok(())
            }
            MediaState::StoppingPublish => Err(StateError::PublishAlreadyStopping),
            _ => Err(StateError::PublishNotActive),
        }
    }

    /// Finish stopping a local screen publication.
    pub fn finish_stop_publish(&mut self) -> Result<(), StateError> {
        if self.media != MediaState::StoppingPublish {
            return Err(StateError::UnexpectedCompletion);
        }
        self.media = MediaState::Idle;
        Ok(())
    }

    /// Reserve the media slot for one currently announced remote screen.
    pub fn begin_view(&mut self, path: &str) -> Result<(), StateError> {
        if !self.access().ready {
            return Err(StateError::LanNotReady);
        }
        if self.media != MediaState::Idle {
            return Err(StateError::MediaAlreadyActive);
        }
        if !self.can_watch(path) {
            return Err(StateError::ScreenNotAvailable);
        }
        self.route = crate::relay::MediaRoute::Nearby;
        self.prepare_view(path);
        Ok(())
    }

    pub(crate) fn prepare_view(&mut self, path: &str) {
        self.media = MediaState::PreparingView {
            path: path.to_owned(),
        };
        self.remote_audio = RemoteAudioSnapshot {
            phase: RemoteAudioPhase::Pending,
            ..RemoteAudioSnapshot::default()
        };
        self.remote_video = RemoteVideoSnapshot::default();
        self.watch_error = None;
        self.last_error = None;
    }

    /// Update audio state for the current remote screen without affecting video.
    pub fn set_remote_audio(&mut self, path: &str, audio: RemoteAudioSnapshot) -> bool {
        let current = match &self.media {
            MediaState::PreparingView { path } | MediaState::Viewing { path } => path,
            _ => return false,
        };
        if current != path {
            return false;
        }
        self.remote_audio = audio;
        true
    }

    /// Update video decoder metadata for the current remote screen.
    pub fn set_remote_video(&mut self, path: &str, video: RemoteVideoSnapshot) -> bool {
        let current = match &self.media {
            MediaState::PreparingView { path } | MediaState::Viewing { path } => path,
            _ => return false,
        };
        if current != path {
            return false;
        }
        if video.decoder.is_none() && matches!(self.media, MediaState::Viewing { .. }) {
            self.media = MediaState::PreparingView {
                path: path.to_owned(),
            };
        }
        self.remote_video = video;
        true
    }

    /// Mark a prepared remote playback as active.
    pub fn finish_view(&mut self) -> Result<(), StateError> {
        let MediaState::PreparingView { path } = &self.media else {
            return Err(StateError::UnexpectedCompletion);
        };
        self.media = MediaState::Viewing { path: path.clone() };
        Ok(())
    }

    /// Keep the watch slot and source until the viewer acknowledges the terminal state.
    pub fn fail_view(&mut self, error: impl Into<String>) -> Result<(), StateError> {
        let (MediaState::PreparingView { path } | MediaState::Viewing { path }) = &self.media
        else {
            return Err(StateError::UnexpectedCompletion);
        };
        self.media = MediaState::FailedView { path: path.clone() };
        self.remote_audio = RemoteAudioSnapshot::default();
        self.remote_video = RemoteVideoSnapshot::default();
        let error = error.into();
        self.watch_error = Some(error.clone());
        self.last_error = Some(error);
        Ok(())
    }

    /// Keep the watch route reserved after EOF or withdrawal, until explicit return.
    pub fn end_view(&mut self, reason: RemoteViewEnd) -> Result<(), StateError> {
        let (MediaState::PreparingView { path } | MediaState::Viewing { path }) = &self.media
        else {
            return Err(StateError::UnexpectedCompletion);
        };
        self.media = MediaState::EndedView {
            path: path.clone(),
            reason,
        };
        self.remote_audio = RemoteAudioSnapshot::default();
        self.remote_video = RemoteVideoSnapshot::default();
        self.watch_error = None;
        Ok(())
    }

    /// Begin stopping the current remote playback.
    pub fn begin_stop_view(&mut self) -> Result<(), StateError> {
        let path = match &self.media {
            MediaState::PreparingView { path }
            | MediaState::Viewing { path }
            | MediaState::FailedView { path }
            | MediaState::EndedView { path, .. } => path.clone(),
            _ => return Err(StateError::ViewNotActive),
        };
        self.media = MediaState::StoppingView { path };
        Ok(())
    }

    /// Finish stopping the current remote playback.
    pub fn finish_stop_view(&mut self) -> Result<(), StateError> {
        if !matches!(self.media, MediaState::StoppingView { .. }) {
            return Err(StateError::UnexpectedCompletion);
        }
        self.media = MediaState::Idle;
        self.remote_audio = RemoteAudioSnapshot::default();
        self.remote_video = RemoteVideoSnapshot::default();
        Ok(())
    }

    fn has_found_peers(&self) -> bool {
        self.peers
            .values()
            .any(|peer| peer.discovery == PeerDiscoveryState::Found)
    }

    fn mark_all_peers_lost(&mut self) {
        for peer in self.peers.values_mut() {
            peer.discovery = PeerDiscoveryState::Lost;
            peer.capabilities = None;
            peer.endpoints.clear();
        }
        self.prune_inactive_peers();
    }

    fn prune_inactive_peer(&mut self, peer_id: &str) {
        let keep = self.peers.get(peer_id).is_some_and(peer_remains_visible);
        if keep {
            return;
        }

        self.peers.remove(peer_id);
        self.remote_screens
            .retain(|_, screen| screen.peer_id != peer_id);
    }

    fn prune_inactive_peers(&mut self) {
        self.peers.retain(|_, peer| peer_remains_visible(peer));
        self.remote_screens
            .retain(|_, screen| self.peers.contains_key(&screen.peer_id));
    }
}

fn peer_remains_visible(peer: &PeerSnapshot) -> bool {
    peer.facts().visible()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_policy_watch_uses_route_and_owner_not_global_connection_count() {
        let mut snapshot = AppSnapshot::default();
        snapshot.start_discovery();
        snapshot.local_peer_id = Some("local".into());
        let path = "moqcast.screen/peer";
        snapshot.update_remote_screen(path.into(), true);
        assert_eq!(snapshot.inbound_session_count, 0);
        assert!(snapshot.can_watch(path));
        assert!(snapshot.access().publish());
        snapshot.lan_stopping = true;
        assert!(!snapshot.can_watch(path));
        assert_eq!(snapshot.begin_view(path), Err(StateError::LanNotReady));
        assert_eq!(snapshot.begin_publish(), Err(StateError::LanNotReady));
        snapshot.lan_stopping = false;
        snapshot.stop_discovery();
        snapshot.inbound_session_count = 5;
        assert!(!snapshot.can_watch(path));
    }

    #[test]
    fn nearby_contract_unrelated_inbound_does_not_retain_lost_or_withdrawn_peers() {
        for available in [false, true] {
            let mut snapshot = AppSnapshot {
                local_peer_id: Some("local".into()),
                ..Default::default()
            };
            snapshot.start_discovery();
            snapshot.upsert_peer(DiscoveredPeer {
                id: "peer".into(),
                name: "peer".into(),
                endpoints: vec![],
                fingerprint_pinned: true,
                dial_role: DialRole::Inbound,
            });
            snapshot.set_inbound_session_count(1);
            if available {
                snapshot.update_remote_screen("moqcast.screen/peer".into(), true);
            }
            snapshot.mark_peer_lost("peer");
            if available {
                assert!(snapshot.peers.contains_key("peer"));
                assert!(snapshot.begin_view("moqcast.screen/peer").is_ok());
                snapshot.update_remote_screen("moqcast.screen/peer".into(), false);
            }
            assert!(!snapshot.peers.contains_key("peer"));
            assert_eq!(snapshot.inbound_session_count, 1);
        }
    }

    #[test]
    fn nearby_contract_route_arriving_after_lost_restores_watch_without_claiming_identity() {
        let mut snapshot = AppSnapshot {
            local_peer_id: Some("local".into()),
            ..Default::default()
        };
        snapshot.start_discovery();
        snapshot.upsert_peer(DiscoveredPeer {
            id: "peer".into(),
            name: "peer".into(),
            endpoints: vec![],
            fingerprint_pinned: true,
            dial_role: DialRole::Inbound,
        });
        snapshot.set_inbound_session_count(1);
        snapshot.mark_peer_lost("peer");
        snapshot.update_remote_screen("moqcast.screen/peer".into(), true);
        assert!(snapshot.begin_view("moqcast.screen/peer").is_ok());
        assert_eq!(snapshot.peers["peer"].discovery, PeerDiscoveryState::Lost);
        assert_eq!(snapshot.peers["peer"].transport, TransportState::Waiting);
    }

    #[test]
    fn remote_audio_updates_only_the_active_view_path() {
        let mut snapshot = AppSnapshot {
            media: MediaState::Viewing {
                path: "moqcast.screen/current".into(),
            },
            ..AppSnapshot::default()
        };
        let submitted = RemoteAudioSnapshot {
            phase: RemoteAudioPhase::PcmSubmitted,
            ..RemoteAudioSnapshot::default()
        };

        assert!(!snapshot.set_remote_audio("moqcast.screen/old", submitted.clone()));
        assert_eq!(snapshot.remote_audio.phase, RemoteAudioPhase::Idle);
        assert!(snapshot.set_remote_audio("moqcast.screen/current", submitted));
        assert_eq!(snapshot.remote_audio.phase, RemoteAudioPhase::PcmSubmitted);
    }

    #[test]
    fn remote_video_updates_only_the_active_view_path() {
        let mut snapshot = AppSnapshot {
            media: MediaState::Viewing {
                path: "moqcast.screen/current".into(),
            },
            ..AppSnapshot::default()
        };
        let submitted = RemoteVideoSnapshot {
            codec: Some("avc1.640028".into()),
            decoder: Some("vaapi".into()),
        };

        assert!(!snapshot.set_remote_video("moqcast.screen/old", submitted.clone()));
        assert_eq!(snapshot.remote_video, RemoteVideoSnapshot::default());
        assert!(snapshot.set_remote_video("moqcast.screen/current", submitted.clone()));
        assert_eq!(snapshot.remote_video, submitted);
    }

    #[test]
    fn stopping_view_resets_remote_audio_state() {
        let mut snapshot = AppSnapshot {
            media: MediaState::StoppingView {
                path: "moqcast.screen/current".into(),
            },
            remote_audio: RemoteAudioSnapshot {
                phase: RemoteAudioPhase::PcmSubmitted,
                ..RemoteAudioSnapshot::default()
            },
            remote_video: RemoteVideoSnapshot {
                codec: Some("avc1.640028".into()),
                decoder: Some("vaapi".into()),
            },
            ..AppSnapshot::default()
        };

        snapshot.finish_stop_view().expect("view stops");

        assert_eq!(snapshot.media, MediaState::Idle);
        assert_eq!(snapshot.remote_audio, RemoteAudioSnapshot::default());
        assert_eq!(snapshot.remote_video, RemoteVideoSnapshot::default());
    }
}
