//! Runtime-owned diagnostics and frame sampling for a single accepted watch.
use moqcast_diagnostics::media;
use moqcast_playback_stats::PlaybackStats;

// Allow the previous group's FIN to be acknowledged across a keyframe boundary.
// This is an expiry limit, not a minimum playout delay.
pub(crate) const VIDEO_ONLY_MAX_DELAY: std::time::Duration = std::time::Duration::from_millis(33);

/// The reason the runtime interrupted a watch that still owned its media.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchStop {
    User,
    Withdrawn,
    ConnectionLost,
}

pub(crate) struct WatchSession {
    pub(crate) source: media::WatchSource,
    pub(crate) media: media::Session,
    pub(crate) stats: moqcast_playback_stats::WatchSession,
}

impl WatchSession {
    pub(crate) fn new(generation: u64, source: media::WatchSource, stats: &PlaybackStats) -> Self {
        Self {
            source,
            media: media::Session::watch(generation, source),
            stats: stats.begin(generation),
        }
    }

    /// Close both records before waiting to deliver the terminal UI event.
    pub(crate) fn finish(self, result: &Result<(), String>, stop: Option<WatchStop>) {
        match (result, stop) {
            (Err(_), _) | (_, Some(WatchStop::ConnectionLost)) => self.media.finish(true),
            (Ok(()), Some(WatchStop::User)) => self.media.stopped(),
            (Ok(()), None | Some(WatchStop::Withdrawn)) => self.media.finish(false),
        }
    }
}
