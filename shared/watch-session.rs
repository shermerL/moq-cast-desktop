//! Runtime-owned diagnostics and frame sampling for a single accepted watch.
use moqcast_diagnostics::health::{
    RenderEvidence, Reset, TransportAttribution, TransportSnapshot, ViewerWindowInput,
};
use moqcast_diagnostics::media;
use moqcast_playback_stats::{PlaybackStats, RenderState, WindowEvent, WindowReset};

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
    pub(crate) nearby: Option<moq_net::origin::Consumer>,
    pub(crate) source: media::WatchSource,
    pub(crate) media: media::Session,
    pub(crate) stats: moqcast_playback_stats::WatchSession,
}

impl WatchSession {
    #[cfg(test)]
    pub(crate) fn new(generation: u64, source: media::WatchSource, stats: &PlaybackStats) -> Self {
        Self::with_monitor(generation, source, stats, None)
    }

    pub(crate) fn with_monitor(
        generation: u64,
        source: media::WatchSource,
        stats: &PlaybackStats,
        monitor: Option<moq_tokio::connection::Monitor>,
    ) -> Self {
        let media = media::Session::watch(generation, source);
        let watch_health = media.watch_health();
        let session = stats.begin(generation);
        session.set_window_observer(move |event| match event {
            WindowEvent::Reset(reason) => {
                let reset = match reason {
                    WindowReset::SessionEnded | WindowReset::TrackReplaced => Reset::Replaced,
                    WindowReset::SamplingStopped => Reset::SamplingStopped,
                    WindowReset::Interrupted => Reset::Stale,
                };
                watch_health.reset(reset);
            }
            WindowEvent::Window(obs) => {
                let transport = read_viewer_transport(monitor.as_ref());
                let render_evidence = match obs.render_state {
                    RenderState::Available => RenderEvidence::Available,
                    RenderState::Background => RenderEvidence::Background,
                    RenderState::Unavailable => RenderEvidence::Unavailable,
                };
                watch_health.observe(&ViewerWindowInput {
                    start: obs.start,
                    end: obs.end,
                    age: std::time::Duration::ZERO,
                    demand_active: true,
                    interrupted: obs.interrupted,
                    video_generation: obs.codec_generation,
                    audio_generation: obs.audio_generation,
                    video_mbps: obs.video_mbps,
                    audio_mbps: obs.audio_mbps,
                    decoded_fps: obs.decoded_fps,
                    ui_fps: obs.ui_fps,
                    video_decoded_delta: obs.video_decoded_delta,
                    video_ui_delta: obs.video_ui_delta,
                    video_gaps_delta: obs.video_gaps_delta,
                    video_gaps_total: obs.video_gaps_total,
                    video_late_delta: obs.video_late_delta,
                    video_errors_delta: obs.video_errors_delta,
                    video_stalled_delta: None,
                    audio_gaps_delta: obs.audio_gaps_delta,
                    audio_gaps_total: obs.audio_gaps_total,
                    audio_frames_delta: obs.audio_frames_delta,
                    audio_errors_delta: obs.audio_errors_delta,
                    audio_underruns_delta: obs.audio_underruns_delta,
                    audio_underruns_total: obs.audio_underruns_total,
                    render_evidence,
                    transport,
                });
            }
        });
        Self {
            nearby: None,
            source,
            media,
            stats: session,
        }
    }

    pub(crate) fn with_nearby(mut self, origin: Option<moq_net::origin::Consumer>) -> Self {
        if matches!(self.source, media::WatchSource::Nearby) && crate::nearby_ingress::enabled() {
            self.nearby = origin;
        }
        self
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

fn read_viewer_transport(monitor: Option<&moq_tokio::connection::Monitor>) -> TransportSnapshot {
    let Some(monitor) = monitor else {
        return TransportSnapshot::default();
    };
    let before = monitor.state();
    if !matches!(before.phase, moq_tokio::connection::Phase::Connected { .. }) {
        return TransportSnapshot::default();
    }
    let Some(stats) = monitor.stats() else {
        return TransportSnapshot::default();
    };
    let after = monitor.state();
    if after.revision != before.revision
        || !matches!(after.phase, moq_tokio::connection::Phase::Connected { .. })
    {
        return TransportSnapshot::default();
    }
    // Viewer role only reads RTT and connection session identity; local QUIC
    // uplink counters are never treated as downlink video loss.
    TransportSnapshot {
        attribution: TransportAttribution::Attributable {
            session_id: after.connects,
        },
        rtt: stats.rtt,
        send_rate_bps: None,
        sent_bytes: None,
        lost_bytes: None,
        lost_packets: None,
        streams_evicted: stats.streams_evicted,
        credit_stalls: None,
        credit_stalled: None,
        sample_age: Some(stats.at.elapsed()),
    }
}
