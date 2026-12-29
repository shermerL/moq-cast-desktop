//! Background runtime and UI communication handles.

#[cfg(target_os = "linux")]
mod playback;
#[cfg(any(target_os = "linux", test))]
mod playback_audio_config;
#[cfg(any(target_os = "linux", test))]
mod playback_audio_continuity;
#[cfg(any(target_os = "linux", test))]
mod playback_sync;
mod supervisor;

use std::sync::Arc;
use std::thread;

use moqcast_playback_stats::PlaybackStats;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::app::{AppSnapshot, UserCommand};

const COMMAND_CAPACITY: usize = 32;

fn startup_commands() -> (mpsc::Sender<UserCommand>, mpsc::Receiver<UserCommand>) {
    let (commands, receiver) = mpsc::channel(COMMAND_CAPACITY);
    // Queue before the owner starts so a subsequent user stop cannot be overtaken.
    commands
        .try_send(UserCommand::StartDiscovery)
        .expect("the new command channel has capacity and a receiver");
    (commands, receiver)
}

struct Slide {
    view_generation: u64,
    page: Arc<crate::slide_watch::Page>,
}

/// The supervisor clears both channels after joining the previous playback owner.
/// Only the current page or video frame is retained, even if the UI is hidden.
#[derive(Clone, Default)]
struct PlaybackOutput {
    frames: watch::Sender<Option<Arc<PlaybackFrame>>>,
    slides: watch::Sender<Option<Slide>>,
}

impl PlaybackOutput {
    fn clear(&self) {
        self.frames.send_replace(None);
        self.slides.send_replace(None);
    }
}

/// The latest decoded remote screen frame in tightly packed RGBA.
#[derive(Clone)]
pub(crate) struct PlaybackFrame {
    #[cfg(target_os = "linux")]
    pub(crate) nearby: Option<crate::nearby_decode::selection::Source>,
    pub(crate) identity: PlaybackFrameIdentity,
    pub(crate) timestamp_us: Option<u128>,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) rgba: Vec<u8>,
}

/// Identifies a decoded frame across playback sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlaybackFrameIdentity {
    pub(crate) view_generation: u64,
    pub(crate) decoder_generation: u64,
    pub(crate) sequence: u64,
}

impl PlaybackFrameIdentity {
    pub(crate) fn is_new_for(self, view: u64, previous: Option<Self>) -> bool {
        self.view_generation == view
            && previous.is_none_or(|prior| {
                prior.view_generation != view
                    || (self.decoder_generation, self.sequence)
                        > (prior.decoder_generation, prior.sequence)
            })
    }
}

#[cfg(target_os = "linux")]
impl crate::nearby_decode::LowerPicture for PlaybackFrame {
    fn from_lower(
        frame: moq_video::Frame,
        view_generation: u64,
        decoder_generation: u64,
        sequence: u64,
    ) -> anyhow::Result<Self> {
        let identity = PlaybackFrameIdentity {
            view_generation,
            decoder_generation,
            sequence,
        };
        Self::from_video(frame, identity)
    }
}

impl PlaybackFrame {
    #[cfg(target_os = "linux")]
    fn from_video(
        frame: moq_video::Frame,
        identity: PlaybackFrameIdentity,
    ) -> anyhow::Result<Self> {
        let timestamp_us = frame.timestamp.as_micros().ok();
        let image = frame
            .surface
            .to_rgba(&moq_video::convert::Config::default())?;
        Ok(Self {
            identity,
            #[cfg(target_os = "linux")]
            nearby: None,
            timestamp_us,
            width: image.width() as usize,
            height: image.height() as usize,
            rgba: image.into_data(),
        })
    }
}

/// Failure to start the background runtime thread.
#[derive(Debug, Error)]
pub enum RuntimeStartError {
    /// Tokio could not create its worker threads.
    #[error("failed to create the async runtime: {0}")]
    AsyncRuntime(#[source] std::io::Error),
    /// The operating system could not create the owner thread.
    #[error("failed to create the runtime owner thread: {0}")]
    OwnerThread(#[source] std::io::Error),
}

/// Failure to enqueue a non-blocking UI command.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum RuntimeSendError {
    /// The bounded queue is full and the user should retry after state advances.
    #[error("the background runtime is busy")]
    Busy,
    /// The runtime has already stopped.
    #[error("the background runtime is no longer available")]
    Closed,
}

/// UI-side handle for the runtime owner thread.
pub struct RuntimeHandle {
    commands: mpsc::Sender<UserCommand>,
    snapshot: watch::Receiver<Arc<AppSnapshot>>,
    playback: watch::Receiver<Option<Arc<PlaybackFrame>>>,
    slides: watch::Receiver<Option<Slide>>,
    pub(crate) stats: PlaybackStats,
    owner: Option<thread::JoinHandle<()>>,
}

impl RuntimeHandle {
    #[cfg(test)]
    pub(crate) fn isolated_for_ui_test() -> (Self, mpsc::Receiver<UserCommand>) {
        let (commands, receiver) = mpsc::channel(COMMAND_CAPACITY);
        let (_, snapshot) = watch::channel(Arc::new(AppSnapshot::default()));
        let output = PlaybackOutput::default();
        (
            Self {
                commands,
                snapshot,
                playback: output.frames.subscribe(),
                slides: output.slides.subscribe(),
                stats: PlaybackStats::default(),
                owner: None,
            },
            receiver,
        )
    }

    /// Start a bounded command channel and its Tokio owner thread.
    pub fn start() -> Result<Self, RuntimeStartError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("moqcast-async")
            .enable_all()
            .build()
            .map_err(RuntimeStartError::AsyncRuntime)?;
        let (commands, command_rx) = startup_commands();
        let (snapshot_tx, snapshot) = watch::channel(Arc::new(AppSnapshot::default()));
        let playback_tx = PlaybackOutput::default();
        let playback = playback_tx.frames.subscribe();
        let slides = playback_tx.slides.subscribe();
        let stats = PlaybackStats::default();
        let owner_stats = stats.clone();
        let owner = thread::Builder::new()
            .name("moqcast-runtime".into())
            .spawn(move || {
                runtime.block_on(supervisor::run(
                    command_rx,
                    snapshot_tx,
                    playback_tx,
                    owner_stats,
                ))
            })
            .map_err(RuntimeStartError::OwnerThread)?;

        Ok(Self {
            commands,
            snapshot,
            playback,
            slides,
            stats,
            owner: Some(owner),
        })
    }

    /// Enqueue one command without blocking the UI event loop.
    pub fn try_send(&self, command: UserCommand) -> Result<(), RuntimeSendError> {
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => RuntimeSendError::Busy,
                mpsc::error::TrySendError::Closed(_) => RuntimeSendError::Closed,
            })
    }

    /// Clone the newest runtime snapshot without waiting.
    pub fn snapshot(&self) -> Arc<AppSnapshot> {
        self.snapshot.borrow().clone()
    }

    /// Clone the newest decoded remote frame without waiting.
    pub(crate) fn playback_frame(&self) -> Option<Arc<PlaybackFrame>> {
        self.playback.borrow().clone()
    }

    pub(crate) fn slide(&self, snapshot: &AppSnapshot) -> Option<Arc<crate::slide_watch::Page>> {
        if snapshot.lan_stopping
            || snapshot.route.is_relay()
            || !matches!(snapshot.media, crate::app::MediaState::Viewing { .. })
        {
            return None;
        }
        let latest = self.slides.borrow();
        let slide = latest.as_ref()?;
        (slide.view_generation == snapshot.view_generation).then(|| slide.page.clone())
    }

    fn shutdown(&mut self) {
        if let Some(owner) = self.owner.take() {
            let _ = self.commands.blocking_send(UserCommand::Shutdown);
            if owner.join().is_err() {
                tracing::error!("runtime owner thread panicked during shutdown");
            }
        }
    }
}

impl Drop for RuntimeHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_latest_page_of_the_confirmed_nearby_view_is_visible() {
        let (mut runtime, _commands) = RuntimeHandle::isolated_for_ui_test();
        let output = PlaybackOutput::default();
        runtime.slides = output.slides.subscribe();
        let mut snapshot = AppSnapshot {
            view_generation: 7,
            ..Default::default()
        };
        snapshot.prepare_view("screen");
        let first = crate::slide_watch::Page::fixture();
        output.slides.send_replace(Some(Slide {
            view_generation: 7,
            page: first.clone(),
        }));
        assert!(runtime.slide(&snapshot).is_none());
        snapshot.finish_view().unwrap();
        assert!(Arc::ptr_eq(&runtime.slide(&snapshot).unwrap(), &first));

        let next = crate::slide_watch::Page::fixture();
        output.slides.send_replace(Some(Slide {
            view_generation: 7,
            page: next.clone(),
        }));
        assert_eq!(Arc::strong_count(&first), 1);
        assert!(Arc::ptr_eq(&runtime.slide(&snapshot).unwrap(), &next));
        assert!(output.frames.borrow().is_none());

        snapshot.view_generation = 8;
        assert!(runtime.slide(&snapshot).is_none());
        snapshot.view_generation = 7;
        snapshot.route = crate::relay::MediaRoute::Watching(
            crate::relay::Selection {
                generation: Default::default(),
                path: "screen".into(),
                revision: 1,
            },
            7,
        );
        assert!(runtime.slide(&snapshot).is_none());
        snapshot.route = crate::relay::MediaRoute::Nearby;
        snapshot.lan_stopping = true;
        assert!(runtime.slide(&snapshot).is_none());
        snapshot.lan_stopping = false;
        snapshot.begin_stop_view().unwrap();
        assert!(runtime.slide(&snapshot).is_none());
        output.clear();
        assert_eq!(Arc::strong_count(&next), 1);
    }

    #[test]
    fn startup_enqueues_nearby_once_before_user_commands() {
        let (commands, mut receiver) = startup_commands();
        commands.try_send(UserCommand::StopDiscovery).unwrap();
        assert!(matches!(
            receiver.try_recv(),
            Ok(UserCommand::StartDiscovery)
        ));
        assert!(matches!(
            receiver.try_recv(),
            Ok(UserCommand::StopDiscovery)
        ));
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn decoded_i420_uses_the_vendor_rgba_conversion() {
        let size = moq_video::Size::new(2, 2);
        let pixels = moq_video::I420::new(size, vec![16, 16, 16, 16, 128, 128]).unwrap();
        let frame =
            moq_video::Frame::new(moq_net::Timestamp::ZERO, moq_video::Surface::I420(pixels));
        let identity = PlaybackFrameIdentity {
            view_generation: 1,
            decoder_generation: 1,
            sequence: 1,
        };

        let converted = PlaybackFrame::from_video(frame, identity).unwrap();
        assert_eq!(converted.timestamp_us, Some(0));
        assert_eq!((converted.width, converted.height), (2, 2));
        assert_eq!(converted.rgba.len(), 16);
        assert_eq!(
            converted
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[3])
                .collect::<Vec<_>>(),
            vec![255; 4]
        );
    }

    #[test]
    fn ui_accepts_only_new_frame_identities_for_its_view() {
        let frame = |view_generation, decoder_generation, sequence| PlaybackFrameIdentity {
            view_generation,
            decoder_generation,
            sequence,
        };
        let last = frame(3, 2, 11);
        assert!(last.is_new_for(3, None));
        assert!(!last.is_new_for(4, None));
        assert!(!last.is_new_for(3, Some(last)));
        assert!(!frame(3, 2, 10).is_new_for(3, Some(last)));
        assert!(!frame(3, 1, 99).is_new_for(3, Some(last)));
        assert!(frame(3, 2, 12).is_new_for(3, Some(last)));
        assert!(frame(3, 3, 1).is_new_for(3, Some(last)));
        assert!(frame(4, 1, 1).is_new_for(4, Some(last)));
    }
}
