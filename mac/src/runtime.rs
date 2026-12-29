//! Generation-guarded application lifecycle owned outside the UI thread.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use moqcast_diagnostics::media::WatchSource;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::network::{self, Event as NetworkEvent, PeerSession};
use crate::playback::{self, Event as PlaybackEvent, Frame as PlaybackFrame};
use crate::publication::{self, Event as PublicationEvent, Selection as ShareSelection};
use crate::relay;
use crate::remote::{ScreenAvailability, ScreenView};

const COMMAND_CAPACITY: usize = 32;
const PLAYBACK_EVENT_CAPACITY: usize = 8;

include!("../../shared/relay/lifecycle.rs");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RuntimePhase {
    #[default]
    Starting,
    Ready,
    Suspended,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CapabilityPhase {
    #[default]
    Unavailable,
    Available,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DiscoveryPhase {
    #[default]
    Starting,
    Scanning,
    Ready,
    Empty,
    Failed,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SessionPhase {
    #[default]
    Starting,
    Listening,
    Failed,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MediaPhase {
    #[default]
    Idle,
    PreparingWatch,
    Watching,
    WatchEnded(WatchEnd),
    PreparingShare,
    Sharing,
    Stopping,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchEnd {
    CatalogEnded,
    Withdrawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaOwner {
    Watch,
    Share,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum MediaSource {
    #[default]
    Nearby,
    Relay(relay::Selection),
    RelayShare(Generation),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ShareAudioPhase {
    #[default]
    Off,
    Preparing,
    Included,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NearbyIssue {
    LocalNetworkUnavailable,
    DirectConnectionsUnavailable,
    DiscoveryStopped,
    ListenerStopped,
    ServicesStopped,
    ShutdownFailed,
    DeviceRejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerSnapshot {
    pub(crate) capabilities: Option<mdns_avcaps::Capabilities>,
    pub(crate) bandwidth: moqcast_lan_state::bandwidth::View,
    pub(crate) ordinal: u64,
    pub(crate) discovered: bool,
    pub(crate) session: PeerSession,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AppSnapshot {
    pub(crate) runtime: Lifecycle<RuntimePhase>,
    pub(crate) discovery: Lifecycle<DiscoveryPhase>,
    pub(crate) session: Lifecycle<SessionPhase>,
    pub(crate) media: Lifecycle<MediaPhase>,
    pub(crate) capture: Lifecycle<CapabilityPhase>,
    pub(crate) decoder: Lifecycle<CapabilityPhase>,
    pub(crate) local_device_name: Option<String>,
    pub(crate) local_peer_id: Option<String>,
    pub(crate) peers: BTreeMap<String, PeerSnapshot>,
    pub(crate) remote_screens: BTreeMap<String, ScreenView>,
    pub(crate) inbound_sessions: usize,
    pub(crate) nearby_stopping: bool,
    pub(crate) nearby_issue: Option<NearbyIssue>,
    pub(crate) relay: relay::Snapshot,
    pub(crate) media_source: MediaSource,
    pub(crate) media_peer: Option<String>,
    pub(crate) media_path: Option<String>,
    pub(crate) media_owner: Option<MediaOwner>,
    #[cfg(all(feature = "app", target_arch = "aarch64"))]
    pub(crate) presenting: bool,
    #[cfg(all(feature = "app", target_arch = "aarch64"))]
    pub(crate) slides: Option<playback::SlidePages>,
    pub(crate) share_selection: Option<ShareSelection>,
    pub(crate) failed_encoder: Option<crate::video_format::FailedEncoder>,
    pub(crate) share_system_audio: bool,
    pub(crate) share_audio: ShareAudioPhase,
    pub(crate) share_audio_error: Option<String>,
    pub(crate) watch_audio: playback::AudioSnapshot,
    pub(crate) media_decoder: Option<String>,
    pub(crate) media_video_codec: Option<String>,
    pub(crate) media_width: Option<u32>,
    pub(crate) media_height: Option<u32>,
    pub(crate) media_error: Option<String>,
}

impl Default for AppSnapshot {
    fn default() -> Self {
        Self {
            runtime: Lifecycle::new(RuntimePhase::Starting),
            discovery: Lifecycle::new(DiscoveryPhase::Starting),
            session: Lifecycle::new(SessionPhase::Starting),
            media: Lifecycle::new(MediaPhase::Idle),
            capture: Lifecycle::new(CapabilityPhase::Available),
            decoder: Lifecycle::new(CapabilityPhase::Available),
            local_device_name: local_device_name(),
            local_peer_id: None,
            peers: BTreeMap::new(),
            remote_screens: BTreeMap::new(),
            inbound_sessions: 0,
            nearby_stopping: false,
            nearby_issue: None,
            relay: relay::Snapshot::default(),
            media_source: MediaSource::Nearby,
            media_peer: None,
            media_path: None,
            media_owner: None,
            #[cfg(all(feature = "app", target_arch = "aarch64"))]
            presenting: false,
            #[cfg(all(feature = "app", target_arch = "aarch64"))]
            slides: None,
            share_selection: None,
            failed_encoder: None,
            share_system_audio: false,
            share_audio: ShareAudioPhase::Off,
            share_audio_error: None,
            watch_audio: playback::AudioSnapshot::default(),
            media_decoder: None,
            media_video_codec: None,
            media_width: None,
            media_height: None,
            media_error: None,
        }
    }
}

impl AppSnapshot {
    pub(crate) fn can_watch_relay(&self, selection: &relay::Selection) -> bool {
        self.runtime.phase() == RuntimePhase::Ready
            && self.media.phase() == MediaPhase::Idle
            && self.relay.contains(selection)
    }

    pub(crate) fn relay_media(&self) -> bool {
        self.media_owner.is_some() && !matches!(self.media_source, MediaSource::Nearby)
    }

    pub(crate) fn access(&self) -> moqcast_lan_state::Access {
        moqcast_lan_state::Access {
            ready: self.session.phase() == SessionPhase::Listening && !self.nearby_stopping,
            media_idle: self.media.phase() == MediaPhase::Idle,
        }
    }

    pub(crate) fn can_watch(&self, peer: &str, path: &str) -> bool {
        let available = self.peers.contains_key(peer)
            && path == crate::contract::screen_path(peer)
            && self.remote_screens.get(path).is_some_and(|screen| {
                screen.peer_id == peer && screen.availability == ScreenAvailability::Available
            });
        self.access().watch(available)
    }

    fn begin_watch(&mut self, peer: &str, path: &str) -> Option<Generation> {
        if self.media.phase() != MediaPhase::Idle {
            return None;
        }
        let generation = self.media.begin(MediaPhase::PreparingWatch);
        self.media_owner = Some(MediaOwner::Watch);
        self.media_source = MediaSource::Nearby;
        self.media_peer = Some(peer.to_owned());
        self.media_path = Some(path.to_owned());
        self.media_decoder = None;
        self.media_video_codec = None;
        self.media_width = None;
        self.media_height = None;
        self.media_error = None;
        self.watch_audio = playback::AudioSnapshot::default();
        Some(generation)
    }

    fn playback_started(
        &mut self,
        generation: Generation,
        decoder: String,
        width: u32,
        height: u32,
    ) -> bool {
        if self.media_owner != Some(MediaOwner::Watch)
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingWatch | MediaPhase::Watching
            )
            || !self.media.apply(generation, MediaPhase::Watching)
        {
            return false;
        }
        self.media_decoder = Some(decoder);
        self.media_width = Some(width);
        self.media_height = Some(height);
        true
    }

    fn playback_video_changed(
        &mut self,
        generation: Generation,
        decoder: String,
        codec: String,
        width: u32,
        height: u32,
    ) -> bool {
        if self.media_owner != Some(MediaOwner::Watch)
            || self.media.generation() != generation
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingWatch | MediaPhase::Watching
            )
        {
            return false;
        }
        self.media_decoder = Some(decoder);
        self.media_video_codec = Some(codec);
        self.media_width = Some(width);
        self.media_height = Some(height);
        true
    }

    fn playback_ended(&mut self, generation: Generation, result: Result<WatchEnd, String>) -> bool {
        if self.media_owner != Some(MediaOwner::Watch)
            || self.media.generation() != generation
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingWatch | MediaPhase::Watching
            )
        {
            return false;
        }
        let phase = match &result {
            Ok(end) => MediaPhase::WatchEnded(*end),
            Err(_) => MediaPhase::Failed,
        };
        self.media.apply(generation, phase);
        #[cfg(all(feature = "app", target_arch = "aarch64"))]
        {
            self.slides = None;
        }
        self.media_decoder = None;
        self.media_video_codec = None;
        self.media_width = None;
        self.media_height = None;
        self.media_error = result.err();
        self.watch_audio = playback::AudioSnapshot::default();
        true
    }

    fn playback_audio_changed(
        &mut self,
        generation: Generation,
        audio: playback::AudioSnapshot,
    ) -> bool {
        if self.media_owner != Some(MediaOwner::Watch)
            || self.media.generation() != generation
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingWatch | MediaPhase::Watching
            )
        {
            return false;
        }
        self.watch_audio = audio;
        true
    }

    fn begin_stop_watch(&mut self) -> Option<Generation> {
        if self.media_owner != Some(MediaOwner::Watch)
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingWatch
                    | MediaPhase::Watching
                    | MediaPhase::WatchEnded(_)
                    | MediaPhase::Failed
                    | MediaPhase::Stopping
            )
        {
            return None;
        }
        Some(if self.media.phase() == MediaPhase::Stopping {
            self.media.generation()
        } else {
            self.media.begin(MediaPhase::Stopping)
        })
    }

    fn finish_stop_media(&mut self, generation: Generation) -> bool {
        let reset_share_audio = self.media_owner == Some(MediaOwner::Share);
        if !self.media.apply(generation, MediaPhase::Idle) {
            return false;
        }
        self.clear_media_fields(None);
        if reset_share_audio {
            self.reset_share_audio();
        }
        true
    }

    fn select_share_source(&mut self, selection: ShareSelection) -> bool {
        if !matches!(self.media.phase(), MediaPhase::Idle | MediaPhase::Failed) {
            return false;
        }
        self.failed_encoder = None;
        self.share_selection = Some(selection);
        self.share_system_audio = false;
        self.share_audio = ShareAudioPhase::Off;
        self.share_audio_error = None;
        true
    }

    fn set_share_system_audio(&mut self, enabled: bool) -> bool {
        if self.media.phase() != MediaPhase::Idle
            || (enabled
                && !self
                    .share_selection
                    .as_ref()
                    .is_some_and(ShareSelection::supports_system_audio))
        {
            return false;
        }
        self.share_system_audio = enabled;
        self.share_audio = ShareAudioPhase::Off;
        self.share_audio_error = None;
        true
    }

    fn begin_share(&mut self) -> Option<ShareStart> {
        if self.media.phase() != MediaPhase::Idle {
            return None;
        }
        let selection = self.share_selection.clone()?;
        let generation = self.begin_publication(self.share_system_audio);
        Some(ShareStart {
            generation,
            selection,
            system_audio: self.share_system_audio,
        })
    }

    fn begin_publication(&mut self, system_audio: bool) -> Generation {
        let generation = self.media.begin(MediaPhase::PreparingShare);
        self.failed_encoder = None;
        self.media_owner = Some(MediaOwner::Share);
        self.media_source = MediaSource::Nearby;
        self.media_peer = None;
        self.media_path = None;
        self.media_decoder = None;
        self.media_video_codec = None;
        self.media_width = None;
        self.media_height = None;
        self.media_error = None;
        self.share_audio = if system_audio {
            ShareAudioPhase::Preparing
        } else {
            ShareAudioPhase::Off
        };
        self.share_audio_error = None;
        generation
    }

    fn publication_announced(
        &mut self,
        generation: Generation,
        path: String,
        audio: publication::AudioStatus,
    ) -> bool {
        if self.media_owner != Some(MediaOwner::Share)
            || self.media.phase() != MediaPhase::PreparingShare
            || !self.media.apply(generation, MediaPhase::Sharing)
        {
            return false;
        }
        self.media_path = Some(path);
        match audio {
            publication::AudioStatus::Off => {
                self.share_audio = ShareAudioPhase::Off;
                self.share_audio_error = None;
            }
            publication::AudioStatus::Included => {
                self.share_audio = ShareAudioPhase::Included;
                self.share_audio_error = None;
            }
            publication::AudioStatus::Unavailable(message) => {
                self.share_audio = ShareAudioPhase::Failed;
                self.share_audio_error = Some(message);
            }
        }
        true
    }

    fn publication_audio_failed(&mut self, generation: Generation, message: String) -> bool {
        if self.media_owner != Some(MediaOwner::Share)
            || self.media.generation() != generation
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingShare | MediaPhase::Sharing
            )
        {
            return false;
        }
        self.share_audio = ShareAudioPhase::Failed;
        self.share_audio_error = Some(message);
        true
    }

    fn publication_ended(
        &mut self,
        generation: Generation,
        result: Result<(), publication::Failure>,
    ) -> bool {
        if self.media_owner != Some(MediaOwner::Share)
            || self.media.generation() != generation
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingShare | MediaPhase::Sharing
            )
        {
            return false;
        }
        match result {
            Ok(()) => self.clear_media(MediaPhase::Idle, None),
            Err(error) => {
                if let Some(kind) = error.encoder {
                    self.media.apply(generation, MediaPhase::Idle);
                    self.clear_media_fields(Some(error.message().to_owned()));
                    self.failed_encoder = Some((generation.value(), kind));
                    self.share_audio = ShareAudioPhase::Off;
                    self.share_audio_error = None;
                    return true;
                }
                let (message, source_unavailable) = error.into_parts();
                self.media.apply(generation, MediaPhase::Failed);
                self.media_path = None;
                self.media_error = Some(message);
                self.share_audio = ShareAudioPhase::Off;
                self.share_audio_error = None;
                if source_unavailable {
                    self.share_selection = None;
                    self.reset_share_audio();
                }
            }
        }
        true
    }

    fn begin_stop_share(&mut self) -> Option<Generation> {
        if self.media_owner != Some(MediaOwner::Share)
            || !matches!(
                self.media.phase(),
                MediaPhase::PreparingShare | MediaPhase::Sharing | MediaPhase::Failed
            )
        {
            return None;
        }
        Some(self.media.begin(MediaPhase::Stopping))
    }

    fn clear_media(&mut self, phase: MediaPhase, error: Option<String>) {
        let reset_share_audio = self.media_owner == Some(MediaOwner::Share);
        self.media.begin(phase);
        self.clear_media_fields(error);
        if reset_share_audio {
            self.reset_share_audio();
        }
    }

    fn clear_media_fields(&mut self, error: Option<String>) {
        #[cfg(all(feature = "app", target_arch = "aarch64"))]
        {
            self.presenting = false;
            self.slides = None;
        }
        self.media_owner = None;
        self.media_peer = None;
        self.media_path = None;
        self.media_decoder = None;
        self.media_video_codec = None;
        self.media_width = None;
        self.media_height = None;
        self.media_error = error;
        self.watch_audio = playback::AudioSnapshot::default();
    }

    fn reset_share_audio(&mut self) {
        self.share_system_audio = false;
        self.share_audio = ShareAudioPhase::Off;
        self.share_audio_error = None;
    }
}

struct ShareStart {
    generation: Generation,
    selection: ShareSelection,
    system_audio: bool,
}

pub(crate) enum RuntimeCommand {
    ConnectRelay(relay::Config),
    DisconnectRelay(Generation),
    WatchRelay(relay::Selection),
    WatchScreen {
        revision: u64,
        peer: String,
        path: String,
    },
    SetPlaybackVolume {
        generation: u64,
        percent: u8,
    },
    StopWatching(Generation),
    SelectShareSource(ShareSelection),
    SetShareSystemAudio(bool),
    #[cfg(all(feature = "app", target_arch = "aarch64"))]
    StartSlides(watch::Receiver<crate::app::SlideSnapshot>),
    StartSharing(crate::video_format::ShareVideo),
    StartRelayShare {
        connection: Generation,
        prefix: relay::PublishPrefix,
        video: crate::video_format::ShareVideo,
    },
    StopSharing(Generation),
    StopNetwork,
    RestartNetwork,
    Shutdown,
}

type NetworkStartFuture =
    Pin<Box<dyn Future<Output = Result<network::Services, NearbyIssue>> + Send>>;
type NetworkStart = Arc<dyn Fn() -> NetworkStartFuture + Send + Sync>;

#[derive(Clone)]
pub(crate) struct SystemLifecycle {
    events: mpsc::UnboundedSender<SystemEvent>,
}

impl SystemLifecycle {
    pub(crate) fn suspend(&self) -> bool {
        self.events.send(SystemEvent::Suspend).is_ok()
    }

    pub(crate) fn resume(&self) -> bool {
        self.events.send(SystemEvent::Resume).is_ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SystemEvent {
    Suspend,
    Resume,
}

#[derive(Debug, Error)]
pub(crate) enum RuntimeStartError {
    #[error("failed to create the async runtime: {0}")]
    AsyncRuntime(#[source] std::io::Error),
    #[error("failed to create the runtime owner thread: {0}")]
    OwnerThread(#[source] std::io::Error),
}

pub(crate) struct RuntimeOwner {
    pub(crate) stats: moqcast_playback_stats::PlaybackStats,
    commands: mpsc::Sender<RuntimeCommand>,
    system_events: mpsc::UnboundedSender<SystemEvent>,
    snapshot: watch::Receiver<Arc<AppSnapshot>>,
    frames: watch::Receiver<Option<Arc<PlaybackFrame>>>,
    owner: Option<thread::JoinHandle<()>>,
}

impl RuntimeOwner {
    #[cfg(test)]
    pub(crate) fn isolated_for_ui_test() -> (Self, impl FnMut() -> bool) {
        // Layout fixtures record commands without advertising or opening media sessions.
        let (commands, mut receiver) = mpsc::channel(COMMAND_CAPACITY);
        let owner = Self {
            stats: Default::default(),
            commands,
            system_events: mpsc::unbounded_channel().0,
            snapshot: watch::channel(Arc::new(AppSnapshot::default())).1,
            frames: watch::channel(None).1,
            owner: None,
        };
        (owner, move || receiver.try_recv().is_ok())
    }

    pub(crate) fn start(
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, RuntimeStartError> {
        Self::start_with(
            || async {
                network::Services::start()
                    .await
                    .map_err(|error| match error {
                        network::StartError::Discovery(_) => NearbyIssue::LocalNetworkUnavailable,
                        network::StartError::Listener(_) => {
                            NearbyIssue::DirectConnectionsUnavailable
                        }
                    })
            },
            wake,
        )
    }

    fn start_with<F, Fut, W>(start: F, wake: W) -> Result<Self, RuntimeStartError>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<network::Services, NearbyIssue>> + Send + 'static,
        W: Fn() + Send + Sync + 'static,
    {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("moqcast-macos-async")
            .enable_all()
            .build()
            .map_err(RuntimeStartError::AsyncRuntime)?;
        let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
        let (system_events, system_event_rx) = mpsc::unbounded_channel();
        let (snapshot_tx, snapshot) = watch::channel(Arc::new(AppSnapshot::default()));
        let (frames_tx, frames) = watch::channel(None);
        let wake = Arc::new(wake);
        let start: NetworkStart = Arc::new(move || Box::pin(start()));
        let stats = moqcast_playback_stats::PlaybackStats::default();
        let playback = playback::Owner::with_stats(stats.clone());
        let owner = thread::Builder::new()
            .name("moqcast-macos-runtime".to_owned())
            .spawn(move || {
                runtime.block_on(run(
                    command_rx,
                    system_event_rx,
                    snapshot_tx,
                    frames_tx,
                    playback,
                    start,
                    wake,
                ))
            })
            .map_err(RuntimeStartError::OwnerThread)?;

        Ok(Self {
            stats,
            commands,
            system_events,
            snapshot,
            frames,
            owner: Some(owner),
        })
    }

    pub(crate) fn snapshot(&self) -> Arc<AppSnapshot> {
        self.snapshot.borrow().clone()
    }

    pub(crate) fn playback_frame(&self) -> Option<Arc<PlaybackFrame>> {
        self.frames.borrow().clone()
    }

    pub(crate) fn watch_screen(&self, peer: String, path: String, revision: u64) -> bool {
        self.commands
            .try_send(RuntimeCommand::WatchScreen {
                peer,
                path,
                revision,
            })
            .is_ok()
    }

    pub(crate) fn connect_relay(&self, config: relay::Config) -> bool {
        self.commands
            .try_send(RuntimeCommand::ConnectRelay(config))
            .is_ok()
    }

    pub(crate) fn disconnect_relay(&self, generation: Generation) -> bool {
        self.commands
            .try_send(RuntimeCommand::DisconnectRelay(generation))
            .is_ok()
    }

    pub(crate) fn watch_relay(&self, selection: relay::Selection) -> bool {
        self.commands
            .try_send(RuntimeCommand::WatchRelay(selection))
            .is_ok()
    }

    pub(crate) fn stop_watching(&self, generation: Generation) -> bool {
        self.commands
            .try_send(RuntimeCommand::StopWatching(generation))
            .is_ok()
    }

    pub(crate) fn set_playback_volume(&self, generation: u64, percent: u8) -> bool {
        self.commands
            .try_send(RuntimeCommand::SetPlaybackVolume {
                generation,
                percent,
            })
            .is_ok()
    }

    pub(crate) fn select_share_source(&self, selection: ShareSelection) -> bool {
        self.commands
            .try_send(RuntimeCommand::SelectShareSource(selection))
            .is_ok()
    }

    pub(crate) fn set_share_system_audio(&self, enabled: bool) -> bool {
        self.commands
            .try_send(RuntimeCommand::SetShareSystemAudio(enabled))
            .is_ok()
    }

    #[cfg(all(feature = "app", target_arch = "aarch64"))]
    pub(crate) fn start_slides(&self, pages: watch::Receiver<crate::app::SlideSnapshot>) -> bool {
        self.commands
            .try_send(RuntimeCommand::StartSlides(pages))
            .is_ok()
    }

    pub(crate) fn start_sharing(&self, video: crate::video_format::ShareVideo) -> bool {
        self.commands
            .try_send(RuntimeCommand::StartSharing(video))
            .is_ok()
    }

    pub(crate) fn start_relay_share(
        &self,
        connection: Generation,
        prefix: relay::PublishPrefix,
        video: crate::video_format::ShareVideo,
    ) -> bool {
        self.commands
            .try_send(RuntimeCommand::StartRelayShare {
                connection,
                prefix,
                video,
            })
            .is_ok()
    }

    pub(crate) fn stop_sharing(&self, generation: Generation) -> bool {
        self.commands
            .try_send(RuntimeCommand::StopSharing(generation))
            .is_ok()
    }

    pub(crate) fn stop_network(&self) -> bool {
        self.commands.try_send(RuntimeCommand::StopNetwork).is_ok()
    }

    pub(crate) fn restart_network(&self) -> bool {
        self.commands
            .try_send(RuntimeCommand::RestartNetwork)
            .is_ok()
    }

    pub(crate) fn system_lifecycle(&self) -> SystemLifecycle {
        SystemLifecycle {
            events: self.system_events.clone(),
        }
    }

    pub(crate) fn shutdown(&mut self) {
        let Some(owner) = self.owner.take() else {
            return;
        };
        let _ = self.commands.blocking_send(RuntimeCommand::Shutdown);
        if owner.join().is_err() {
            tracing::error!(stage = "shutdown", "runtime owner thread panicked");
        }
    }
}

impl Drop for RuntimeOwner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn run(
    mut commands: mpsc::Receiver<RuntimeCommand>,
    mut system_events: mpsc::UnboundedReceiver<SystemEvent>,
    snapshot_tx: watch::Sender<Arc<AppSnapshot>>,
    frames: watch::Sender<Option<Arc<PlaybackFrame>>>,
    mut playback: playback::Owner,
    start: NetworkStart,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mut snapshot = AppSnapshot::default();
    let runtime_generation = snapshot.runtime.begin(RuntimePhase::Starting);
    assert!(
        snapshot
            .runtime
            .apply(runtime_generation, RuntimePhase::Ready)
    );
    publish_snapshot(&snapshot_tx, &snapshot, &wake);
    tracing::info!(stage = "runtime", "macOS runtime owner ready");

    let (playback_events_tx, mut playback_events) = mpsc::channel(PLAYBACK_EVENT_CAPACITY);
    let mut publication = publication::Owner::default();
    let mut relay_owner: Option<relay::Owner> = None;
    let mut relay_request: Option<relay::Request> = None;
    let mut services: Option<network::Services> = None;
    let mut generations = begin_network_start(&mut snapshot);
    let mut starting = Some(start());
    let mut scan: Option<Pin<Box<tokio::time::Sleep>>> = None;
    let mut scan_finished = false;
    let mut nearby_enabled = true;
    publish_snapshot(&snapshot_tx, &snapshot, &wake);

    loop {
        let input = tokio::select! {
            command = commands.recv() => RuntimeInput::Command(command),
            Some(event) = system_events.recv() => RuntimeInput::System(event),
            result = async { starting.as_mut().unwrap().await }, if starting.is_some() => RuntimeInput::Started(result.map(Box::new)),
            event = async { services.as_mut().unwrap().recv().await }, if services.is_some() => RuntimeInput::Network(event),
            event = async { relay_owner.as_mut().unwrap().recv().await }, if relay_owner.is_some() => RuntimeInput::Relay(event),
            result = async { relay_request.as_mut().unwrap().await }, if relay_request.is_some() => RuntimeInput::RelayBroadcast(result),
            event = playback_events.recv() => RuntimeInput::Playback(event),
            event = publication.recv() => RuntimeInput::Publication(event),
            () = async { scan.as_mut().unwrap().await }, if services.is_some() && !scan_finished => RuntimeInput::InitialScanFinished,
        };
        match input {
            RuntimeInput::Started(result) => {
                starting = None;
                match result {
                    Ok(service) => {
                        snapshot.local_peer_id = Some(service.local_peer_id().to_owned());
                        snapshot
                            .discovery
                            .apply(generations.discovery, DiscoveryPhase::Scanning);
                        snapshot
                            .session
                            .apply(generations.session, SessionPhase::Listening);
                        snapshot.nearby_issue = None;
                        services = Some(*service);
                        scan = Some(Box::pin(tokio::time::sleep(Duration::from_secs(3))));
                        scan_finished = false;
                    }
                    Err(issue) => {
                        mark_network_failed(&mut snapshot, generations, issue);
                    }
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::Shutdown) | None) => {
                drop(starting.take());
                drop(relay_request.take());
                close_relay(
                    &mut snapshot,
                    &mut relay_owner,
                    &mut publication,
                    &mut playback,
                    &frames,
                    &snapshot_tx,
                    &wake,
                )
                .await;
                complete_network_turn_off(
                    &mut snapshot,
                    &mut playback,
                    &mut publication,
                    &frames,
                    || async {
                        match services.take() {
                            Some(s) => s.shutdown().await,
                            None => Ok(()),
                        }
                    },
                )
                .await;
                stop_snapshot(&mut snapshot, &snapshot_tx, &wake);
                return;
            }
            RuntimeInput::Command(Some(
                command @ (RuntimeCommand::StopNetwork | RuntimeCommand::RestartNetwork),
            )) => {
                nearby_enabled = matches!(command, RuntimeCommand::RestartNetwork);
                drop(starting.take());
                snapshot.nearby_stopping = true;
                publish_snapshot(&snapshot_tx, &snapshot, &wake);
                complete_network_turn_off(
                    &mut snapshot,
                    &mut playback,
                    &mut publication,
                    &frames,
                    || async {
                        match services.take() {
                            Some(s) => s.shutdown().await,
                            None => Ok(()),
                        }
                    },
                )
                .await;
                if nearby_enabled {
                    generations = begin_network_start(&mut snapshot);
                    starting = Some(start());
                }
            }
            RuntimeInput::System(SystemEvent::Suspend) => {
                drop(starting.take());
                drop(relay_request.take());
                close_relay(
                    &mut snapshot,
                    &mut relay_owner,
                    &mut publication,
                    &mut playback,
                    &frames,
                    &snapshot_tx,
                    &wake,
                )
                .await;
                complete_network_turn_off(
                    &mut snapshot,
                    &mut playback,
                    &mut publication,
                    &frames,
                    || async {
                        match services.take() {
                            Some(s) => s.shutdown().await,
                            None => Ok(()),
                        }
                    },
                )
                .await;
                suspend_snapshot(&mut snapshot, &snapshot_tx, &wake);
                match wait_while_suspended(&mut commands, &mut system_events, nearby_enabled).await
                {
                    SuspendedAction::Shutdown => {
                        stop_snapshot(&mut snapshot, &snapshot_tx, &wake);
                        return;
                    }
                    SuspendedAction::Resume { restart_network } => {
                        nearby_enabled = restart_network;
                        snapshot.runtime.begin(RuntimePhase::Ready);
                        if nearby_enabled {
                            generations = begin_network_start(&mut snapshot);
                            starting = Some(start());
                        } else {
                            mark_network_stopped(&mut snapshot);
                        }
                    }
                }
            }
            RuntimeInput::System(SystemEvent::Resume) => {}
            RuntimeInput::Network(Some(event)) => {
                handle_nearby_event(&mut snapshot, generations, event, &mut playback, &frames)
                    .await;
                refresh_discovery_result(&mut snapshot, generations.discovery, scan_finished);
            }
            RuntimeInput::Network(None) => {
                complete_network_turn_off(
                    &mut snapshot,
                    &mut playback,
                    &mut publication,
                    &frames,
                    || async {
                        match services.take() {
                            Some(s) => s.shutdown().await,
                            None => Ok(()),
                        }
                    },
                )
                .await;
                // Cleanup advances the generations, so failure belongs to the new stopped state.
                generations = NetworkGenerations {
                    discovery: snapshot.discovery.generation(),
                    session: snapshot.session.generation(),
                };
                mark_network_failed(&mut snapshot, generations, NearbyIssue::ServicesStopped);
            }
            RuntimeInput::InitialScanFinished => {
                finish_initial_scan(&mut snapshot, generations.discovery, &mut scan_finished)
            }
            RuntimeInput::Command(Some(RuntimeCommand::ConnectRelay(config))) => {
                if relay_owner.is_none() {
                    snapshot.relay.server = config.summary();
                    snapshot.relay.entries.clear();
                    snapshot.relay.error = None;
                    snapshot.relay.version = None;
                    let generation = snapshot.relay.lifecycle.begin(relay::Phase::Connecting);
                    match relay::Owner::start(config) {
                        Ok(owner) => relay_owner = Some(owner),
                        Err(error) => {
                            snapshot
                                .relay
                                .lifecycle
                                .apply(generation, relay::Phase::Failed);
                            snapshot.relay.error = Some(error);
                        }
                    }
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::DisconnectRelay(generation))) => {
                if generation != snapshot.relay.lifecycle.generation() {
                    continue;
                }
                drop(relay_request.take());
                close_relay(
                    &mut snapshot,
                    &mut relay_owner,
                    &mut publication,
                    &mut playback,
                    &frames,
                    &snapshot_tx,
                    &wake,
                )
                .await;
            }
            RuntimeInput::Relay(relay::Event::Connected) => {
                let generation = snapshot.relay.lifecycle.generation();
                snapshot
                    .relay
                    .lifecycle
                    .apply(generation, relay::Phase::Connected);
                snapshot.relay.version = relay_owner.as_ref().and_then(relay::Owner::version);
                tracing::info!(version = ?snapshot.relay.version, "Relay connection established");
            }
            RuntimeInput::Relay(relay::Event::Announcement(event)) => {
                relay_owner
                    .as_mut()
                    .unwrap()
                    .apply(&mut snapshot.relay, event);
                if let MediaSource::Relay(selection) = &snapshot.media_source
                    && snapshot.media_owner == Some(MediaOwner::Watch)
                    && matches!(
                        snapshot.media.phase(),
                        MediaPhase::PreparingWatch | MediaPhase::Watching
                    )
                    && !snapshot.relay.contains(selection)
                {
                    relay_request = None;
                    end_withdrawn_watch(&mut snapshot, &mut playback, &frames).await;
                }
            }
            RuntimeInput::Relay(relay::Event::Closed(error)) => {
                let lost_watch = snapshot.media_owner == Some(MediaOwner::Watch)
                    && matches!(&snapshot.media_source, MediaSource::Relay(selection)
                        if selection.generation == snapshot.relay.lifecycle.generation());
                if matches!(snapshot.media_source, MediaSource::RelayShare(_))
                    && snapshot.media_owner == Some(MediaOwner::Share)
                {
                    publication.connection_lost();
                } else if lost_watch {
                    playback.connection_lost();
                }
                drop(relay_request.take());
                close_relay(
                    &mut snapshot,
                    &mut relay_owner,
                    &mut publication,
                    &mut playback,
                    &frames,
                    &snapshot_tx,
                    &wake,
                )
                .await;
                snapshot.relay.lifecycle.begin(relay::Phase::Failed);
                let error = match snapshot.relay.error.take() {
                    Some(cleanup) => format!("{error}; {cleanup}"),
                    None => error,
                };
                if lost_watch {
                    snapshot.media_error = Some(error.clone());
                }
                snapshot.relay.error = Some(error);
            }
            RuntimeInput::Command(Some(RuntimeCommand::WatchRelay(selection))) => {
                if selection.generation != snapshot.relay.lifecycle.generation() {
                    continue;
                }
                snapshot.relay.watch_request = snapshot
                    .relay
                    .watch_request
                    .checked_add(1)
                    .expect("relay request sequence exhausted");
                snapshot.relay.error = Some(
                    "This broadcast is no longer available, or another media task is active".into(),
                );
                if snapshot.can_watch_relay(&selection)
                    && let Some(request) = relay_owner
                        .as_ref()
                        .and_then(|owner| owner.request(&selection))
                {
                    // A naturally ended playback still owns its joined task until stopped.
                    if let Err(error) = playback.stop().await {
                        snapshot.media_error = Some(error);
                    } else if snapshot.begin_watch("", &selection.path).is_some() {
                        snapshot.relay.error = None;
                        snapshot.media_peer = None;
                        snapshot.media_source = MediaSource::Relay(selection);
                        frames.send_replace(None);
                        relay_request = Some(request);
                    }
                }
            }
            RuntimeInput::RelayBroadcast(result) => {
                relay_request = None;
                if let MediaSource::Relay(selection) = &snapshot.media_source
                    && snapshot.media.phase() == MediaPhase::PreparingWatch
                    && snapshot.relay.contains(selection)
                {
                    match result {
                        Ok(broadcast) => playback.start(
                            snapshot.media.generation().value(),
                            playback::WatchBroadcast {
                                nearby: None,
                                source: WatchSource::Relay,
                                path: selection.path.clone(),
                                consumer: broadcast,
                                monitor: relay_owner.as_ref().and_then(relay::Owner::monitor),
                            },
                            playback_events_tx.clone(),
                            frames.clone(),
                            wake.clone(),
                        ),
                        Err(_) => {
                            snapshot.playback_ended(
                                snapshot.media.generation(),
                                Err("Relay could not open this broadcast".into()),
                            );
                        }
                    }
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::WatchScreen {
                peer,
                path,
                revision,
            })) => {
                if let Some(services) = &services
                    && snapshot.can_watch(&peer, &path)
                    && snapshot
                        .remote_screens
                        .get(&path)
                        .is_some_and(|s| s.revision == revision)
                {
                    if let Err(error) = playback.stop().await {
                        snapshot.media_error = Some(error);
                    } else {
                        start_watch(
                            &mut snapshot,
                            StartWatch {
                                services,
                                playback: &mut playback,
                                events: &playback_events_tx,
                                frames: &frames,
                                wake: &wake,
                                peer_id: peer,
                                path,
                            },
                        );
                    }
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::StopWatching(generation))) => {
                if snapshot.media_owner == Some(MediaOwner::Watch)
                    && generation == snapshot.media.generation()
                {
                    relay_request = None;
                    snapshot.media.begin(MediaPhase::Stopping);
                    publish_snapshot(&snapshot_tx, &snapshot, &wake);
                    stop_watch(&mut snapshot, &mut playback, &frames).await;
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::SetPlaybackVolume {
                generation,
                percent,
            })) => {
                if playback.set_volume(generation, percent) {
                    tracing::debug!(
                        view_generation = generation,
                        volume_percent = percent.min(100),
                        "remote playback volume changed"
                    );
                } else {
                    tracing::debug!(
                        view_generation = generation,
                        volume_percent = percent.min(100),
                        "ignored stale remote playback volume change"
                    );
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::SelectShareSource(selection))) => {
                snapshot.select_share_source(selection);
            }
            RuntimeInput::Command(Some(RuntimeCommand::SetShareSystemAudio(enabled))) => {
                snapshot.set_share_system_audio(enabled);
            }
            #[cfg(all(feature = "app", target_arch = "aarch64"))]
            RuntimeInput::Command(Some(RuntimeCommand::StartSlides(pages))) => {
                if let Some(services) = &services
                    && snapshot.access().publish()
                    && pages.has_changed().is_ok()
                {
                    let generation = snapshot.begin_publication(false);
                    snapshot.presenting = true;
                    publication.start_slides(
                        generation.value(),
                        services.publish_origin(),
                        services.local_peer_id().to_owned(),
                        pages,
                    );
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::StartSharing(video))) => {
                if let Some(services) = &services {
                    start_share(&mut snapshot, services, &mut publication, video);
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::StartRelayShare {
                connection,
                prefix,
                video,
            })) => {
                snapshot.relay.publish_request = snapshot
                    .relay
                    .publish_request
                    .checked_add(1)
                    .expect("relay request sequence exhausted");
                let path = prefix.broadcast_path();
                if snapshot.relay.lifecycle.generation() == connection
                    && snapshot.relay.lifecycle.phase() == relay::Phase::Connected
                    && let Some(owner) = &relay_owner
                    && let Some(target) = owner.start_publish(&mut snapshot.relay, &path)
                    && let Some(start) = snapshot.begin_share()
                {
                    snapshot.media_source = MediaSource::RelayShare(connection);
                    publication.start(
                        start.generation.value(),
                        target,
                        publication::Destination::Relay(path),
                        start.selection,
                        video,
                        start.system_audio,
                    );
                }
            }
            RuntimeInput::Command(Some(RuntimeCommand::StopSharing(generation))) => {
                if snapshot.media.generation() == generation {
                    stop_share(&mut snapshot, &mut publication).await;
                }
            }
            RuntimeInput::Playback(Some(event)) => {
                apply_playback_event(&mut snapshot, &frames, event)
            }
            RuntimeInput::Playback(None) => {}
            RuntimeInput::Publication(event) => apply_publication_event(&mut snapshot, event),
        }
        publish_snapshot(&snapshot_tx, &snapshot, &wake);
    }
}

async fn end_withdrawn_watch(
    snapshot: &mut AppSnapshot,
    playback: &mut playback::Owner,
    frames: &watch::Sender<Option<Arc<PlaybackFrame>>>,
) {
    let generation = snapshot.media.generation();
    let result = playback.withdrawn().await.map(|()| WatchEnd::Withdrawn);
    if let Err(error) = &result {
        tracing::warn!(view_generation = generation.value(), %error, "withdrawn watch reported a playback failure");
    } else {
        tracing::info!(
            view_generation = generation.value(),
            "current watch announcement withdrawn"
        );
    }
    frames.send_replace(None);
    snapshot.playback_ended(generation, result);
}

async fn close_relay(
    snapshot: &mut AppSnapshot,
    owner: &mut Option<relay::Owner>,
    publication: &mut publication::Owner,
    playback: &mut playback::Owner,
    frames: &watch::Sender<Option<Arc<PlaybackFrame>>>,
    snapshots: &watch::Sender<Arc<AppSnapshot>>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) {
    if owner.is_none() {
        return;
    }
    snapshot.relay.lifecycle.begin(relay::Phase::Disconnecting);
    if snapshot.relay_media() {
        snapshot.media.begin(MediaPhase::Stopping);
    }
    publish_snapshot(snapshots, snapshot, wake);
    let mut errors = crate::cleanup::Errors::default();
    if snapshot.relay_media() {
        match snapshot.media_owner {
            Some(MediaOwner::Share) => errors.result("publisher", publication.finish().await),
            Some(MediaOwner::Watch) => {
                errors.result("playback", playback.stop().await);
                frames.send_replace(None);
            }
            None => unreachable!("relay media owns a task"),
        }
        snapshot.clear_media(MediaPhase::Idle, None);
    }
    errors.result("connection", owner.take().unwrap().close().await);
    snapshot.relay.entries.clear();
    snapshot.relay.version = None;
    snapshot.relay.error = errors.finish().err();
    snapshot
        .relay
        .lifecycle
        .begin(if snapshot.relay.error.is_some() {
            relay::Phase::Failed
        } else {
            relay::Phase::Disconnected
        });
}

#[derive(Clone, Copy)]
struct NetworkGenerations {
    discovery: Generation,
    session: Generation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SuspendedAction {
    Resume { restart_network: bool },
    Shutdown,
}

fn begin_network_start(snapshot: &mut AppSnapshot) -> NetworkGenerations {
    snapshot.local_peer_id = None;
    snapshot.peers.clear();
    snapshot.remote_screens.clear();
    snapshot.inbound_sessions = 0;
    snapshot.nearby_issue = None;
    NetworkGenerations {
        discovery: snapshot.discovery.begin(DiscoveryPhase::Starting),
        session: snapshot.session.begin(SessionPhase::Starting),
    }
}

fn mark_network_failed(
    snapshot: &mut AppSnapshot,
    generations: NetworkGenerations,
    issue: NearbyIssue,
) -> bool {
    if snapshot.discovery.generation() != generations.discovery
        || snapshot.session.generation() != generations.session
    {
        return false;
    }
    snapshot.peers.clear();
    snapshot.remote_screens.clear();
    snapshot.inbound_sessions = 0;
    snapshot.local_peer_id = None;
    snapshot
        .discovery
        .apply(generations.discovery, DiscoveryPhase::Failed);
    snapshot
        .session
        .apply(generations.session, SessionPhase::Failed);
    snapshot.nearby_issue = Some(issue);
    true
}

fn mark_network_stopped(snapshot: &mut AppSnapshot) {
    snapshot.nearby_stopping = false;
    snapshot.local_peer_id = None;
    snapshot.peers.clear();
    snapshot.remote_screens.clear();
    snapshot.inbound_sessions = 0;
    snapshot.discovery.begin(DiscoveryPhase::Stopped);
    snapshot.session.begin(SessionPhase::Stopped);
    snapshot.nearby_issue = None;
}

async fn wait_while_suspended(
    commands: &mut mpsc::Receiver<RuntimeCommand>,
    system_events: &mut mpsc::UnboundedReceiver<SystemEvent>,
    mut restart_network: bool,
) -> SuspendedAction {
    let mut resumed = false;
    loop {
        let command = if resumed {
            // Apply already queued intent before waking the network, independent of select order.
            match commands.try_recv() {
                Ok(command) => Some(command),
                Err(mpsc::error::TryRecvError::Empty) => {
                    return SuspendedAction::Resume { restart_network };
                }
                Err(mpsc::error::TryRecvError::Disconnected) => return SuspendedAction::Shutdown,
            }
        } else {
            tokio::select! {
                command = commands.recv() => command,
                Some(event) = system_events.recv() => {
                    resumed = event == SystemEvent::Resume;
                    continue;
                },
            }
        };
        match command {
            Some(RuntimeCommand::Shutdown) | None => return SuspendedAction::Shutdown,
            Some(RuntimeCommand::RestartNetwork) => restart_network = true,
            Some(RuntimeCommand::StopNetwork) => restart_network = false,
            Some(_) => tracing::debug!("ignored media command while the runtime is suspended"),
        }
    }
}

async fn teardown_media(
    snapshot: &mut AppSnapshot,
    playback: &mut playback::Owner,
    publication: &mut publication::Owner,
    frames: &watch::Sender<Option<Arc<PlaybackFrame>>>,
) {
    snapshot.clear_media(MediaPhase::Idle, None);
    publication.stop();
    if let Err(error) = playback.stop().await {
        tracing::error!(stage = "lan_shutdown", %error, "playback owner failed during cleanup");
        // The task has been joined; keep its error without retaining a media lock.
        snapshot.clear_media(MediaPhase::Idle, Some(error));
    }
    frames.send_replace(None);
}

async fn complete_network_turn_off<F, Fut>(
    snapshot: &mut AppSnapshot,
    playback: &mut playback::Owner,
    publication: &mut publication::Owner,
    frames: &watch::Sender<Option<Arc<PlaybackFrame>>>,
    shutdown_services: F,
) where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    tracing::info!(
        stage = "lan_shutdown",
        generation = snapshot.discovery.generation().value(),
        peers = snapshot.peers.len(),
        inbound = snapshot.inbound_sessions,
        "stopping LAN resources"
    );
    snapshot.nearby_stopping = true;
    let relay_media = snapshot.relay_media();
    let mut errors = crate::cleanup::Errors::default();
    if !relay_media {
        teardown_media(snapshot, playback, publication, frames).await;
        if let Some(error) = snapshot.media_error.take() {
            errors.result("media", Err(error));
        }
    }
    errors.result("services", shutdown_services().await);
    mark_network_stopped(snapshot);
    if let Err(error) = errors.finish() {
        if !relay_media {
            snapshot.media_error = Some(error.clone());
        }
        tracing::error!(%error, "LAN shutdown failed");
        snapshot.session.begin(SessionPhase::Failed);
        snapshot.nearby_issue = Some(NearbyIssue::ShutdownFailed);
        return;
    }
    tracing::info!(
        stage = "lan_shutdown",
        generation = snapshot.discovery.generation().value(),
        mdns_completion = "drop_requested",
        "LAN shutdown sequence completed"
    );
}

enum RuntimeInput {
    Started(Result<Box<network::Services>, NearbyIssue>),
    Relay(relay::Event),
    RelayBroadcast(Result<moq_net::broadcast::Consumer, moq_net::Error>),
    Command(Option<RuntimeCommand>),
    System(SystemEvent),
    Network(Option<NetworkEvent>),
    Playback(Option<PlaybackEvent>),
    Publication(PublicationEvent),
    InitialScanFinished,
}

struct StartWatch<'a> {
    services: &'a network::Services,
    playback: &'a mut playback::Owner,
    events: &'a mpsc::Sender<PlaybackEvent>,
    frames: &'a watch::Sender<Option<Arc<PlaybackFrame>>>,
    wake: &'a Arc<dyn Fn() + Send + Sync>,
    peer_id: String,
    path: String,
}

fn start_watch(snapshot: &mut AppSnapshot, start: StartWatch<'_>) {
    if !snapshot.can_watch(&start.peer_id, &start.path) {
        return;
    }
    let Some(broadcast) = start.services.remote_broadcast(&start.path) else {
        return;
    };
    let Some(generation) = snapshot.begin_watch(&start.peer_id, &start.path) else {
        return;
    };
    start.frames.send_replace(None);
    start.playback.start(
        generation.value(),
        playback::WatchBroadcast {
            nearby: Some(start.services.receive_origin()),
            source: WatchSource::Nearby,
            path: start.path,
            consumer: broadcast,
            monitor: None,
        },
        start.events.clone(),
        start.frames.clone(),
        start.wake.clone(),
    );
}

async fn stop_watch(
    snapshot: &mut AppSnapshot,
    playback: &mut playback::Owner,
    frames: &watch::Sender<Option<Arc<PlaybackFrame>>>,
) {
    let Some(generation) = snapshot.begin_stop_watch() else {
        return;
    };
    let result = playback.stop().await;
    frames.send_replace(None);
    match result {
        Ok(()) => {
            snapshot.finish_stop_media(generation);
        }
        Err(error) => {
            // Keep the failed watch visible until its existing stop action is acknowledged.
            snapshot.media.apply(generation, MediaPhase::Failed);
            snapshot.media_decoder = None;
            snapshot.media_video_codec = None;
            snapshot.media_width = None;
            snapshot.media_height = None;
            snapshot.media_error = Some(error);
            snapshot.watch_audio = playback::AudioSnapshot::default();
        }
    }
}

fn start_share(
    snapshot: &mut AppSnapshot,
    services: &network::Services,
    publication: &mut publication::Owner,
    video: crate::video_format::ShareVideo,
) {
    if !snapshot.access().publish() {
        return;
    }
    let Some(start) = snapshot.begin_share() else {
        return;
    };
    publication.start(
        start.generation.value(),
        relay::PublishTarget::nearby(services.publish_origin(), services.publish_allocators())
            .with_sharing(services.sharing()),
        publication::Destination::Nearby(services.local_peer_id().to_owned()),
        start.selection,
        video,
        start.system_audio,
    );
}

async fn stop_share(snapshot: &mut AppSnapshot, publication: &mut publication::Owner) {
    let Some(generation) = snapshot.begin_stop_share() else {
        return;
    };
    let result = publication.finish().await;
    snapshot.finish_stop_media(generation);
    if let Err(error) = result {
        snapshot.clear_media(MediaPhase::Failed, Some(error));
    }
}

fn apply_publication_event(snapshot: &mut AppSnapshot, event: PublicationEvent) {
    match event {
        PublicationEvent::Announced {
            generation,
            path,
            audio,
        } => {
            let generation = Generation(generation);
            if snapshot.publication_announced(generation, path, audio) {
                tracing::info!(
                    publish_generation = generation.value(),
                    "screen publication announced"
                );
            }
        }
        PublicationEvent::AudioFailed {
            generation,
            message,
        } => {
            let generation = Generation(generation);
            if snapshot.publication_audio_failed(generation, message.clone()) {
                tracing::warn!(
                    publish_generation = generation.value(),
                    %message,
                    "system audio unavailable; video publication continues"
                );
            } else {
                tracing::debug!(
                    publish_generation = generation.value(),
                    "ignored stale system audio failure"
                );
            }
        }
        PublicationEvent::Ended { generation, result } => {
            let generation = Generation(generation);
            let failed = result.is_err();
            let error = result
                .as_ref()
                .err()
                .map(|error| error.message().to_owned());
            if snapshot.publication_ended(generation, result) {
                if let Some(error) = error {
                    tracing::warn!(
                        publish_generation = generation.value(),
                        %error,
                        "screen sharing ended"
                    );
                }
            } else if failed {
                tracing::debug!(
                    publish_generation = generation.value(),
                    "ignored stale publication failure"
                );
            }
        }
    }
}

fn apply_playback_event(
    snapshot: &mut AppSnapshot,
    frames: &watch::Sender<Option<Arc<PlaybackFrame>>>,
    event: PlaybackEvent,
) {
    match event {
        #[cfg(all(feature = "app", target_arch = "aarch64"))]
        PlaybackEvent::SlidesReady { generation, pages } => {
            if snapshot.media_owner == Some(MediaOwner::Watch)
                && snapshot.media_source == MediaSource::Nearby
                && snapshot.media.phase() == MediaPhase::PreparingWatch
                && snapshot
                    .media
                    .apply(Generation(generation), MediaPhase::Watching)
            {
                snapshot.slides = Some(pages);
            }
        }
        PlaybackEvent::Started {
            generation,
            decoder,
            width,
            height,
        } => {
            let generation = Generation(generation);
            if snapshot.playback_started(generation, decoder.clone(), width, height) {
                tracing::info!(
                    view_generation = generation.value(),
                    decoder,
                    width,
                    height,
                    "remote screen playback started"
                );
            }
        }
        PlaybackEvent::VideoCleared { generation } => {
            if snapshot.media_owner == Some(MediaOwner::Watch)
                && snapshot.media.generation() == Generation(generation)
            {
                snapshot.media_decoder = None;
                snapshot.media_video_codec = None;
                snapshot.media_width = None;
                snapshot.media_height = None;
            }
        }
        PlaybackEvent::VideoChanged {
            generation,
            decoder,
            codec,
            width,
            height,
        } => {
            let generation = Generation(generation);
            if snapshot.playback_video_changed(
                generation,
                decoder.clone(),
                codec.clone(),
                width,
                height,
            ) {
                tracing::info!(
                    view_generation = generation.value(),
                    decoder,
                    codec,
                    width,
                    height,
                    "remote screen video decoder changed"
                );
            }
        }
        PlaybackEvent::Audio {
            generation,
            snapshot: audio,
        } => {
            let generation = Generation(generation);
            if snapshot.playback_audio_changed(generation, audio.clone()) {
                match audio.phase {
                    playback::AudioPhase::NoAudio => tracing::debug!(
                        view_generation = generation.value(),
                        "remote screen has no audio; video playback continues"
                    ),
                    playback::AudioPhase::Failed => tracing::warn!(
                        view_generation = generation.value(),
                        error = audio
                            .last_error
                            .as_deref()
                            .unwrap_or("remote audio unavailable"),
                        "remote audio unavailable; video playback continues"
                    ),
                    _ => {}
                }
            } else {
                tracing::debug!(
                    view_generation = generation.value(),
                    "ignored stale remote audio state"
                );
            }
        }
        PlaybackEvent::Ended { generation, result } => {
            let generation = Generation(generation);
            let failed = result.is_err();
            if snapshot.playback_ended(generation, result.clone().map(|()| WatchEnd::CatalogEnded))
            {
                frames.send_replace(None);
                if let Err(error) = result {
                    tracing::warn!(
                        view_generation = generation.value(),
                        %error,
                        "remote screen playback ended"
                    );
                }
            } else if failed {
                tracing::debug!(
                    view_generation = generation.value(),
                    "ignored stale playback failure"
                );
            }
        }
    }
}

async fn handle_nearby_event(
    snapshot: &mut AppSnapshot,
    generations: NetworkGenerations,
    event: NetworkEvent,
    playback: &mut playback::Owner,
    frames: &watch::Sender<Option<Arc<PlaybackFrame>>>,
) {
    if apply_network_event(snapshot, generations.discovery, generations.session, event) {
        end_withdrawn_watch(snapshot, playback, frames).await;
    }
}

/// Returns whether this update withdrew the current Nearby watch.
fn apply_network_event(
    snapshot: &mut AppSnapshot,
    discovery_generation: Generation,
    session_generation: Generation,
    event: NetworkEvent,
) -> bool {
    if snapshot.discovery.generation() != discovery_generation
        || snapshot.session.generation() != session_generation
    {
        return false;
    }

    let mut watch_withdrawn = false;
    match event {
        NetworkEvent::Peer(peer) => {
            let view = PeerSnapshot {
                capabilities: peer.capabilities,
                bandwidth: peer.bandwidth,
                ordinal: peer.ordinal,
                discovered: peer.discovered,
                session: peer.session,
            };
            snapshot.peers.insert(peer.id, view);
            if peer.session == PeerSession::Connected
                && snapshot.nearby_issue == Some(NearbyIssue::DeviceRejected)
            {
                snapshot.nearby_issue = None;
            }
            if peer.discovered {
                snapshot
                    .discovery
                    .apply(discovery_generation, DiscoveryPhase::Ready);
            }
        }
        NetworkEvent::PeerRemoved(id) => {
            if has_available_screen(snapshot, &id) {
                if let Some(peer) = snapshot.peers.get_mut(&id) {
                    peer.discovered = false;
                    peer.capabilities = None;
                }
            } else {
                snapshot.peers.remove(&id);
            }
        }
        NetworkEvent::InboundCount(count) => snapshot.inbound_sessions = count,
        NetworkEvent::InboundRejected => {
            snapshot.nearby_issue = Some(NearbyIssue::DeviceRejected);
        }
        NetworkEvent::Screen(update) => {
            watch_withdrawn = (update.view.availability == ScreenAvailability::Withdrawn
                || update.replaced)
                && snapshot.media_owner == Some(MediaOwner::Watch)
                && snapshot.media_source == MediaSource::Nearby
                && snapshot.media_path.as_deref() == Some(update.path.as_str())
                && matches!(
                    snapshot.media.phase(),
                    MediaPhase::PreparingWatch | MediaPhase::Watching
                );
            let peer_id = update.view.peer_id.clone();
            let available = update.view.availability == ScreenAvailability::Available;
            tracing::debug!(
                available,
                revision = update.view.revision,
                replaced = update.replaced,
                media_idle = snapshot.media.phase() == MediaPhase::Idle,
                "Nearby screen update applied to runtime snapshot"
            );
            snapshot.remote_screens.insert(update.path, update.view);
            if available && !snapshot.peers.contains_key(&peer_id) {
                // Route availability is independent of mDNS presence and inbound attribution.
                let ordinal = snapshot
                    .peers
                    .values()
                    .map(|peer| peer.ordinal)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1);
                snapshot.peers.insert(
                    peer_id.clone(),
                    PeerSnapshot {
                        capabilities: None,
                        bandwidth: Default::default(),
                        ordinal,
                        discovered: false,
                        session: PeerSession::Waiting,
                    },
                );
            }
            if !available
                && snapshot.peers.get(&peer_id).is_some_and(|peer| {
                    !moqcast_lan_state::Peer {
                        discovered: peer.discovered,
                        connection: peer.session.connection(),
                        available: false,
                    }
                    .visible()
                })
            {
                snapshot.peers.remove(&peer_id);
            }
        }
        NetworkEvent::DiscoveryStopped => {
            for peer in snapshot.peers.values_mut() {
                peer.capabilities = None;
            }
            snapshot
                .discovery
                .apply(discovery_generation, DiscoveryPhase::Failed);
            snapshot.nearby_issue = Some(NearbyIssue::DiscoveryStopped);
        }
        NetworkEvent::ListenerStopped => {
            snapshot
                .session
                .apply(session_generation, SessionPhase::Failed);
            snapshot.nearby_issue = Some(NearbyIssue::ListenerStopped);
        }
    }
    watch_withdrawn
}

fn has_available_screen(snapshot: &AppSnapshot, peer_id: &str) -> bool {
    snapshot.remote_screens.values().any(|screen| {
        screen.peer_id == peer_id && screen.availability == ScreenAvailability::Available
    })
}

fn finish_initial_scan(snapshot: &mut AppSnapshot, generation: Generation, finished: &mut bool) {
    *finished = true;
    refresh_discovery_result(snapshot, generation, *finished);
}

fn refresh_discovery_result(
    snapshot: &mut AppSnapshot,
    generation: Generation,
    initial_scan_finished: bool,
) {
    if !initial_scan_finished
        || matches!(
            snapshot.discovery.phase(),
            DiscoveryPhase::Failed | DiscoveryPhase::Stopped
        )
    {
        return;
    }
    let phase = if snapshot.peers.values().any(|peer| peer.discovered) {
        DiscoveryPhase::Ready
    } else {
        DiscoveryPhase::Empty
    };
    snapshot.discovery.apply(generation, phase);
}

fn stop_snapshot(
    snapshot: &mut AppSnapshot,
    snapshot_tx: &watch::Sender<Arc<AppSnapshot>>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) {
    snapshot.local_peer_id = None;
    snapshot.runtime.begin(RuntimePhase::Stopped);
    snapshot.discovery.begin(DiscoveryPhase::Stopped);
    snapshot.session.begin(SessionPhase::Stopped);
    let error = snapshot.media_error.take();
    snapshot.clear_media(MediaPhase::Idle, error);
    publish_snapshot(snapshot_tx, snapshot, wake);
    tracing::info!(stage = "shutdown", "macOS runtime owner stopped");
}

fn suspend_snapshot(
    snapshot: &mut AppSnapshot,
    snapshot_tx: &watch::Sender<Arc<AppSnapshot>>,
    wake: &Arc<dyn Fn() + Send + Sync>,
) {
    snapshot.local_peer_id = None;
    snapshot.runtime.begin(RuntimePhase::Suspended);
    snapshot.discovery.begin(DiscoveryPhase::Stopped);
    snapshot.session.begin(SessionPhase::Stopped);
    snapshot.peers.clear();
    snapshot.remote_screens.clear();
    snapshot.inbound_sessions = 0;
    snapshot.nearby_issue = None;
    publish_snapshot(snapshot_tx, snapshot, wake);
    tracing::info!(stage = "suspend", "macOS runtime owner suspended");
}

fn publish_snapshot(
    snapshot_tx: &watch::Sender<Arc<AppSnapshot>>,
    snapshot: &AppSnapshot,
    wake: &Arc<dyn Fn() + Send + Sync>,
) {
    snapshot_tx.send_replace(Arc::new(snapshot.clone()));
    wake();
}

fn local_device_name() -> Option<String> {
    let value = std::env::var("HOSTNAME").ok()?;
    let name = value
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>()
        .trim()
        .trim_end_matches(".local")
        .chars()
        .take(80)
        .collect::<String>();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::DialRole;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Phase {
        Idle,
        Starting,
        Ready,
        Failed,
    }

    #[test]
    fn shared_policy_watch_uses_route_and_owner_not_global_connection_count() {
        let mut snapshot = AppSnapshot::default();
        snapshot.session.begin(SessionPhase::Listening);
        let path = crate::contract::screen_path("peer");
        snapshot.peers.insert(
            "peer".into(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: false,
                session: PeerSession::Waiting,
            },
        );
        snapshot.remote_screens.insert(
            path.clone(),
            ScreenView {
                revision: 0,
                peer_id: "peer".into(),
                availability: ScreenAvailability::Available,
            },
        );
        assert_eq!(snapshot.inbound_sessions, 0);
        assert!(snapshot.can_watch("peer", &path));
        assert!(snapshot.access().publish());
        snapshot.nearby_stopping = true;
        assert!(!snapshot.can_watch("peer", &path));
        assert!(!snapshot.access().publish());
        snapshot.nearby_stopping = false;
        snapshot.session.begin(SessionPhase::Stopped);
        snapshot.inbound_sessions = 5;
        assert!(!snapshot.can_watch("peer", &path));
    }

    #[test]
    fn shared_policy_off_rejects_retained_route() {
        let mut snapshot = AppSnapshot::default();
        snapshot.discovery.begin(DiscoveryPhase::Stopped);
        snapshot.session.begin(SessionPhase::Stopped);
        snapshot.peers.insert(
            "peer".into(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: false,
                session: PeerSession::Waiting,
            },
        );
        let path = crate::contract::screen_path("peer");
        snapshot.remote_screens.insert(
            path.clone(),
            ScreenView {
                revision: 0,
                peer_id: "peer".into(),
                availability: ScreenAvailability::Available,
            },
        );
        assert!(!snapshot.can_watch("peer", &path));
    }

    #[test]
    fn beginning_a_new_operation_advances_generation() {
        let mut lifecycle = Lifecycle::new(Phase::Idle);
        let first = lifecycle.begin(Phase::Starting);
        let second = lifecycle.begin(Phase::Starting);

        assert_ne!(first, second);
    }

    #[test]
    fn stale_events_cannot_override_the_current_phase() {
        let mut lifecycle = Lifecycle::new(Phase::Idle);
        let stale = lifecycle.begin(Phase::Starting);
        let current = lifecycle.begin(Phase::Starting);

        assert!(!lifecycle.apply(stale, Phase::Failed));
        assert!(lifecycle.apply(current, Phase::Ready));
        assert_eq!(lifecycle.phase(), Phase::Ready);
    }

    #[test]
    fn failed_network_start_is_truthful_and_still_shuts_down() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("test runtime")
            .block_on(async {
                let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
                let (_system_events, system_event_rx) = mpsc::unbounded_channel();
                let (snapshot_tx, mut snapshot_rx) =
                    watch::channel(Arc::new(AppSnapshot::default()));
                let (frames, _) = watch::channel(None);
                let start: NetworkStart =
                    Arc::new(|| Box::pin(async { Err(NearbyIssue::LocalNetworkUnavailable) }));
                let owner = run(
                    command_rx,
                    system_event_rx,
                    snapshot_tx,
                    frames,
                    playback::Owner::default(),
                    start,
                    Arc::new(|| {}),
                );
                let observe = async move {
                    loop {
                        snapshot_rx.changed().await.expect("startup snapshot");
                        if snapshot_rx.borrow().discovery.phase() == DiscoveryPhase::Failed {
                            break;
                        }
                    }
                    let snapshot = snapshot_rx.borrow().clone();
                    assert_eq!(snapshot.runtime.phase(), RuntimePhase::Ready);
                    assert_eq!(snapshot.runtime.generation().value(), 1);
                    assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Failed);
                    assert_eq!(snapshot.session.phase(), SessionPhase::Failed);
                    assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
                    assert_eq!(snapshot.capture.phase(), CapabilityPhase::Available);
                    assert_eq!(snapshot.decoder.phase(), CapabilityPhase::Available);

                    commands
                        .send(RuntimeCommand::Shutdown)
                        .await
                        .expect("shutdown command");
                };
                tokio::join!(owner, observe);
            });
    }

    #[test]
    fn shutdown_joins_the_owner_and_publishes_stopped() {
        let mut runtime = RuntimeOwner::start_with(
            || async { Err(NearbyIssue::LocalNetworkUnavailable) },
            || {},
        )
        .expect("runtime starts");
        runtime.shutdown();

        assert_eq!(runtime.snapshot().runtime.phase(), RuntimePhase::Stopped);
        assert_eq!(
            runtime.snapshot().discovery.phase(),
            DiscoveryPhase::Stopped
        );
        assert_eq!(runtime.snapshot().session.phase(), SessionPhase::Stopped);
    }

    #[test]
    fn failed_network_owner_restarts_only_after_an_explicit_command() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("test runtime")
            .block_on(async {
                let attempts = Arc::new(AtomicUsize::new(0));
                let start: NetworkStart = {
                    let attempts = attempts.clone();
                    Arc::new(move || {
                        attempts.fetch_add(1, Ordering::SeqCst);
                        Box::pin(async { Err(NearbyIssue::LocalNetworkUnavailable) })
                    })
                };
                let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
                let (_system_events, system_event_rx) = mpsc::unbounded_channel();
                let (snapshot_tx, mut snapshot_rx) =
                    watch::channel(Arc::new(AppSnapshot::default()));
                let (frames, _) = watch::channel(None);
                let owner = run(
                    command_rx,
                    system_event_rx,
                    snapshot_tx,
                    frames,
                    playback::Owner::default(),
                    start,
                    Arc::new(|| {}),
                );
                let observe = async move {
                    loop {
                        snapshot_rx.changed().await.expect("first failure");
                        if snapshot_rx.borrow().discovery.phase() == DiscoveryPhase::Failed {
                            break;
                        }
                    }
                    let first_generation = snapshot_rx.borrow().discovery.generation();
                    assert_eq!(attempts.load(Ordering::SeqCst), 1);

                    commands
                        .send(RuntimeCommand::RestartNetwork)
                        .await
                        .expect("restart command");
                    loop {
                        snapshot_rx.changed().await.expect("second failure");
                        let snapshot = snapshot_rx.borrow();
                        if snapshot.discovery.phase() == DiscoveryPhase::Failed
                            && snapshot.discovery.generation() != first_generation
                        {
                            break;
                        }
                    }
                    assert_eq!(attempts.load(Ordering::SeqCst), 2);
                    commands
                        .send(RuntimeCommand::Shutdown)
                        .await
                        .expect("shutdown command");
                };
                tokio::join!(owner, observe);
            });
    }

    #[test]
    fn shutdown_waits_for_the_current_start_owner_to_drop() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc as std_mpsc;

        struct DropSignal(Arc<AtomicBool>);

        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let (entered_tx, entered_rx) = std_mpsc::channel();
        let dropped = Arc::new(AtomicBool::new(false));
        let mut runtime = RuntimeOwner::start_with(
            {
                let dropped = dropped.clone();
                move || {
                    let entered_tx = entered_tx.clone();
                    let dropped = dropped.clone();
                    async move {
                        let _drop = DropSignal(dropped);
                        entered_tx.send(()).expect("start entered");
                        std::future::pending::<Result<network::Services, NearbyIssue>>().await
                    }
                }
            },
            || {},
        )
        .expect("runtime starts");
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("start future was polled");

        runtime.shutdown();

        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(runtime.snapshot().runtime.phase(), RuntimePhase::Stopped);
    }

    #[test]
    fn restart_drops_a_pending_start_and_advances_network_generation() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::mpsc as std_mpsc;

        struct DropSignal(Arc<AtomicBool>);

        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let attempts = Arc::new(AtomicUsize::new(0));
        let first_dropped = Arc::new(AtomicBool::new(false));
        let (first_entered_tx, first_entered_rx) = std_mpsc::channel();
        let (second_started_tx, second_started_rx) = std_mpsc::channel();
        let (wake_tx, wake_rx) = std_mpsc::channel();
        let mut runtime = RuntimeOwner::start_with(
            {
                let attempts = attempts.clone();
                let first_dropped = first_dropped.clone();
                move || {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    let first_dropped = first_dropped.clone();
                    let first_entered_tx = first_entered_tx.clone();
                    let second_started_tx = second_started_tx.clone();
                    async move {
                        if attempt == 0 {
                            let _drop = DropSignal(first_dropped);
                            first_entered_tx.send(()).expect("first start entered");
                            std::future::pending::<()>().await;
                            unreachable!();
                        }
                        second_started_tx.send(()).expect("second start invoked");
                        Err(NearbyIssue::LocalNetworkUnavailable)
                    }
                }
            },
            move || {
                let _ = wake_tx.send(());
            },
        )
        .expect("runtime starts");
        first_entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first start future was polled");
        let first_generation = runtime.snapshot().discovery.generation();

        assert!(runtime.restart_network());
        second_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("restart invoked the factory again");
        while runtime.snapshot().discovery.phase() != DiscoveryPhase::Failed {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("restart snapshot");
        }

        assert!(first_dropped.load(Ordering::SeqCst));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_ne!(runtime.snapshot().discovery.generation(), first_generation);
        runtime.shutdown();
    }

    #[test]
    fn turning_off_nearby_drops_pending_start_and_waits_for_restart() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::mpsc as std_mpsc;

        struct DropSignal(Arc<AtomicBool>);

        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let attempts = Arc::new(AtomicUsize::new(0));
        let first_dropped = Arc::new(AtomicBool::new(false));
        let (first_entered_tx, first_entered_rx) = std_mpsc::channel();
        let (second_started_tx, second_started_rx) = std_mpsc::channel();
        let (wake_tx, wake_rx) = std_mpsc::channel();
        let mut runtime = RuntimeOwner::start_with(
            {
                let attempts = attempts.clone();
                let first_dropped = first_dropped.clone();
                move || {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    let first_dropped = first_dropped.clone();
                    let first_entered_tx = first_entered_tx.clone();
                    let second_started_tx = second_started_tx.clone();
                    async move {
                        if attempt == 0 {
                            let _drop = DropSignal(first_dropped);
                            first_entered_tx.send(()).expect("first start entered");
                            std::future::pending::<()>().await;
                            unreachable!();
                        }
                        second_started_tx.send(()).expect("second start invoked");
                        Err(NearbyIssue::LocalNetworkUnavailable)
                    }
                }
            },
            move || {
                let _ = wake_tx.send(());
            },
        )
        .expect("runtime starts");
        first_entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first start future was polled");

        assert!(runtime.stop_network());
        while runtime.snapshot().discovery.phase() != DiscoveryPhase::Stopped {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("stopped snapshot");
        }

        assert!(first_dropped.load(Ordering::SeqCst));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.snapshot().session.phase(), SessionPhase::Stopped);
        assert!(runtime.snapshot().local_peer_id.is_none());
        assert!(second_started_rx.try_recv().is_err());

        let lifecycle = runtime.system_lifecycle();
        assert!(lifecycle.suspend());
        while runtime.snapshot().runtime.phase() != RuntimePhase::Suspended {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("suspended snapshot");
        }
        assert!(lifecycle.resume());
        while runtime.snapshot().runtime.phase() != RuntimePhase::Ready {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("resumed stopped snapshot");
        }
        assert_eq!(
            runtime.snapshot().discovery.phase(),
            DiscoveryPhase::Stopped
        );
        assert_eq!(runtime.snapshot().session.phase(), SessionPhase::Stopped);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert!(second_started_rx.try_recv().is_err());

        assert!(runtime.restart_network());
        second_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("explicit restart invoked the factory again");
        while runtime.snapshot().discovery.phase() != DiscoveryPhase::Failed {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("restart snapshot");
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        runtime.shutdown();
    }

    #[test]
    fn suspend_resume_is_idempotent_while_network_start_is_pending() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::mpsc as std_mpsc;

        struct DropSignal(Arc<AtomicBool>);

        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let attempts = Arc::new(AtomicUsize::new(0));
        let first_dropped = Arc::new(AtomicBool::new(false));
        let (first_entered_tx, first_entered_rx) = std_mpsc::channel();
        let (second_started_tx, second_started_rx) = std_mpsc::channel();
        let (wake_tx, wake_rx) = std_mpsc::channel();
        let mut runtime = RuntimeOwner::start_with(
            {
                let attempts = attempts.clone();
                let first_dropped = first_dropped.clone();
                move || {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    let first_dropped = first_dropped.clone();
                    let first_entered_tx = first_entered_tx.clone();
                    let second_started_tx = second_started_tx.clone();
                    async move {
                        if attempt == 0 {
                            let _drop = DropSignal(first_dropped);
                            first_entered_tx.send(()).expect("first start entered");
                            std::future::pending::<()>().await;
                            unreachable!();
                        }
                        second_started_tx.send(()).expect("second start invoked");
                        Err(NearbyIssue::LocalNetworkUnavailable)
                    }
                }
            },
            move || {
                let _ = wake_tx.send(());
            },
        )
        .expect("runtime starts");
        let lifecycle = runtime.system_lifecycle();
        first_entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("first start future was polled");
        let first_generation = runtime.snapshot().discovery.generation();

        assert!(lifecycle.suspend());
        while runtime.snapshot().runtime.phase() != RuntimePhase::Suspended {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("suspended snapshot");
        }
        assert!(first_dropped.load(Ordering::SeqCst));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        assert!(lifecycle.suspend());
        assert!(lifecycle.resume());
        second_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("resume invoked the factory once");
        while runtime.snapshot().discovery.phase() != DiscoveryPhase::Failed {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("resumed snapshot");
        }

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_ne!(runtime.snapshot().discovery.generation(), first_generation);
        runtime.shutdown();
    }

    #[test]
    fn system_lifecycle_does_not_wait_for_the_bounded_command_queue() {
        let (commands, _command_rx) = mpsc::channel(1);
        commands
            .try_send(RuntimeCommand::RestartNetwork)
            .expect("command queue filled");
        let (events, mut event_rx) = mpsc::unbounded_channel();
        let lifecycle = SystemLifecycle { events };

        assert!(lifecycle.suspend());
        assert!(lifecycle.resume());
        assert_eq!(event_rx.try_recv(), Ok(SystemEvent::Suspend));
        assert_eq!(event_rx.try_recv(), Ok(SystemEvent::Resume));

        drop(event_rx);
        assert!(!lifecycle.suspend());
    }

    #[test]
    fn stale_network_generation_cannot_mutate_snapshot() {
        let mut snapshot = AppSnapshot {
            local_peer_id: Some("previous-run".to_owned()),
            ..AppSnapshot::default()
        };
        let stale = begin_network_start(&mut snapshot);
        assert!(snapshot.local_peer_id.is_none());
        apply_network_event(
            &mut snapshot,
            stale.discovery,
            stale.session,
            NetworkEvent::InboundCount(4),
        );
        assert_eq!(snapshot.inbound_sessions, 4);

        let current = begin_network_start(&mut snapshot);
        snapshot.inbound_sessions = 2;
        assert!(!mark_network_failed(
            &mut snapshot,
            stale,
            NearbyIssue::ServicesStopped,
        ));

        apply_network_event(
            &mut snapshot,
            stale.discovery,
            stale.session,
            NetworkEvent::InboundCount(9),
        );

        assert_eq!(snapshot.inbound_sessions, 2);
        assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Starting);
        assert_eq!(snapshot.session.phase(), SessionPhase::Starting);
        assert_eq!(snapshot.discovery.generation(), current.discovery);
        assert_eq!(snapshot.session.generation(), current.session);
    }

    #[test]
    fn failed_network_start_clears_the_current_run_peer_id() {
        let mut snapshot = AppSnapshot::default();
        let generation = begin_network_start(&mut snapshot);
        snapshot.local_peer_id = Some("failed-run".to_owned());

        assert!(mark_network_failed(
            &mut snapshot,
            generation,
            NearbyIssue::ServicesStopped,
        ));
        assert!(snapshot.local_peer_id.is_none());
    }

    #[test]
    fn explicit_network_stop_clears_discovery_state_and_advances_generations() {
        let mut snapshot = AppSnapshot::default();
        let discovery = snapshot.discovery.begin(DiscoveryPhase::Ready);
        let session = snapshot.session.begin(SessionPhase::Listening);
        snapshot.local_peer_id = Some("local-peer".to_owned());
        snapshot.inbound_sessions = 2;
        snapshot.nearby_issue = Some(NearbyIssue::DeviceRejected);
        snapshot.peers.insert(
            "remote-peer".to_owned(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Connected,
            },
        );
        snapshot.remote_screens.insert(
            crate::contract::screen_path("remote-peer"),
            ScreenView {
                revision: 0,
                peer_id: "remote-peer".to_owned(),
                availability: ScreenAvailability::Available,
            },
        );

        mark_network_stopped(&mut snapshot);

        assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Stopped);
        assert_eq!(snapshot.session.phase(), SessionPhase::Stopped);
        assert_ne!(snapshot.discovery.generation(), discovery);
        assert_ne!(snapshot.session.generation(), session);
        assert!(snapshot.local_peer_id.is_none());
        assert!(snapshot.peers.is_empty());
        assert!(snapshot.remote_screens.is_empty());
        assert_eq!(snapshot.inbound_sessions, 0);
        assert!(snapshot.nearby_issue.is_none());
    }

    #[test]
    fn active_network_turn_off_tears_down_media_before_services_and_stopped_state() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("test runtime")
            .block_on(async {
                use std::sync::atomic::{AtomicBool, Ordering};

                let mut snapshot = AppSnapshot::default();
                snapshot.discovery.begin(DiscoveryPhase::Scanning);
                snapshot.session.begin(SessionPhase::Listening);
                snapshot.media.begin(MediaPhase::Watching);
                let mut playback = playback::Owner::default();
                let mut publication = publication::Owner::default();
                let frame = Arc::new(PlaybackFrame {
                    identity: crate::playback::FrameIdentity {
                        view_generation: 1,
                        decoder_generation: 1,
                        sequence: 1,
                    },
                    display_width: 2,
                    display_height: 2,
                    video: moq_video::Frame::new(
                        moq_net::Timestamp::ZERO,
                        moq_video::Surface::rgba(
                            &[0, 0, 0, 255].repeat(4),
                            moq_video::Size::new(2, 2),
                        )
                        .unwrap(),
                    ),
                    quarter_turns: 0,
                    flip: false,
                    #[cfg(feature = "app")]
                    nearby: None,
                    presentation_error: None,
                });
                let (frames, frame_rx) = watch::channel(Some(frame));
                let services_stopped = Arc::new(AtomicBool::new(false));

                complete_network_turn_off(
                    &mut snapshot,
                    &mut playback,
                    &mut publication,
                    &frames,
                    {
                        let services_stopped = services_stopped.clone();
                        move || async move {
                            assert!(frame_rx.borrow().is_none());
                            tokio::task::yield_now().await;
                            services_stopped.store(true, Ordering::SeqCst);
                            Ok(())
                        }
                    },
                )
                .await;

                assert!(services_stopped.load(Ordering::SeqCst));
                assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Stopped);
                assert_eq!(snapshot.session.phase(), SessionPhase::Stopped);
                assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
            });
    }

    #[tokio::test]
    async fn cleanup_regression_failed_watch_stop_remains_recoverable() {
        let mut snapshot = AppSnapshot::default();
        snapshot.session.begin(SessionPhase::Listening);
        let old = snapshot.begin_watch("peer", "moqcast.screen/peer").unwrap();
        let mut playback = playback::Owner::with_task_for_test(tokio::spawn(async {
            panic!("injected playback cleanup failure");
        }));
        let (frames, _) = watch::channel(None);
        stop_watch(&mut snapshot, &mut playback, &frames).await;
        assert_eq!(snapshot.media.phase(), MediaPhase::Failed);
        assert!(
            snapshot
                .media_error
                .as_deref()
                .unwrap()
                .contains("injected playback cleanup")
        );
        assert_eq!(snapshot.media_owner, Some(MediaOwner::Watch));
        assert_eq!(snapshot.media_path.as_deref(), Some("moqcast.screen/peer"));
        assert!(!snapshot.access().publish());
        assert!(!snapshot.playback_ended(old, Ok(WatchEnd::CatalogEnded)));
        stop_watch(&mut snapshot, &mut playback, &frames).await;
        assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
        assert!(snapshot.media_error.is_none());
        assert!(snapshot.access().publish());
        let next = snapshot.begin_watch("peer", "moqcast.screen/peer").unwrap();
        assert_ne!(old, next);
        assert!(!snapshot.playback_ended(old, Err("late old task".into())));
        assert_eq!(snapshot.media.phase(), MediaPhase::PreparingWatch);
    }

    #[tokio::test]
    async fn cleanup_regression_failed_playback_shutdown_allows_lan_restart() {
        let mut snapshot = AppSnapshot::default();
        snapshot.session.begin(SessionPhase::Listening);
        snapshot.begin_watch("peer", "moqcast.screen/peer").unwrap();
        let mut playback = playback::Owner::with_task_for_test(tokio::spawn(async {
            panic!("injected playback cleanup failure");
        }));
        let mut publication = publication::Owner::default();
        let (frames, _) = watch::channel(None);
        complete_network_turn_off(
            &mut snapshot,
            &mut playback,
            &mut publication,
            &frames,
            || async { Err("injected listener cleanup failure".into()) },
        )
        .await;
        assert_eq!(snapshot.nearby_issue, Some(NearbyIssue::ShutdownFailed));
        let error = snapshot.media_error.as_deref().unwrap();
        assert!(error.contains("playback cleanup"));
        assert!(error.contains("listener cleanup"));
        assert!(!snapshot.nearby_stopping);
        assert_eq!(snapshot.media_owner, None);
        assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
        let generations = begin_network_start(&mut snapshot);
        snapshot
            .session
            .apply(generations.session, SessionPhase::Listening);
        assert!(snapshot.access().publish());
        assert!(
            snapshot
                .begin_watch("peer", "moqcast.screen/peer")
                .is_some()
        );
        assert!(playback.stop().await.is_ok());
    }

    #[tokio::test]
    async fn shutdown_service_failure_is_visible_after_media_cleanup() {
        let mut snapshot = AppSnapshot::default();
        let mut playback = playback::Owner::default();
        let mut publication = publication::Owner::default();
        let (frames, _) = watch::channel(None);
        complete_network_turn_off(
            &mut snapshot,
            &mut playback,
            &mut publication,
            &frames,
            || async { Err("injected listener cleanup failure".into()) },
        )
        .await;
        assert_eq!(snapshot.nearby_issue, Some(NearbyIssue::ShutdownFailed));
        assert!(
            snapshot
                .media_error
                .as_deref()
                .unwrap()
                .contains("listener cleanup")
        );
        assert!(!snapshot.nearby_stopping);
    }

    #[tokio::test]
    async fn nearby_contract_off_waits_for_service_shutdown_completion() {
        let mut snapshot = AppSnapshot::default();
        snapshot.discovery.begin(DiscoveryPhase::Scanning);
        snapshot.session.begin(SessionPhase::Listening);
        let mut playback = playback::Owner::default();
        let mut publication = publication::Owner::default();
        let (frames, _) = watch::channel(None);
        let (finish, finished) = tokio::sync::oneshot::channel();
        {
            let mut stop = std::pin::pin!(complete_network_turn_off(
                &mut snapshot,
                &mut playback,
                &mut publication,
                &frames,
                || async move {
                    finished.await.unwrap();
                    Ok(())
                },
            ));
            std::future::poll_fn(|cx| {
                assert!(std::future::Future::poll(stop.as_mut(), cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            finish.send(()).unwrap();
            stop.await;
        }
        assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Stopped);
        assert_eq!(snapshot.session.phase(), SessionPhase::Stopped);
    }

    #[test]
    fn lost_presence_does_not_override_a_healthy_session() {
        let mut snapshot = AppSnapshot::default();
        let discovery = snapshot.discovery.begin(DiscoveryPhase::Scanning);
        let session = snapshot.session.begin(SessionPhase::Listening);
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Peer(network::PeerStatus {
                capabilities: None,
                bandwidth: Default::default(),
                id: "internal-peer".to_owned(),
                ordinal: 1,
                discovered: false,
                role: DialRole::Active,
                session: PeerSession::Connected,
                transport_generation: Some(3),
            }),
        );

        let peer = snapshot.peers.get("internal-peer").expect("retained peer");
        assert!(!peer.discovered);
        assert_eq!(peer.session, PeerSession::Connected);
    }

    #[test]
    fn screen_availability_does_not_override_presence_or_session() {
        let mut snapshot = AppSnapshot::default();
        let discovery = snapshot.discovery.begin(DiscoveryPhase::Scanning);
        let session = snapshot.session.begin(SessionPhase::Listening);
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Peer(network::PeerStatus {
                capabilities: None,
                bandwidth: Default::default(),
                id: "internal-peer".to_owned(),
                ordinal: 1,
                discovered: false,
                role: DialRole::Active,
                session: PeerSession::Connected,
                transport_generation: Some(3),
            }),
        );
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Screen(crate::remote::Update {
                replaced: false,
                path: crate::contract::screen_path("internal-peer"),
                view: ScreenView {
                    revision: 0,
                    peer_id: "internal-peer".to_owned(),
                    availability: ScreenAvailability::Available,
                },
            }),
        );

        let peer = snapshot.peers.get("internal-peer").expect("retained peer");
        assert!(!peer.discovered);
        assert_eq!(peer.session, PeerSession::Connected);
        assert_eq!(
            snapshot.remote_screens["moqcast.screen/internal-peer"].availability,
            ScreenAvailability::Available
        );
    }

    #[test]
    fn peer_removal_keeps_an_available_screen_until_withdrawal() {
        let mut snapshot = AppSnapshot::default();
        let discovery = snapshot.discovery.begin(DiscoveryPhase::Scanning);
        let session = snapshot.session.begin(SessionPhase::Listening);
        let path = crate::contract::screen_path("passive-peer");
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Peer(network::PeerStatus {
                capabilities: None,
                bandwidth: Default::default(),
                id: "passive-peer".to_owned(),
                ordinal: 1,
                discovered: true,
                role: DialRole::Passive,
                session: PeerSession::Waiting,
                transport_generation: None,
            }),
        );
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Screen(crate::remote::Update {
                replaced: false,
                path: path.clone(),
                view: ScreenView {
                    revision: 0,
                    peer_id: "passive-peer".to_owned(),
                    availability: ScreenAvailability::Available,
                },
            }),
        );

        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::PeerRemoved("passive-peer".to_owned()),
        );
        assert!(snapshot.can_watch("passive-peer", &path));
        assert!(!snapshot.peers["passive-peer"].discovered);

        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Screen(crate::remote::Update {
                replaced: false,
                path,
                view: ScreenView {
                    revision: 0,
                    peer_id: "passive-peer".to_owned(),
                    availability: ScreenAvailability::Withdrawn,
                },
            }),
        );
        assert!(!snapshot.peers.contains_key("passive-peer"));
    }

    #[test]
    fn nearby_contract_unrelated_inbound_does_not_retain_a_withdrawn_peer() {
        let mut snapshot = AppSnapshot::default();
        let discovery = snapshot.discovery.begin(DiscoveryPhase::Scanning);
        let session = snapshot.session.begin(SessionPhase::Listening);
        snapshot.inbound_sessions = 1;
        snapshot.peers.insert(
            "passive-peer".to_owned(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: false,
                session: PeerSession::Waiting,
            },
        );

        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Screen(crate::remote::Update {
                replaced: false,
                path: crate::contract::screen_path("passive-peer"),
                view: ScreenView {
                    revision: 0,
                    peer_id: "passive-peer".to_owned(),
                    availability: ScreenAvailability::Withdrawn,
                },
            }),
        );

        assert!(!snapshot.peers.contains_key("passive-peer"));
        assert_eq!(snapshot.inbound_sessions, 1);

        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::InboundCount(0),
        );
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::PeerRemoved("passive-peer".to_owned()),
        );
        assert!(!snapshot.peers.contains_key("passive-peer"));
    }

    #[test]
    fn nearby_contract_route_arriving_after_lost_restores_watch_without_claiming_identity() {
        let mut snapshot = AppSnapshot::default();
        let discovery = snapshot.discovery.begin(DiscoveryPhase::Scanning);
        let session = snapshot.session.begin(SessionPhase::Listening);
        snapshot.inbound_sessions = 1;
        snapshot.peers.insert(
            "peer".into(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Waiting,
            },
        );
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::PeerRemoved("peer".into()),
        );
        let path = crate::contract::screen_path("peer");
        apply_network_event(
            &mut snapshot,
            discovery,
            session,
            NetworkEvent::Screen(crate::remote::Update {
                replaced: false,
                path: path.clone(),
                view: ScreenView {
                    revision: 0,
                    peer_id: "peer".into(),
                    availability: ScreenAvailability::Available,
                },
            }),
        );
        assert!(snapshot.can_watch("peer", &path));
        assert!(!snapshot.peers["peer"].discovered);
        assert_eq!(snapshot.peers["peer"].session, PeerSession::Waiting);
    }

    #[test]
    fn waiting_peer_with_available_screen_can_watch() {
        let mut snapshot = AppSnapshot::default();
        snapshot.session.begin(SessionPhase::Listening);
        snapshot.peers.insert(
            "passive-peer".to_owned(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Waiting,
            },
        );
        let path = crate::contract::screen_path("passive-peer");
        snapshot.remote_screens.insert(
            path.clone(),
            ScreenView {
                revision: 0,
                peer_id: "passive-peer".to_owned(),
                availability: ScreenAvailability::Available,
            },
        );

        assert!(snapshot.can_watch("passive-peer", &path));
        assert_eq!(snapshot.peers["passive-peer"].session, PeerSession::Waiting);
    }

    #[test]
    fn peer_without_available_screen_cannot_watch() {
        let mut snapshot = AppSnapshot::default();
        snapshot.peers.insert(
            "passive-peer".to_owned(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Waiting,
            },
        );
        let path = crate::contract::screen_path("passive-peer");

        assert!(!snapshot.can_watch("passive-peer", &path));

        snapshot.remote_screens.insert(
            path.clone(),
            ScreenView {
                revision: 0,
                peer_id: "passive-peer".to_owned(),
                availability: ScreenAvailability::Unavailable,
            },
        );
        assert!(!snapshot.can_watch("passive-peer", &path));
    }

    #[cfg(all(feature = "app", target_arch = "aarch64"))]
    #[test]
    fn slide_channel_is_scoped_to_one_nearby_view() {
        let mut state = AppSnapshot::default();
        let (frames, _) = watch::channel(None);
        let first = state.begin_watch("peer", "moqcast.screen/peer").unwrap();
        let stopping = state.begin_stop_watch().unwrap();
        assert!(state.finish_stop_media(stopping));
        let second = state.begin_watch("peer", "moqcast.screen/peer").unwrap();
        let ready = |g: Generation| PlaybackEvent::SlidesReady {
            generation: g.value(),
            pages: playback::SlidePages(watch::channel(crate::slide_watch::Page::fixture()).1),
        };
        apply_playback_event(&mut state, &frames, ready(first));
        assert!(state.slides.is_none());
        apply_playback_event(&mut state, &frames, ready(second));
        assert_eq!(state.media.phase(), MediaPhase::Watching);
        assert!(state.slides.is_some());
        assert!(state.playback_ended(second, Ok(WatchEnd::CatalogEnded)));
        assert!(state.slides.is_none());
    }

    #[test]
    fn playback_generation_keeps_stale_decoder_events_out() {
        let mut snapshot = AppSnapshot::default();
        let first = snapshot
            .begin_watch("peer", "moqcast.screen/peer")
            .expect("first view");
        let stopping = snapshot.begin_stop_watch().expect("stop first view");
        assert!(snapshot.finish_stop_media(stopping));
        let second = snapshot
            .begin_watch("peer", "moqcast.screen/peer")
            .expect("second view");

        assert!(!snapshot.playback_started(first, "stale".to_owned(), 640, 360));
        assert!(snapshot.playback_started(second, "videotoolbox".to_owned(), 640, 360));
        assert!(!snapshot.playback_video_changed(
            first,
            "stale".to_owned(),
            "stale".to_owned(),
            320,
            180,
        ));
        assert!(snapshot.playback_video_changed(
            second,
            "videotoolbox".to_owned(),
            "avc1.640028".to_owned(),
            1920,
            1080,
        ));
        assert_eq!(snapshot.media.phase(), MediaPhase::Watching);
        assert_eq!(snapshot.media_decoder.as_deref(), Some("videotoolbox"));
        assert_eq!(snapshot.media_video_codec.as_deref(), Some("avc1.640028"));
        assert_eq!(
            (snapshot.media_width, snapshot.media_height),
            (Some(1920), Some(1080))
        );
    }

    #[test]
    fn remote_audio_failure_does_not_end_healthy_video_playback() {
        let mut snapshot = AppSnapshot::default();
        let generation = snapshot
            .begin_watch("peer", "moqcast.screen/peer")
            .expect("view");
        assert!(snapshot.playback_started(generation, "videotoolbox".to_owned(), 640, 360,));

        assert!(snapshot.playback_audio_changed(
            generation,
            playback::AudioSnapshot {
                phase: playback::AudioPhase::Failed,
                last_error: Some("default output unavailable".to_owned()),
                ..playback::AudioSnapshot::default()
            },
        ));

        assert_eq!(snapshot.media.phase(), MediaPhase::Watching);
        assert_eq!(snapshot.media_decoder.as_deref(), Some("videotoolbox"));
        assert_eq!(snapshot.watch_audio.phase, playback::AudioPhase::Failed);
    }

    #[test]
    fn stale_remote_audio_cannot_override_a_new_watch() {
        let mut snapshot = AppSnapshot::default();
        let first = snapshot
            .begin_watch("peer", "moqcast.screen/peer")
            .expect("first view");
        let stopping = snapshot.begin_stop_watch().expect("stop first view");
        assert!(snapshot.finish_stop_media(stopping));
        let second = snapshot
            .begin_watch("peer", "moqcast.screen/peer")
            .expect("second view");

        assert!(!snapshot.playback_audio_changed(
            first,
            playback::AudioSnapshot {
                phase: playback::AudioPhase::NoAudio,
                ..playback::AudioSnapshot::default()
            },
        ));
        assert!(snapshot.playback_audio_changed(
            second,
            playback::AudioSnapshot {
                phase: playback::AudioPhase::Pending,
                ..playback::AudioSnapshot::default()
            },
        ));
        assert_eq!(snapshot.watch_audio.phase, playback::AudioPhase::Pending);
    }

    #[test]
    fn failed_watch_requires_stop_before_retry() {
        let mut snapshot = AppSnapshot::default();
        let generation = snapshot
            .begin_watch("peer", "moqcast.screen/peer")
            .expect("first view");
        assert!(snapshot.playback_ended(generation, Err("decoder failed".to_owned())));

        assert!(
            snapshot
                .begin_watch("peer", "moqcast.screen/peer")
                .is_none()
        );
        let stopping = snapshot.begin_stop_watch().expect("stop failed view");
        assert!(snapshot.finish_stop_media(stopping));
        assert!(
            snapshot
                .begin_watch("peer", "moqcast.screen/peer")
                .is_some()
        );
    }

    #[test]
    fn stopping_watch_does_not_change_a_healthy_session() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        assert!(snapshot.set_share_system_audio(true));
        snapshot.peers.insert(
            "peer".to_owned(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Connected,
            },
        );
        snapshot
            .begin_watch("peer", "moqcast.screen/peer")
            .expect("view");
        snapshot.watch_audio = playback::AudioSnapshot {
            phase: playback::AudioPhase::PcmSubmitted,
            track: Some("audio".to_owned()),
            codec: Some("opus".to_owned()),
            sample_rate: Some(48_000),
            channels: Some(2),
            last_error: None,
        };
        let generation = snapshot.media.generation();
        assert!(snapshot.playback_video_changed(
            generation,
            "videotoolbox".to_owned(),
            "avc1.640028".to_owned(),
            1920,
            1080,
        ));
        let stopping = snapshot.begin_stop_watch().expect("stop");
        assert!(snapshot.finish_stop_media(stopping));

        assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
        assert_eq!(snapshot.peers["peer"].session, PeerSession::Connected);
        assert!(snapshot.share_system_audio);
        assert_eq!(snapshot.share_audio, ShareAudioPhase::Off);
        assert_eq!(snapshot.watch_audio, playback::AudioSnapshot::default());
        assert_eq!(snapshot.media_decoder, None);
        assert_eq!(snapshot.media_video_codec, None);
        assert_eq!((snapshot.media_width, snapshot.media_height), (None, None));
    }

    fn display_selection() -> ShareSelection {
        ShareSelection::Display {
            display_id: 7,
            primary: true,
            label: "Display 7".to_owned(),
        }
    }

    fn secondary_display_selection() -> ShareSelection {
        ShareSelection::Display {
            display_id: 8,
            primary: false,
            label: "Display 8".to_owned(),
        }
    }

    #[test]
    fn system_audio_is_opt_in_and_requires_the_primary_display() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        assert!(!snapshot.share_system_audio);
        assert!(snapshot.set_share_system_audio(true));
        assert!(snapshot.share_system_audio);

        assert!(snapshot.select_share_source(secondary_display_selection()));
        assert!(!snapshot.share_system_audio);
        assert!(!snapshot.set_share_system_audio(true));

        assert!(snapshot.select_share_source(ShareSelection::Window {
            window_id: 9,
            label: "Window".to_owned(),
        }));
        assert!(!snapshot.set_share_system_audio(true));
    }

    #[test]
    fn encoder_failure_releases_owner_and_preserves_draft_for_retry() {
        use crate::video_format::EncoderFailure;
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        assert!(snapshot.set_share_system_audio(true));
        let original = snapshot.begin_share().unwrap();
        let mut error = publication::Failure::pipeline("temporary encoder contention");
        error.encoder = Some(EncoderFailure::Busy);
        assert!(snapshot.publication_ended(original.generation, Err(error.clone())));
        assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
        assert_eq!(
            snapshot.failed_encoder,
            Some((original.generation.value(), EncoderFailure::Busy))
        );
        let retry = snapshot.begin_share().unwrap();
        assert_eq!(retry.selection, original.selection);
        assert!(retry.system_audio);
        assert!(!snapshot.publication_ended(original.generation, Err(error)));
        assert_eq!(snapshot.failed_encoder, None);
    }

    #[test]
    fn current_audio_failure_keeps_video_sharing_and_stale_failure_is_ignored() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        assert!(snapshot.set_share_system_audio(true));
        let start = snapshot.begin_share().expect("share starts");
        assert!(snapshot.publication_announced(
            start.generation,
            "moqcast.screen/current".to_owned(),
            publication::AudioStatus::Included,
        ));

        assert!(!snapshot.publication_audio_failed(
            Generation(start.generation.value() - 1),
            "stale".to_owned(),
        ));
        assert!(snapshot.publication_audio_failed(
            start.generation,
            "System audio is unavailable. Video sharing continues.".to_owned(),
        ));
        assert_eq!(snapshot.media.phase(), MediaPhase::Sharing);
        assert_eq!(
            snapshot.media_path.as_deref(),
            Some("moqcast.screen/current")
        );
        assert_eq!(snapshot.share_audio, ShareAudioPhase::Failed);
    }

    #[test]
    fn unavailable_audio_keeps_video_sharing_and_reports_the_reason() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        assert!(snapshot.set_share_system_audio(true));
        let start = snapshot.begin_share().expect("share starts");
        assert!(snapshot.publication_announced(
            start.generation,
            "moqcast.screen/current".to_owned(),
            publication::AudioStatus::Unavailable("main display required".to_owned()),
        ));

        assert_eq!(snapshot.media.phase(), MediaPhase::Sharing);
        assert_eq!(snapshot.share_audio, ShareAudioPhase::Failed);
        assert_eq!(
            snapshot.share_audio_error.as_deref(),
            Some("main display required")
        );
    }

    #[test]
    fn publication_failure_ends_the_audio_running_state() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        assert!(snapshot.set_share_system_audio(true));
        let start = snapshot.begin_share().expect("share starts");
        assert!(snapshot.publication_announced(
            start.generation,
            "moqcast.screen/current".to_owned(),
            publication::AudioStatus::Included,
        ));
        assert!(snapshot.publication_ended(
            start.generation,
            Err(publication::Failure::pipeline("video failed")),
        ));

        assert_eq!(snapshot.media.phase(), MediaPhase::Failed);
        assert!(snapshot.share_system_audio);
        assert_eq!(snapshot.share_audio, ShareAudioPhase::Off);
        assert!(snapshot.share_audio_error.is_none());
    }

    #[test]
    fn watch_and_share_have_one_media_owner() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        let share = snapshot.begin_share().expect("share starts").generation;
        assert_eq!(snapshot.media_owner, Some(MediaOwner::Share));
        assert!(
            snapshot
                .begin_watch("peer", "moqcast.screen/peer")
                .is_none()
        );
        assert!(!snapshot.playback_started(share, "stale".to_owned(), 640, 360));
    }

    #[test]
    fn stale_publication_events_cannot_override_a_new_media_generation() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        let first = snapshot.begin_share().expect("first share").generation;
        let stopping = snapshot.begin_stop_share().expect("stop first share");
        assert!(snapshot.finish_stop_media(stopping));
        let second = snapshot.begin_share().expect("second share").generation;

        assert!(!snapshot.publication_announced(
            first,
            "moqcast.screen/stale".to_owned(),
            publication::AudioStatus::Off,
        ));
        assert!(
            !snapshot
                .publication_ended(first, Err(publication::Failure::pipeline("stale failure")),)
        );
        assert_eq!(snapshot.media.phase(), MediaPhase::PreparingShare);
        assert!(snapshot.media_error.is_none());
        assert!(snapshot.publication_announced(
            second,
            "moqcast.screen/current".to_owned(),
            publication::AudioStatus::Off,
        ));
        assert_eq!(snapshot.media.phase(), MediaPhase::Sharing);
        assert_eq!(
            snapshot.media_path.as_deref(),
            Some("moqcast.screen/current")
        );
    }

    #[test]
    fn stopping_share_does_not_change_a_healthy_session() {
        let mut snapshot = AppSnapshot::default();
        let session_generation = snapshot.session.begin(SessionPhase::Listening);
        snapshot.peers.insert(
            "peer".to_owned(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Connected,
            },
        );
        assert!(snapshot.select_share_source(display_selection()));
        assert!(snapshot.set_share_system_audio(true));
        let start = snapshot.begin_share().expect("share");
        assert!(snapshot.publication_announced(
            start.generation,
            "moqcast.screen/current".to_owned(),
            publication::AudioStatus::Included,
        ));
        let stopping = snapshot.begin_stop_share().expect("stop share");
        assert!(snapshot.finish_stop_media(stopping));

        assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
        assert_eq!(snapshot.media_owner, None);
        assert_eq!(snapshot.session.phase(), SessionPhase::Listening);
        assert_eq!(snapshot.session.generation(), session_generation);
        assert_eq!(snapshot.peers["peer"].session, PeerSession::Connected);
        assert!(snapshot.share_selection.is_some());
        assert!(!snapshot.share_system_audio);
        assert_eq!(snapshot.share_audio, ShareAudioPhase::Off);
        assert!(snapshot.share_audio_error.is_none());
    }

    #[tokio::test]
    async fn nearby_watch_is_available_when_the_peer_starts_after_local_stop() {
        let mut snapshot = AppSnapshot::default();
        let discovery = snapshot.discovery.begin(DiscoveryPhase::Scanning);
        let session = snapshot.session.begin(SessionPhase::Listening);
        snapshot.peers.insert(
            "peer".into(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Connected,
            },
        );
        assert!(snapshot.select_share_source(display_selection()));
        for _ in 0..3 {
            let start = snapshot.begin_share().unwrap();
            assert!(snapshot.publication_announced(
                start.generation,
                crate::contract::screen_path("local"),
                publication::AudioStatus::Included,
            ));
            let stop = snapshot.begin_stop_share().unwrap();
            assert!(snapshot.finish_stop_media(stop));
        }

        let path = crate::contract::screen_path("peer");
        let origin = moq_tokio::origin::spawn();
        let mut directory = crate::remote::Directory::start(origin.clone(), "local".into());
        let route = origin.route(path.as_str(), Default::default()).unwrap();
        let (tx, rx) = watch::channel(Arc::new(snapshot.clone()));
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        assert!(!rx.borrow().can_watch("peer", &path));
        for available in [true, false] {
            if !available {
                route.withdraw();
            }
            let update = tokio::time::timeout(Duration::from_secs(3), directory.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(!apply_network_event(
                &mut snapshot,
                discovery,
                session,
                NetworkEvent::Screen(update),
            ));
            publish_snapshot(&tx, &snapshot, &wake);
            let view = rx.borrow();
            assert_eq!(view.can_watch("peer", &path), available);
            assert_eq!(view.peers.len(), 1);
            assert_eq!(view.session.generation(), session);
        }
        directory.stop().await.unwrap();
    }

    #[test]
    fn unavailable_share_source_requires_a_new_picker_selection() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        let generation = snapshot.begin_share().expect("share").generation;

        assert!(
            snapshot
                .publication_ended(generation, Err(publication::Failure::source_unavailable()),)
        );
        assert_eq!(snapshot.media.phase(), MediaPhase::Failed);
        assert!(snapshot.share_selection.is_none());
    }

    #[test]
    fn active_media_rejects_source_replacement() {
        let mut snapshot = AppSnapshot::default();
        assert!(snapshot.select_share_source(display_selection()));
        snapshot.begin_share().expect("share");

        assert!(!snapshot.select_share_source(ShareSelection::Window {
            window_id: 9,
            label: "Window".to_owned(),
        }));
        assert_eq!(
            snapshot.share_selection.as_ref().map(ShareSelection::label),
            Some("Display 7")
        );
    }
}

#[cfg(test)]
mod suspended_nearby_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Poll;

    struct PendingStart {
        dropped: Arc<AtomicUsize>,
        stop_on_drop: Option<mpsc::Sender<RuntimeCommand>>,
        resume_on_drop: Option<mpsc::UnboundedSender<SystemEvent>>,
    }

    impl Drop for PendingStart {
        fn drop(&mut self) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
            if let Some(commands) = &self.stop_on_drop {
                commands.try_send(RuntimeCommand::StopNetwork).unwrap();
            }
            if let Some(events) = &self.resume_on_drop {
                events.send(SystemEvent::Resume).unwrap();
            }
        }
    }

    struct Harness {
        commands: mpsc::Sender<RuntimeCommand>,
        events: mpsc::UnboundedSender<SystemEvent>,
        snapshot: watch::Receiver<Arc<AppSnapshot>>,
        attempts: Arc<AtomicUsize>,
        dropped: Arc<AtomicUsize>,
        owner: Pin<Box<dyn Future<Output = ()>>>,
    }

    impl Harness {
        fn new(stop_during_teardown: bool) -> Self {
            let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
            let (events, event_rx) = mpsc::unbounded_channel();
            let (snapshots, snapshot) = watch::channel(Arc::new(AppSnapshot::default()));
            let (frames, _) = watch::channel(None);
            let attempts = Arc::new(AtomicUsize::new(0));
            let dropped = Arc::new(AtomicUsize::new(0));
            let start: NetworkStart = Arc::new({
                let attempts = attempts.clone();
                let dropped = dropped.clone();
                let commands = commands.clone();
                let events = events.clone();
                move || {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    let guard = PendingStart {
                        dropped: dropped.clone(),
                        stop_on_drop: (stop_during_teardown && attempt == 0)
                            .then(|| commands.clone()),
                        resume_on_drop: (stop_during_teardown && attempt == 0)
                            .then(|| events.clone()),
                    };
                    Box::pin(async move {
                        let _guard = guard;
                        std::future::pending().await
                    })
                }
            });
            Self {
                commands,
                events,
                snapshot,
                attempts,
                dropped,
                owner: Box::pin(run(
                    command_rx,
                    event_rx,
                    snapshots,
                    frames,
                    playback::Owner::default(),
                    start,
                    Arc::new(|| {}),
                )),
            }
        }

        async fn settle(&mut self) {
            // Poll the real owner until its channels/start future are pending; no clock or sleeps.
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(self.owner.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
        }

        fn command(&self, command: RuntimeCommand) {
            self.commands.try_send(command).unwrap();
        }

        fn event(&self, event: SystemEvent) {
            self.events.send(event).unwrap();
        }

        fn assert_off(&self, attempts: usize) {
            let snapshot = self.snapshot.borrow();
            assert_eq!(
                self.attempts.load(Ordering::SeqCst),
                attempts,
                "Nearby was started despite Off intent"
            );
            assert_eq!(snapshot.runtime.phase(), RuntimePhase::Ready);
            assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Stopped);
            assert_eq!(snapshot.session.phase(), SessionPhase::Stopped);
            assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
            assert!(snapshot.local_peer_id.is_none());
            assert!(snapshot.peers.is_empty() && snapshot.remote_screens.is_empty());
        }

        async fn shutdown(mut self) {
            let attempts = self.attempts.load(Ordering::SeqCst);
            self.command(RuntimeCommand::Shutdown);
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(self.owner.as_mut().poll(cx)))
                    .await
                    .is_ready()
            );
            assert_eq!(
                self.snapshot.borrow().runtime.phase(),
                RuntimePhase::Stopped
            );
            assert_eq!(
                self.attempts.load(Ordering::SeqCst),
                attempts,
                "shutdown must not restart the network"
            );
            assert_eq!(self.dropped.load(Ordering::SeqCst), attempts);
        }
    }

    #[tokio::test]
    async fn off_while_suspended_survives_resume_and_explicit_reenable() {
        let mut h = Harness::new(false);
        h.settle().await;
        h.event(SystemEvent::Suspend);
        h.settle().await;
        assert_eq!(h.snapshot.borrow().runtime.phase(), RuntimePhase::Suspended);
        assert_eq!(h.dropped.load(Ordering::SeqCst), 1);
        h.command(RuntimeCommand::StopNetwork);
        h.settle().await;
        h.event(SystemEvent::Resume);
        h.settle().await;
        h.assert_off(1);
        h.event(SystemEvent::Resume);
        h.settle().await;
        h.assert_off(1);
        h.command(RuntimeCommand::RestartNetwork);
        h.settle().await;
        assert_eq!(h.attempts.load(Ordering::SeqCst), 2);
        assert_eq!(
            h.snapshot.borrow().discovery.phase(),
            DiscoveryPhase::Starting
        );
        h.shutdown().await;
    }

    #[tokio::test]
    async fn off_arriving_during_start_teardown_survives_queued_resume() {
        let mut h = Harness::new(true);
        h.settle().await;
        // Dropping the pending start queues Off and Resume before the suspend wait starts.
        h.event(SystemEvent::Suspend);
        h.settle().await;
        h.assert_off(1);
        h.shutdown().await;
    }

    #[tokio::test]
    async fn resume_applies_already_queued_off_without_starting_network() {
        let mut h = Harness::new(false);
        h.settle().await;
        h.event(SystemEvent::Suspend);
        h.settle().await;
        h.event(SystemEvent::Resume);
        h.command(RuntimeCommand::StopNetwork);
        h.settle().await;
        h.assert_off(1);
        h.shutdown().await;
    }

    #[tokio::test]
    async fn suspended_commands_keep_the_last_nearby_intent() {
        for enabled in [false, true] {
            let mut h = Harness::new(false);
            h.settle().await;
            h.event(SystemEvent::Suspend);
            h.settle().await;
            let commands = if enabled {
                [RuntimeCommand::StopNetwork, RuntimeCommand::RestartNetwork]
            } else {
                [RuntimeCommand::RestartNetwork, RuntimeCommand::StopNetwork]
            };
            for command in commands {
                h.command(command);
            }
            h.settle().await;
            h.event(SystemEvent::Resume);
            h.settle().await;
            if enabled {
                assert_eq!(h.attempts.load(Ordering::SeqCst), 2);
            } else {
                h.assert_off(1);
            }
            h.shutdown().await;
        }
    }

    #[tokio::test]
    async fn stopped_nearby_can_be_enabled_during_suspension() {
        let mut h = Harness::new(false);
        h.settle().await;
        h.command(RuntimeCommand::StopNetwork);
        h.settle().await;
        h.assert_off(1);
        h.event(SystemEvent::Suspend);
        h.settle().await;
        h.command(RuntimeCommand::RestartNetwork);
        h.settle().await;
        assert_eq!(
            h.attempts.load(Ordering::SeqCst),
            1,
            "must not start while suspended"
        );
        h.event(SystemEvent::Resume);
        h.settle().await;
        assert_eq!(h.attempts.load(Ordering::SeqCst), 2);
        h.shutdown().await;
    }

    #[tokio::test]
    async fn normal_resume_restarts_once_and_off_before_suspend_stays_off() {
        for enabled in [false, true] {
            let mut h = Harness::new(false);
            h.settle().await;
            if !enabled {
                h.command(RuntimeCommand::StopNetwork);
                h.settle().await;
            }
            h.event(SystemEvent::Suspend);
            h.settle().await;
            h.event(SystemEvent::Suspend);
            h.event(SystemEvent::Resume);
            h.settle().await;
            if enabled {
                assert_eq!(h.attempts.load(Ordering::SeqCst), 2);
            } else {
                h.assert_off(1);
            }
            h.event(SystemEvent::Resume);
            h.settle().await;
            assert_eq!(
                h.attempts.load(Ordering::SeqCst),
                if enabled { 2 } else { 1 }
            );
            h.shutdown().await;
        }
    }

    #[tokio::test]
    async fn shutdown_while_suspended_does_not_restart_on_wake() {
        let mut h = Harness::new(false);
        h.settle().await;
        h.event(SystemEvent::Suspend);
        h.settle().await;
        h.command(RuntimeCommand::StopNetwork);
        h.event(SystemEvent::Resume);
        h.shutdown().await;
    }
}

#[cfg(test)]
mod initial_scan_tests {
    use super::*;
    #[test]
    fn failed_scan_keeps_error_and_connected_peer() {
        for discovered in [false, true] {
            let mut s = AppSnapshot::default();
            let g = s.discovery.begin(DiscoveryPhase::Scanning);
            let session = s.session.begin(SessionPhase::Listening);
            s.peers.insert(
                "peer".into(),
                PeerSnapshot {
                    capabilities: None,
                    bandwidth: Default::default(),
                    ordinal: 1,
                    discovered,
                    session: PeerSession::Connected,
                },
            );
            let path = crate::contract::screen_path("peer");
            s.remote_screens.insert(
                path.clone(),
                ScreenView {
                    revision: 0,
                    peer_id: "peer".into(),
                    availability: ScreenAvailability::Available,
                },
            );
            apply_network_event(&mut s, g, session, NetworkEvent::DiscoveryStopped);
            let mut finished = false;
            finish_initial_scan(&mut s, g, &mut finished);
            assert!(finished);
            assert_eq!(s.discovery.phase(), DiscoveryPhase::Failed);
            assert_eq!(s.nearby_issue, Some(NearbyIssue::DiscoveryStopped));
            assert!(s.can_watch("peer", &path));
            assert_eq!(s.peers["peer"].session, PeerSession::Connected);
        }
    }
    #[test]
    fn failed_scan_can_be_explicitly_reopened() {
        let mut snapshot = AppSnapshot::default();
        let old = begin_network_start(&mut snapshot);
        apply_network_event(
            &mut snapshot,
            old.discovery,
            old.session,
            NetworkEvent::DiscoveryStopped,
        );
        assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Failed);
        let new = begin_network_start(&mut snapshot);
        assert_eq!(snapshot.nearby_issue, None);
        assert!(
            snapshot
                .discovery
                .apply(new.discovery, DiscoveryPhase::Scanning)
        );
        let mut finished = false;
        finish_initial_scan(&mut snapshot, old.discovery, &mut finished);
        assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Scanning);
        finish_initial_scan(&mut snapshot, new.discovery, &mut finished);
        assert_eq!(snapshot.discovery.phase(), DiscoveryPhase::Empty);
        assert_eq!(snapshot.nearby_issue, None);
    }

    #[test]
    fn scan_stop_reopen_and_old_generation() {
        let mut s = AppSnapshot::default();
        let old = s.discovery.begin(DiscoveryPhase::Scanning);
        let stopped = s.discovery.begin(DiscoveryPhase::Stopped);
        let mut finished = false;
        finish_initial_scan(&mut s, stopped, &mut finished);
        assert_eq!(s.discovery.phase(), DiscoveryPhase::Stopped);
        let new = s.discovery.begin(DiscoveryPhase::Scanning);
        finish_initial_scan(&mut s, old, &mut finished);
        assert_eq!(s.discovery.phase(), DiscoveryPhase::Scanning);
        finish_initial_scan(&mut s, new, &mut finished);
        assert_eq!(s.discovery.phase(), DiscoveryPhase::Empty);
        s.peers.insert(
            "peer".into(),
            PeerSnapshot {
                capabilities: None,
                bandwidth: Default::default(),
                ordinal: 1,
                discovered: true,
                session: PeerSession::Waiting,
            },
        );
        refresh_discovery_result(&mut s, new, finished);
        assert_eq!(s.discovery.phase(), DiscoveryPhase::Ready);
    }
}

#[cfg(test)]
mod relay_lifecycle_tests {
    use super::*;

    fn watching_relay() -> AppSnapshot {
        let mut snapshot = AppSnapshot::default();
        snapshot.runtime.begin(RuntimePhase::Ready);
        let generation = snapshot.relay.lifecycle.begin(relay::Phase::Connected);
        snapshot.relay.entries.insert("test/screen".into(), 1);
        let selection = relay::Selection {
            generation,
            path: "test/screen".into(),
            revision: 1,
        };
        assert!(snapshot.can_watch_relay(&selection));
        snapshot.begin_watch("", &selection.path).unwrap();
        snapshot.media_peer = None;
        snapshot.media_source = MediaSource::Relay(selection);
        snapshot
    }

    #[tokio::test]
    async fn lan_shutdown_preserves_relay_media_even_when_lan_cleanup_fails() {
        for failed in [false, true] {
            let mut snapshot = watching_relay();
            let media = snapshot.media;
            let relay = snapshot.relay.clone();
            let (dropped, dropped_rx) = tokio::sync::oneshot::channel::<()>();
            let mut playback = playback::Owner::with_task_for_test(tokio::spawn(async move {
                let _guard = dropped;
                std::future::pending().await
            }));
            let mut publication = publication::Owner::default();
            let (frames, _) = watch::channel(None);
            complete_network_turn_off(
                &mut snapshot,
                &mut playback,
                &mut publication,
                &frames,
                || async move {
                    if failed {
                        Err("listener failed".into())
                    } else {
                        Ok(())
                    }
                },
            )
            .await;
            assert_eq!(snapshot.media, media);
            assert_eq!(snapshot.relay, relay);
            assert!(snapshot.relay_media());
            assert_eq!(
                snapshot.nearby_issue,
                failed.then_some(NearbyIssue::ShutdownFailed)
            );
            assert!(snapshot.media_error.is_none());
            drop(playback);
            assert!(dropped_rx.await.is_err());
        }
    }

    #[tokio::test]
    async fn withdrawn_relay_stops_only_its_media_and_keeps_watch_recoverable() {
        let mut snapshot = watching_relay();
        snapshot.session.begin(SessionPhase::Listening);
        let lan = snapshot.session;
        let generation = snapshot.media.generation();
        let mut playback = playback::Owner::default();
        let (frames, _) = watch::channel(None);
        end_withdrawn_watch(&mut snapshot, &mut playback, &frames).await;
        assert_eq!(snapshot.session, lan);
        assert_eq!(
            snapshot.media.phase(),
            MediaPhase::WatchEnded(WatchEnd::Withdrawn)
        );
        assert_eq!(generation, snapshot.media.generation());
        assert!(!snapshot.playback_started(generation, "late decoder".into(), 2, 2));
        assert!(!snapshot.access().publish());
        stop_watch(&mut snapshot, &mut playback, &frames).await;
        assert_eq!(snapshot.media.phase(), MediaPhase::Idle);
        assert!(snapshot.access().publish());
        assert_eq!(snapshot.relay.lifecycle.phase(), relay::Phase::Connected);
    }

    #[test]
    fn one_media_slot_includes_preparing_and_stopping_across_both_sources() {
        let mut snapshot = watching_relay();
        let MediaSource::Relay(selection) = snapshot.media_source.clone() else {
            panic!()
        };
        snapshot.session.begin(SessionPhase::Listening);
        for phase in [
            MediaPhase::PreparingWatch,
            MediaPhase::Watching,
            MediaPhase::Stopping,
            MediaPhase::Failed,
        ] {
            snapshot.media.begin(phase);
            assert!(!snapshot.can_watch_relay(&selection));
            assert!(!snapshot.access().publish());
            assert!(snapshot.begin_watch("lan", "moqcast.screen/lan").is_none());
        }
        snapshot.clear_media(MediaPhase::Idle, None);
        assert!(snapshot.can_watch_relay(&selection));
        snapshot.media.begin(MediaPhase::PreparingShare);
        snapshot.media_owner = Some(MediaOwner::Share);
        snapshot.media_source = MediaSource::Nearby;
        assert!(!snapshot.can_watch_relay(&selection));
    }
}

#[cfg(test)]
#[path = "runtime/relay_publish_tests.rs"]
mod relay_publish_tests;

#[cfg(test)]
mod watch_end_tests;
